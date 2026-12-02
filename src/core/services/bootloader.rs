use crate::core::state::AppState;
use crate::core::storage::{StoragePlan, ValidationError};
use std::process::Command;

/// `--boot-directory` for every `grub-install`; grub.cfg is written to `<dir>/grub/grub.cfg`.
const GRUB_BOOT_DIR: &str = "/boot";
/// Sets `GRUB_ENABLE_CRYPTODISK=y` in /etc/default/grub, replacing the commented default
/// line Arch ships or appending it.
const GRUB_ENABLE_CRYPTODISK_CMD: &str = "sed -i -E 's/^#?[[:space:]]*GRUB_ENABLE_CRYPTODISK=.*/GRUB_ENABLE_CRYPTODISK=y/' /etc/default/grub && \
{ grep -qx 'GRUB_ENABLE_CRYPTODISK=y' /etc/default/grub || echo 'GRUB_ENABLE_CRYPTODISK=y' >> /etc/default/grub; }";

/// Target-side script that copies EFISTUB kernels to the ESP and rewrites `startup.nsh`;
/// run once at install time and by the `archinstall-efistub` mkinitcpio post hook.
pub const EFISTUB_REFRESH_HELPER: &str = "/usr/local/sbin/archinstall-efistub-refresh";
/// mkinitcpio runs executables in this directory after each image it builds.
pub const MKINITCPIO_POST_DIR: &str = "/etc/initcpio/post";
/// Post hook that reruns [`EFISTUB_REFRESH_HELPER`] (EFISTUB without UKI).
pub const EFISTUB_POST_HOOK: &str = "archinstall-efistub";
/// Post hook that copies the UKI to `EFI/BOOT/BOOTX64.EFI` (EFISTUB with UKI).
pub const UKI_FALLBACK_POST_HOOK: &str = "archinstall-uki-fallback";

#[derive(Clone, Debug)]
pub struct BootloaderPlan {
    pub commands: Vec<String>,
}

impl BootloaderPlan {
    pub fn new(commands: Vec<String>) -> Self {
        Self { commands }
    }
}

/// Derived filenames for a kernel package (e.g. `linux`, `linux-lts`).
pub struct KernelArtifacts {
    pub vmlinuz: String,
    pub initramfs: String,
    pub initramfs_fallback: String,
    pub uki_default: String,
    pub uki_fallback: String,
    pub preset: String,
}

pub fn kernel_artifacts(pkg: &str) -> KernelArtifacts {
    KernelArtifacts {
        vmlinuz: format!("vmlinuz-{pkg}"),
        initramfs: format!("initramfs-{pkg}.img"),
        initramfs_fallback: format!("initramfs-{pkg}-fallback.img"),
        uki_default: format!("arch-{pkg}.efi"),
        uki_fallback: format!("arch-{pkg}-fallback.efi"),
        preset: format!("{pkg}.preset"),
    }
}

/// Detect CPU microcode from `/proc/cpuinfo`.
/// Returns the `.img` filename (e.g. `"intel-ucode.img"`) or `None` when
/// the CPU vendor is unrecognised or `/proc/cpuinfo` is unavailable (dry-run / CI).
pub(crate) fn detect_microcode() -> Option<&'static str> {
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let lower = cpuinfo.to_lowercase();
    if cpuinfo.contains("GenuineIntel") || lower.contains("intel") {
        Some("intel-ucode.img")
    } else if cpuinfo.contains("AuthenticAMD") || lower.contains("amd") {
        Some("amd-ucode.img")
    } else {
        None
    }
}

/// systemd-boot entry line that loads CPU microcode before the initramfs.
///
/// The entry is written by an unquoted heredoc, where `\n` stays two literal
/// characters; systemd-boot then looks for an initrd named `amd-ucode.img\ninitrd ...`
/// and the entry fails with "Error preparing initrd: Not found". The line must end in a
/// real newline.
fn systemd_boot_ucode_line(ucode: Option<&str>) -> String {
    ucode.map(|u| format!("initrd  /{u}\n")).unwrap_or_default()
}

pub struct BootloaderService;

impl BootloaderService {
    /// What: Builds a bash snippet that prints kernel cmdline options for `/` (root) inside the chroot.
    ///
    /// Inputs:
    /// - `encrypted`: When true, resolves LUKS mapper + UUID and emits `rd.luks.name=…` or
    ///   `cryptdevice=UUID=…` based on `/etc/mkinitcpio.conf` hooks; otherwise emits `root=UUID=… rw`.
    /// - `root_subvolume`: Result of [`StoragePlan::root_subvolume`]. `Ok(Some(name))` appends
    ///   `rootflags=subvol=<name>` once to every variant; `Ok(None)` leaves the options unchanged.
    ///
    /// Output:
    /// - A shell script body (no surrounding quotes) suitable for `OPTS=$(…)` substitution.
    ///   For `Err` (unsafe subvolume name) the snippet prints an error to stderr and exits
    ///   non-zero, so callers must propagate the substitution's status (`OPTS=$(…) || exit 1`).
    ///
    /// Details:
    /// - Strips btrfs `[@subvol]` suffixes from `findmnt` output before `blkid`/`cryptsetup`.
    /// - Without `rootflags` (and without `btrfs subvolume set-default`) the kernel mounts the
    ///   btrfs top level, which has no `/sbin/init` when the system lives in a subvolume.
    pub(crate) fn boot_options_script(
        encrypted: bool,
        root_subvolume: &Result<Option<String>, ValidationError>,
    ) -> String {
        let rootflags = match root_subvolume {
            Ok(Some(name)) => format!(" rootflags=subvol={name}"),
            Ok(None) => String::new(),
            // The name is not repeated here: it is exactly what is unsafe to put in the script.
            Err(_) => {
                return "echo 'archinstall-rs: unsafe btrfs root subvolume name; refusing to write kernel options' >&2; exit 1".into();
            }
        };
        // Each lookup must produce a value: an empty one would write `root=UUID= rw`, a kernel
        // line that cannot find its root, while the install reported success.
        let strip_subvol = "rootdev=$(findmnt -n -o SOURCE /); rootdev=\"${rootdev%%\\[*}\"; \
             [ -n \"$rootdev\" ] || { echo 'archinstall-rs: no device is mounted at /' >&2; exit 1; }";
        let need_uuid = |var: &str, dev: &str| {
            format!(
                "[ -n \"${var}\" ] || {{ echo \"archinstall-rs: no UUID for {dev}\" >&2; exit 1; }}"
            )
        };
        let need_root_uuid = need_uuid("rootuuid", "$rootdev");
        let need_luks_uuid = need_uuid("luksuuid", "$underlying");
        if encrypted {
            // The plan says `/` is on LUKS, so a failed lookup must fail the install: the
            // old fallback to `root=UUID=` wrote options without the unlock, and the system
            // could not find its root at boot. The root may be reported as /dev/mapper/<name>,
            // /dev/dm-<n> or a /dev/disk/by-* link; all resolve to the dm-<n> node, whose
            // sysfs entry has the mapper name the unlock options need. `cryptsetup status` is
            // read in the C locale because its field names are parsed.
            format!(
                "{strip_subvol}; \
                 node=$(realpath -- \"$rootdev\") || {{ echo \"archinstall-rs: cannot resolve $rootdev\" >&2; exit 1; }}; \
                 case \"$node\" in (/dev/dm-*) ;; \
                   (*) echo \"archinstall-rs: $rootdev is not an open LUKS volume, but the root was planned on one\" >&2; exit 1;; \
                 esac; \
                 mapper=$(cat \"/sys/class/block/${{node#/dev/}}/dm/name\" 2>/dev/null || true); \
                 [ -n \"$mapper\" ] || {{ echo \"archinstall-rs: no device-mapper name for $rootdev\" >&2; exit 1; }}; \
                 rootdev=\"/dev/mapper/$mapper\"; \
                 status=$(LC_ALL=C cryptsetup status \"$mapper\") || {{ echo \"archinstall-rs: $rootdev is not an open LUKS volume, but the root was planned on one\" >&2; exit 1; }}; \
                 underlying=$(printf '%s\\n' \"$status\" | awk '/device:/{{print $2}}'); \
                 luksuuid=$(blkid -s UUID -o value \"$underlying\" || true); \
                 {need_luks_uuid}; \
                 if grep -qP '^HOOKS=.*\\bsystemd\\b' /etc/mkinitcpio.conf; then \
                   echo \"rd.luks.name=$luksuuid=$mapper root=$rootdev rw{rootflags}\"; \
                 else \
                   echo \"cryptdevice=UUID=$luksuuid:$mapper root=$rootdev rw{rootflags}\"; \
                 fi"
            )
        } else {
            format!(
                "{strip_subvol}; \
                 rootuuid=$(blkid -s UUID -o value \"$rootdev\" || true); \
                 {need_root_uuid}; \
                 echo \"root=UUID=$rootuuid rw{rootflags}\""
            )
        }
    }

    /// `efibootmgr --label` for the first selected kernel (primary entry, not fallback).
    fn efistub_first_primary_label(
        selected_kernels: &std::collections::BTreeSet<String>,
    ) -> String {
        let first = selected_kernels
            .iter()
            .next()
            .map(|s| s.as_str())
            .unwrap_or("linux");
        let label_suffix = if first == "linux" {
            String::new()
        } else {
            format!(" ({first})")
        };
        format!("Arch Linux{label_suffix}")
    }

    fn efistub_awk_escape_key(s: &str) -> String {
        s.replace('\\', "\\\\").replace('"', "\\\"")
    }

    /// Delete EFISTUB NVRAM entries this run will recreate: exact `efibootmgr` description match,
    /// and when `PARTUUID` is set (lowercase), the boot line must contain it (same ESP as `findmnt`).
    fn efistub_nvram_cleanup_snippet(
        uki: bool,
        selected_kernels: &std::collections::BTreeSet<String>,
    ) -> String {
        let mut labels: Vec<String> = Vec::new();
        for kernel in selected_kernels.iter() {
            let label_suffix = if kernel == "linux" {
                String::new()
            } else {
                format!(" ({kernel})")
            };
            labels.push(format!("Arch Linux{label_suffix}"));
            labels.push(if uki {
                format!("Arch Linux{label_suffix} (fallback UKI)")
            } else {
                format!("Arch Linux{label_suffix} (fallback initramfs)")
            });
        }
        let want_init = labels
            .iter()
            .map(|l| {
                let k = Self::efistub_awk_escape_key(l);
                format!(r#"want["{k}"] = 1"#)
            })
            .collect::<Vec<_>>()
            .join("; ");
        format!(
            "EFI_LIST=$(efibootmgr 2>/dev/null || true); \
             for bootnum in $(echo \"$EFI_LIST\" | awk -v pu=\"$PARTUUID\" 'BEGIN {{ {want_init} }} \
/^Boot[0-9A-Fa-f]{{4}}[*]?[[:space:]]+/ {{ \
  n = split($0, a, \"\\t\"); \
  head = a[1]; \
  sub(/^Boot[0-9A-Fa-f]{{4}}[*]?[[:space:]]+/, \"\", head); \
  if (n >= 2) {{ desc = head; }} else {{ desc = head; sub(/[[:space:]]+HD\\(.*/, \"\", desc); gsub(/[[:space:]]+$/, \"\", desc); }} \
  if (!(desc in want)) next; \
  if (length(pu) > 0 && index(tolower($0), pu) == 0) next; \
  print substr($1, 5, 4); \
}}'); do \
  efibootmgr -b \"$bootnum\" -B 2>/dev/null || true; \
done"
        )
    }

    fn efistub_first_arch_reorder_snippet(first_primary_label: &str) -> String {
        format!(
            "first_arch=$(efibootmgr 2>/dev/null | awk -v pu=\"$PARTUUID\" -v want='{want}' '\
/^Boot[0-9A-Fa-f]{{4}}[*]?[[:space:]]+/ {{ \
  n = split($0, a, \"\\t\"); \
  head = a[1]; \
  sub(/^Boot[0-9A-Fa-f]{{4}}[*]?[[:space:]]+/, \"\", head); \
  if (n >= 2) {{ desc = head; }} else {{ desc = head; sub(/[[:space:]]+HD\\(.*/, \"\", desc); gsub(/[[:space:]]+$/, \"\", desc); }} \
  if (desc != want) next; \
  if (length(pu) > 0 && index(tolower($0), pu) == 0) next; \
  print substr($1, 5, 4); exit; \
}}'); \
",
            want = first_primary_label
        )
    }

    /// Whole-disk path for BIOS `grub-install --target=i386-pc` or `limine bios-install` when the
    /// partitioning flow has no explicit target (pre-mounted mode). Prefers the disk behind `/mnt`
    /// (findmnt + lsblk), then `disks_selected_device`.
    pub(crate) fn effective_bios_grub_disk(state: &AppState, partition_target: &str) -> String {
        if !partition_target.is_empty() {
            return partition_target.to_string();
        }
        if state.is_uefi() {
            return String::new();
        }
        if state.bootloader_index != 1 && state.bootloader_index != 3 {
            return String::new();
        }
        Self::disk_for_block_device_behind_mnt_root()
            .or_else(|| {
                state
                    .disks_selected_device
                    .clone()
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default()
    }

    /// Walks from the `/mnt` root block source down to its one `TYPE=disk` node (handles
    /// partitions, LUKS, LVM); `None` when it cannot be resolved or spans several disks.
    pub fn disk_for_block_device_behind_mnt_root() -> Option<String> {
        let out = Command::new("findmnt")
            .args(["-n", "-o", "SOURCE", "--target", "/mnt"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let mut src = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if let Some(idx) = src.find('[') {
            src.truncate(idx);
            src = src.trim().to_string();
        }
        if !src.starts_with("/dev/") {
            return None;
        }
        crate::core::storage::planner::whole_disk_behind(
            &src,
            &crate::core::storage::planner::HostBlockProbe,
        )
    }

    /// What: Builds `arch-chroot` shell commands for Limine on UEFI and/or BIOS.
    ///
    /// Inputs:
    /// - `state`: Firmware mode from `state.is_uefi()` selects EFI vs BIOS steps.
    /// - `device`: Whole disk for `limine bios-install` when not UEFI (ignored on UEFI).
    /// - `boot_options_script`: Bash snippet that prints kernel cmdline options (`boot_options_script` output).
    ///
    /// Output:
    /// - Ordered `arch-chroot … bash -lc '…'` command strings.
    ///
    /// Details:
    /// - Writes `/boot/limine.conf` on the ESP/boot volume; copies `BOOTX64.EFI` and registers NVRAM on UEFI;
    ///   copies `limine-bios.sys` and runs `limine bios-install` on BIOS when `device` is non-empty.
    fn limine_install_chroot_commands(
        state: &AppState,
        device: &str,
        boot_options_script: &str,
        esp: &str,
    ) -> Vec<String> {
        fn chroot_cmd(inner: &str) -> String {
            let escaped = inner.replace("'", "'\\''");
            format!("arch-chroot /mnt bash -lc '{escaped}'")
        }
        let mut out: Vec<String> = Vec::new();
        let uki = state.uki_applies();
        let ucode = detect_microcode();

        if uki {
            // Build UKI limine.conf entries for each selected kernel
            let mut conf = format!("cat > {esp}/limine.conf <<'LIMINEOF'\ntimeout: 5\n");
            for kernel in state.selected_kernels.iter() {
                let ka = kernel_artifacts(kernel);
                let suffix = if kernel == "linux" {
                    String::new()
                } else {
                    format!(" ({kernel})")
                };
                conf.push_str(&format!(
                    "\n/Arch Linux{suffix}\n    protocol: efi\n    path: boot():/EFI/Linux/{uki_default}\n\
                     \n/Arch Linux{suffix} (fallback UKI)\n    protocol: efi\n    path: boot():/EFI/Linux/{uki_fallback}\n",
                    uki_default = ka.uki_default,
                    uki_fallback = ka.uki_fallback,
                ));
            }
            conf.push_str("LIMINEOF");
            out.push(chroot_cmd(&conf));
        } else {
            // Build non-UKI limine.conf entries for each selected kernel
            let mut conf = format!(
                "OPTS=$({boot_options_script}) || exit 1; cat > {esp}/limine.conf <<LIMINEOF\ntimeout: 5\n"
            );
            for kernel in state.selected_kernels.iter() {
                let ka = kernel_artifacts(kernel);
                let suffix = if kernel == "linux" {
                    String::new()
                } else {
                    format!(" ({kernel})")
                };
                let ucode_line = ucode
                    .map(|u| format!("    module_path: boot():/{u}\n"))
                    .unwrap_or_default();
                conf.push_str(&format!(
                    "\n/Arch Linux{suffix}\n    protocol: linux\n    path: boot():/{vmlinuz}\n    cmdline: $OPTS\n{ucode_line}    module_path: boot():/{initramfs}\n\
                     \n/Arch Linux{suffix} (fallback initramfs)\n    protocol: linux\n    path: boot():/{vmlinuz}\n    cmdline: $OPTS\n{ucode_line}    module_path: boot():/{initramfs_fb}\n",
                    vmlinuz = ka.vmlinuz,
                    initramfs = ka.initramfs,
                    initramfs_fb = ka.initramfs_fallback,
                ));
            }
            conf.push_str("LIMINEOF");
            out.push(chroot_cmd(&conf));
        }
        if state.is_uefi() {
            out.push(chroot_cmd(&format!(
                "install -d -m 0755 {esp}/EFI/limine && \
                 install -m 0644 /usr/share/limine/BOOTX64.EFI {esp}/EFI/limine/BOOTX64.EFI && \
                 install -d -m 0755 {esp}/EFI/BOOT && \
                 install -m 0644 /usr/share/limine/BOOTX64.EFI {esp}/EFI/BOOT/BOOTX64.EFI"
            )));
            out.push(chroot_cmd(&format!(
                "install -d -m 0755 /etc/pacman.d/hooks && cat > /etc/pacman.d/hooks/99-limine.hook <<'HOOK_EOF'\n\
[Trigger]\n\
Operation = Install\n\
Operation = Upgrade\n\
Type = Package\n\
Target = limine\n\
\n\
[Action]\n\
Description = Sync Limine EFI binary after package upgrade\n\
When = PostTransaction\n\
Exec = /bin/sh -c \"/usr/bin/install -Dm 0644 /usr/share/limine/BOOTX64.EFI {esp}/EFI/limine/BOOTX64.EFI && /usr/bin/install -Dm 0644 /usr/share/limine/BOOTX64.EFI {esp}/EFI/BOOT/BOOTX64.EFI\"\n\
HOOK_EOF"
            )));
            out.push(chroot_cmd(&format!(
                "if mountpoint -q /sys/firmware/efi/efivars || mount -t efivarfs efivarfs /sys/firmware/efi/efivars 2>/dev/null; then \
                 BOOTSRC=$(findmnt -n -o SOURCE {esp}); \
                 DISK=$(lsblk -no pkname \"$BOOTSRC\"); \
                 PART=$(lsblk -no PARTN \"$BOOTSRC\"); \
                 efibootmgr --create --disk \"/dev/$DISK\" --part \"$PART\" --label 'Arch Linux Limine' --loader '\\EFI\\limine\\BOOTX64.EFI' --unicode || \
                 echo 'WARNING: efibootmgr failed to create NVRAM entry; UEFI fallback path EFI/BOOT/BOOTX64.EFI is available'; \
                 first_arch=$(efibootmgr | awk '/^Boot[0-9A-Fa-f]{{4}}\\*/ && /Arch Linux/{{print substr($1,5,4); exit}}'); \
                 if [ -n \"$first_arch\" ]; then \
                   current=$(efibootmgr | awk -F'BootOrder: ' '/BootOrder:/{{print $2}}' | tr -d ' \\r'); \
                   if [ -n \"$current\" ]; then \
                     rest=$(echo \"$current\" | awk -F, -v id=\"$first_arch\" '{{out=\"\"; for(i=1;i<=NF;i++) if($i!=id) out=out (out?\",\":\"\") $i; print out}}'); \
                     efibootmgr -o \"$first_arch${{rest:+,$rest}}\" || true; \
                     efibootmgr -n \"$first_arch\" || true; \
                   fi; \
                 fi; \
                 efibootmgr --verbose || true; \
                 fi"
            )));
        } else {
            out.push(chroot_cmd(&format!(
                "install -d -m 0755 {esp}/limine && install -m 0644 /usr/share/limine/limine-bios.sys {esp}/limine/limine-bios.sys"
            )));
            let disk = device.trim();
            if !disk.is_empty() {
                out.push(chroot_cmd(&format!("limine bios-install {disk}")));
            }
        }
        out
    }

    pub fn build_plan(
        state: &AppState,
        device: &str,
        storage_plan: &StoragePlan,
    ) -> BootloaderPlan {
        let mut cmds: Vec<String> = Vec::new();
        // The root's unlock options; GRUB's cryptodisk follows `boot_dir_encrypted` instead.
        let encrypted = storage_plan.root_encrypted();

        fn chroot_cmd(inner: &str) -> String {
            let escaped = inner.replace("'", "'\\''");
            format!("arch-chroot /mnt bash -lc '{escaped}'")
        }

        let esp = storage_plan.esp_chroot_mountpoint();

        state.debug_log(&format!(
            "bootloader: build_plan start (uefi={}, bootloader_index={}, device={}, encrypted={}, esp={})",
            state.is_uefi(),
            state.bootloader_index,
            device,
            encrypted,
            esp
        ));

        let boot_options_script =
            Self::boot_options_script(encrypted, &storage_plan.root_subvolume());
        // grub-mkconfig's 10_linux adds rootflags=subvol= itself; passing it here would duplicate it.
        let grub_boot_options_script = Self::boot_options_script(encrypted, &Ok(None));
        let uki = state.uki_applies();
        let ucode = detect_microcode();

        match state.bootloader_index {
            // 0: systemd-boot
            0 => {
                cmds.push(chroot_cmd(&format!(
                    "env SYSTEMD_PAGER=cat SYSTEMD_COLORS=0 timeout 30s bootctl --no-pager install --no-variables --esp-path={esp} --boot-path={esp}"
                )));

                cmds.push(chroot_cmd(&format!(
                    "install -d -m 0755 {esp}/loader && install -d -m 0755 {esp}/loader/entries"
                )));

                // First kernel determines the default entry name
                let first_kernel = state
                    .selected_kernels
                    .iter()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| "linux".into());
                let default_conf = if first_kernel == "linux" {
                    "arch.conf".to_string()
                } else {
                    format!("arch-{first_kernel}.conf")
                };

                cmds.push(chroot_cmd(&format!(
                    "cat > {esp}/loader/loader.conf <<EOF\ndefault  {default_conf}\ntimeout  4\nconsole-mode auto\neditor   no\nEOF"
                )));

                for kernel in state.selected_kernels.iter() {
                    let ka = kernel_artifacts(kernel);
                    let conf_name = if kernel == "linux" {
                        "arch".to_string()
                    } else {
                        format!("arch-{kernel}")
                    };
                    let title_suffix = if kernel == "linux" {
                        String::new()
                    } else {
                        format!(" ({kernel})")
                    };

                    if uki {
                        cmds.push(chroot_cmd(&format!(
                            "cat > {esp}/loader/entries/{conf_name}.conf <<'EOF'\ntitle   Arch Linux{title_suffix}\nefi     /EFI/Linux/{uki_default}\nEOF",
                            uki_default = ka.uki_default,
                        )));
                        cmds.push(chroot_cmd(&format!(
                            "cat > {esp}/loader/entries/{conf_name}-fallback.conf <<'EOF'\ntitle   Arch Linux{title_suffix} (fallback UKI)\nefi     /EFI/Linux/{uki_fallback}\nEOF",
                            uki_fallback = ka.uki_fallback,
                        )));
                    } else {
                        let ucode_line = systemd_boot_ucode_line(ucode);
                        cmds.push(chroot_cmd(&format!(
                            "OPTS=$({boot_options_script}) || exit 1; cat > {esp}/loader/entries/{conf_name}.conf <<EOF\ntitle   Arch Linux{title_suffix}\nlinux   /{vmlinuz}\n{ucode_line}initrd  /{initramfs}\noptions $OPTS\nEOF",
                            vmlinuz = ka.vmlinuz,
                            initramfs = ka.initramfs,
                        )));
                        cmds.push(chroot_cmd(&format!(
                            "OPTS=$({boot_options_script}) || exit 1; cat > {esp}/loader/entries/{conf_name}-fallback.conf <<EOF\ntitle   Arch Linux{title_suffix} (fallback initramfs)\nlinux   /{vmlinuz}\n{ucode_line}initrd  /{initramfs_fb}\noptions $OPTS\nEOF",
                            vmlinuz = ka.vmlinuz,
                            initramfs_fb = ka.initramfs_fallback,
                        )));
                    }
                }

                cmds.push(chroot_cmd("env SYSTEMD_PAGER=cat SYSTEMD_COLORS=0 timeout 5s bootctl --no-pager list || true"));

                cmds.push(chroot_cmd(&format!(
                    "env SYSTEMD_PAGER=cat SYSTEMD_COLORS=0 timeout 5s bootctl --no-pager status >/dev/null 2>&1 || {{ if mountpoint -q /sys/firmware/efi/efivars || mount -t efivarfs efivarfs /sys/firmware/efi/efivars 2>/dev/null; then timeout 5 efibootmgr --create --disk /dev/$(lsblk -no pkname $(findmnt -n -o SOURCE {esp})) --part $(lsblk -no PARTN $(findmnt -n -o SOURCE {esp})) --loader '\\EFI\\systemd\\systemd-bootx64.efi' --label 'Linux Boot Manager' --unicode || true; fi; }}"
                )));
            }
            // 1: grub
            1 => {
                // GRUB's modules and grub.cfg live in /boot/grub on the root filesystem next to the
                // kernels, whatever the ESP mountpoint: grub-install's prefix and grub-mkconfig's
                // output must name the same directory, or GRUB stops at its prompt.
                //
                // When /boot is inside LUKS, grub-install refuses to run unless cryptodisk
                // is enabled; with it, the core image unlocks the volume (asking for the
                // passphrase) and grub-mkconfig emits the cryptomount lines.
                if storage_plan.boot_dir_encrypted() {
                    cmds.push(chroot_cmd(GRUB_ENABLE_CRYPTODISK_CMD));
                }
                if state.is_uefi() {
                    cmds.push(chroot_cmd(&format!(
                        "grub-install --target=x86_64-efi --efi-directory={esp} --boot-directory={GRUB_BOOT_DIR} --bootloader-id=GRUB"
                    )));
                } else {
                    cmds.push(chroot_cmd(&format!(
                        "grub-install --target=i386-pc --boot-directory={GRUB_BOOT_DIR} {device}"
                    )));
                }

                // For LUKS, inject rd.luks.name / root= into GRUB_CMDLINE_LINUX before grub-mkconfig
                if encrypted {
                    cmds.push(chroot_cmd(
                        &format!("OPTS=$({grub_boot_options_script}) || exit 1; \
                         sed -i \"s|^GRUB_CMDLINE_LINUX=.*|GRUB_CMDLINE_LINUX=\\\"$OPTS\\\"|\" /etc/default/grub")
                    ));
                }
                cmds.push(chroot_cmd(&format!(
                    "grub-mkconfig -o {GRUB_BOOT_DIR}/grub/grub.cfg"
                )));
            }
            // 2: EFISTUB — direct kernel boot via firmware
            2 => {
                if state.is_uefi() {
                    let first_kernel = state
                        .selected_kernels
                        .iter()
                        .next()
                        .cloned()
                        .unwrap_or_else(|| "linux".into());
                    let first_ka = kernel_artifacts(&first_kernel);

                    if uki {
                        // Copy the primary UKI to the removable-media path. With that copy the
                        // disk boots even if registering a firmware entry fails below, so a
                        // missing UKI is the one failure that leaves no boot path.
                        cmds.push(chroot_cmd(&format!(
                            "[ -s {esp}/EFI/Linux/{uki_default} ] || {{ echo \"ERROR: {esp}/EFI/Linux/{uki_default} was not built; nothing can boot\" >&2; exit 1; }}; \
                             install -D -m 0644 {esp}/EFI/Linux/{uki_default} {esp}/EFI/BOOT/BOOTX64.EFI",
                            uki_default = first_ka.uki_default,
                        )));

                        // mkinitcpio post hook: refresh the removable-media copy after every UKI
                        // rebuild, whether a kernel, microcode, firmware or mkinitcpio update
                        // caused it. The heredoc is quoted: `$f` belongs to the hook's shell.
                        cmds.push(chroot_cmd(&format!(
                            "install -d -m 0755 {post_dir} && cat > {post_dir}/{UKI_FALLBACK_POST_HOOK} <<'HOOK_EOF'\n\
#!/bin/sh\n\
# Written by archinstall-rs: copies the rebuilt UKI to the UEFI removable-media path.\n\
for f in {esp}/EFI/Linux/{uki_default} {esp}/EFI/Linux/{uki_fallback}; do\n\
  if [ -f \"$f\" ]; then exec /usr/bin/install -Dm 0644 \"$f\" {esp}/EFI/BOOT/BOOTX64.EFI; fi\n\
done\n\
echo \"archinstall-rs: no UKI in {esp}/EFI/Linux to copy to EFI/BOOT/BOOTX64.EFI\" >&2\n\
exit 1\n\
HOOK_EOF\n\
chmod 0755 {post_dir}/{UKI_FALLBACK_POST_HOOK}",
                            post_dir = MKINITCPIO_POST_DIR,
                            uki_default = first_ka.uki_default,
                            uki_fallback = first_ka.uki_fallback,
                        )));

                        // efibootmgr: drop only our EFISTUB UKI labels on this ESP, then register each kernel's UKI
                        let nvram_cleanup =
                            Self::efistub_nvram_cleanup_snippet(true, &state.selected_kernels);
                        let first_arch_snippet = Self::efistub_first_arch_reorder_snippet(
                            &Self::efistub_first_primary_label(&state.selected_kernels),
                        );
                        let mut efi_script = format!(
                            "if mountpoint -q /sys/firmware/efi/efivars || mount -t efivarfs efivarfs /sys/firmware/efi/efivars 2>/dev/null; then \
                             BOOTSRC=$(findmnt -n -o SOURCE {esp}); \
                             DISK=$(lsblk -no pkname \"$BOOTSRC\"); \
                             PART=$(lsblk -no PARTN \"$BOOTSRC\"); \
                             PARTUUID=$(lsblk -no PARTUUID \"$BOOTSRC\" 2>/dev/null | head -1 | tr 'A-Z' 'a-z'); \
                             {nvram_cleanup}; \
                             "
                        );
                        for kernel in state.selected_kernels.iter() {
                            let ka = kernel_artifacts(kernel);
                            let label_suffix = if kernel == "linux" {
                                String::new()
                            } else {
                                format!(" ({kernel})")
                            };
                            efi_script.push_str(&format!(
                                "efibootmgr --create --disk \"/dev/$DISK\" --part \"$PART\" --label 'Arch Linux{label_suffix}' --loader '\\EFI\\Linux\\{uki_default}' || \
                                 echo \"WARNING: efibootmgr failed for {kernel} UKI NVRAM entry\"; \
                                 efibootmgr --create --disk \"/dev/$DISK\" --part \"$PART\" --label 'Arch Linux{label_suffix} (fallback UKI)' --loader '\\EFI\\Linux\\{uki_fallback}' || \
                                 echo \"WARNING: efibootmgr failed for {kernel} fallback UKI NVRAM entry\"; ",
                                uki_default = ka.uki_default,
                                uki_fallback = ka.uki_fallback,
                            ));
                        }
                        efi_script.push_str(&first_arch_snippet);
                        efi_script.push_str(
                            "if [ -n \"$first_arch\" ]; then \
                               current=$(efibootmgr | awk -F'BootOrder: ' '/BootOrder:/{print $2}' | tr -d ' \\r'); \
                               if [ -n \"$current\" ]; then \
                                 rest=$(echo \"$current\" | awk -F, -v id=\"$first_arch\" '{out=\"\"; for(i=1;i<=NF;i++) if($i!=id) out=out (out?\",\":\"\") $i; print out}'); \
                                 efibootmgr -o \"$first_arch${rest:+,$rest}\" || true; \
                                 efibootmgr -n \"$first_arch\" || true; \
                               fi; \
                             fi; \
                             efibootmgr --verbose || true; fi",
                        );
                        cmds.push(chroot_cmd(&efi_script));
                    } else {
                        // Non-UKI: startup.nsh with FS-scanning loop (primary kernel only)
                        // The kernel and its initramfs must reach the ESP, or the firmware entry
                        // points at nothing; the fallback initramfs is optional.
                        for kernel in state.selected_kernels.iter() {
                            let ka = kernel_artifacts(kernel);
                            cmds.push(chroot_cmd(&format!(
                                "install -d -m 0755 {esp}/EFI/Linux && \
                                 for f in /boot/{vmlinuz} /boot/{initramfs}; do \
                                   [ -s \"$f\" ] || {{ echo \"ERROR: $f is missing; the EFISTUB entry would not boot\" >&2; exit 1; }}; \
                                   install -m 0644 \"$f\" {esp}/EFI/Linux/; \
                                 done; \
                                 if [ -f /boot/{initramfs_fb} ]; then \
                                   install -m 0644 /boot/{initramfs_fb} {esp}/EFI/Linux/; \
                                 else \
                                   echo \"EFISTUB-DIAG: no /boot/{initramfs_fb}; the fallback entry will not boot\"; \
                                 fi",
                                vmlinuz = ka.vmlinuz,
                                initramfs = ka.initramfs,
                                initramfs_fb = ka.initramfs_fallback,
                            )));
                        }
                        if let Some(u) = ucode {
                            cmds.push(chroot_cmd(&format!(
                                "if [ -f /boot/{u} ]; then install -Dm 0644 /boot/{u} {esp}/EFI/Linux/{u}; fi"
                            )));
                        }

                        let ucode_nsh = ucode
                            .map(|u| format!(" initrd=%d:\\EFI\\Linux\\{u}"))
                            .unwrap_or_default();
                        // startup.nsh and its kernel-upgrade refresh share one helper on the
                        // target. The options are expanded once here (the root UUID and
                        // subvolume do not change on upgrade) and baked into the helper, so the
                        // hook needs no shell quoting through pacman's Exec parser.
                        cmds.push(chroot_cmd(&format!(
                            "set -e; OPTS=$({boot_options_script}) || exit 1; \
install -d -m 0755 /usr/local/sbin; \
{{ echo \"#!/bin/sh\"; echo \"# Written by archinstall-rs: copies EFISTUB files to the ESP and rewrites startup.nsh.\"; \
echo \"set -eu\"; echo \"OPTS='$OPTS'\"; cat <<'HELPER_EOF'\n\
install -d -m 0755 {esp}/EFI/Linux\n\
for f in /boot/vmlinuz-* /boot/initramfs-*.img /boot/*-ucode.img; do\n\
  if [ -f \"$f\" ]; then install -m 0644 \"$f\" {esp}/EFI/Linux/\"${{f##*/}}\"; fi\n\
done\n\
cat > {esp}/startup.nsh <<NSHEOF\n\
@echo -off\n\
for %d in FS0 FS1 FS2 FS3 FS4 FS5 FS6 FS7 FS8 FS9\n\
  if exist %d:\\EFI\\Linux\\{vmlinuz} then\n\
    %d:\\EFI\\Linux\\{vmlinuz} $OPTS{ucode_nsh} initrd=%d:\\EFI\\Linux\\{initramfs}\n\
  endif\n\
endfor\n\
NSHEOF\n\
chmod 0644 {esp}/startup.nsh\n\
HELPER_EOF\n\
}} > {helper}; chmod 0755 {helper}; {helper}",
                            helper = EFISTUB_REFRESH_HELPER,
                            vmlinuz = first_ka.vmlinuz,
                            initramfs = first_ka.initramfs,
                        )));

                        // mkinitcpio post hook: rerun the helper after every initramfs rebuild,
                        // whether a kernel, microcode, firmware or mkinitcpio update caused it.
                        cmds.push(chroot_cmd(&format!(
                            "install -d -m 0755 {post_dir} && cat > {post_dir}/{EFISTUB_POST_HOOK} <<'HOOK_EOF'\n\
#!/bin/sh\n\
# Written by archinstall-rs: copies the rebuilt EFISTUB files to the ESP.\n\
exec {helper}\n\
HOOK_EOF\n\
chmod 0755 {post_dir}/{EFISTUB_POST_HOOK}",
                            post_dir = MKINITCPIO_POST_DIR,
                            helper = EFISTUB_REFRESH_HELPER,
                        )));

                        // efibootmgr: drop only our EFISTUB labels on this ESP, then register each kernel
                        let nvram_cleanup =
                            Self::efistub_nvram_cleanup_snippet(false, &state.selected_kernels);
                        let first_arch_snippet = Self::efistub_first_arch_reorder_snippet(
                            &Self::efistub_first_primary_label(&state.selected_kernels),
                        );
                        let mut efi_script = format!(
                            "registered=; if mountpoint -q /sys/firmware/efi/efivars || mount -t efivarfs efivarfs /sys/firmware/efi/efivars 2>/dev/null; then \
                             BOOTSRC=$(findmnt -n -o SOURCE {esp}); \
                             DISK=$(lsblk -no pkname \"$BOOTSRC\"); \
                             PART=$(lsblk -no PARTN \"$BOOTSRC\"); \
                             PARTUUID=$(lsblk -no PARTUUID \"$BOOTSRC\" 2>/dev/null | head -1 | tr 'A-Z' 'a-z'); \
                             {nvram_cleanup}; \
                             OPTS=$({boot_options_script}) || exit 1; \
                             echo \"EFISTUB-DIAG: esp={esp} bootsrc=$BOOTSRC disk=/dev/$DISK part=$PART\"; \
                             if [ -z \"$BOOTSRC\" ] || [ -z \"$DISK\" ] || [ -z \"$PART\" ]; then \
                               echo 'EFISTUB-DIAG: failed to resolve ESP source/disk/partition from findmnt/lsblk'; \
                               findmnt -no SOURCE {esp} || true; \
                               lsblk -f || true; \
                             fi; \
                             ls -l {esp}/EFI/Linux 2>/dev/null || echo 'EFISTUB-DIAG: EFI/Linux missing or unreadable'; "
                        );
                        let ucode_efi = ucode
                            .map(|u| format!("initrd=\\\\\\\\EFI\\\\\\\\Linux\\\\\\\\{u} "))
                            .unwrap_or_default();
                        for kernel in state.selected_kernels.iter() {
                            let ka = kernel_artifacts(kernel);
                            let label_suffix = if kernel == "linux" {
                                String::new()
                            } else {
                                format!(" ({kernel})")
                            };
                            efi_script.push_str(&format!(
                                "for req in {vmlinuz} {initramfs} {initramfs_fb}; do \
                                   if [ ! -f {esp}/EFI/Linux/$req ]; then \
                                     echo \"EFISTUB-DIAG: missing ESP artifact {esp}/EFI/Linux/$req\"; \
                                   fi; \
                                 done; \
                                 out=$(efibootmgr --create --disk \"/dev/$DISK\" --part \"$PART\" --label 'Arch Linux{label_suffix}' --loader '\\EFI\\Linux\\{vmlinuz}' --unicode \"$OPTS {ucode_efi}initrd=\\\\\\\\EFI\\\\\\\\Linux\\\\\\\\{initramfs}\" 2>&1); rc=$?; \
                                 [ $rc -eq 0 ] && registered=1; \
                                 if [ $rc -ne 0 ]; then \
                                   echo \"WARNING: efibootmgr failed; ESP has {esp}/startup.nsh as fallback\"; \
                                   echo \"EFISTUB-DIAG: primary efibootmgr rc=$rc kernel={kernel}\"; \
                                   echo \"$out\"; \
                                 fi; \
                                 out=$(efibootmgr --create --disk \"/dev/$DISK\" --part \"$PART\" --label 'Arch Linux{label_suffix} (fallback initramfs)' --loader '\\EFI\\Linux\\{vmlinuz}' --unicode \"$OPTS {ucode_efi}initrd=\\\\\\\\EFI\\\\\\\\Linux\\\\\\\\{initramfs_fb}\" 2>&1); rc=$?; \
                                 if [ $rc -ne 0 ]; then \
                                   echo \"WARNING: efibootmgr failed for {kernel} fallback NVRAM entry\"; \
                                   echo \"EFISTUB-DIAG: fallback efibootmgr rc=$rc kernel={kernel}\"; \
                                   echo \"$out\"; \
                                 fi; ",
                                vmlinuz = ka.vmlinuz,
                                initramfs = ka.initramfs,
                                initramfs_fb = ka.initramfs_fallback,
                            ));
                        }
                        efi_script.push_str(&first_arch_snippet);
                        efi_script.push_str(
                            "if [ -n \"$first_arch\" ]; then \
                               current=$(efibootmgr | awk -F'BootOrder: ' '/BootOrder:/{print $2}' | tr -d ' \\r'); \
                               if [ -n \"$current\" ]; then \
                                 rest=$(echo \"$current\" | awk -F, -v id=\"$first_arch\" '{out=\"\"; for(i=1;i<=NF;i++) if($i!=id) out=out (out?\",\":\"\") $i; print out}'); \
                                 efibootmgr -o \"$first_arch${rest:+,$rest}\" || true; \
                                 efibootmgr -n \"$first_arch\" || true; \
                               fi; \
                             fi; \
                             efibootmgr --verbose || true; \
                             else \
                             echo 'WARNING: efivarfs unavailable; skipping EFISTUB NVRAM entry creation'; \
                             echo 'EFISTUB-DIAG: /sys/firmware/efi state and mounts follow'; \
                             ls -ld /sys/firmware/efi /sys/firmware/efi/efivars 2>/dev/null || true; \
                             mount | grep -i efivarfs || true; \
                             fi; \
                             [ -n \"$registered\" ] || { echo 'ERROR: no firmware boot entry was created for the kernel. Without Unified Kernel Images, EFISTUB needs one; the remaining startup.nsh only runs from a UEFI shell. Enable Unified Kernel Images or choose another bootloader.' >&2; exit 1; }",
                        );
                        cmds.push(chroot_cmd(&efi_script));
                    }
                }
            }
            3 => {
                cmds.extend(Self::limine_install_chroot_commands(
                    state,
                    device,
                    boot_options_script.as_str(),
                    esp,
                ));
            }
            _ => {}
        }

        state.debug_log(&format!(
            "bootloader: choice={} mode={} (uefi={}, encrypted={}, uki={}, esp={}, kernels={:?})",
            match state.bootloader_index {
                0 => "systemd-boot",
                1 => "grub",
                2 => "efistub",
                3 => "limine",
                _ => "unknown",
            },
            if state.is_uefi() { "UEFI" } else { "BIOS" },
            state.is_uefi(),
            encrypted,
            uki,
            esp,
            state.selected_kernels,
        ));

        BootloaderPlan::new(cmds)
    }
}

#[cfg(test)]
mod tests {
    use super::BootloaderService;
    use crate::app::AppState;
    use crate::core::storage::ValidationError;

    #[test]
    fn boot_options_rootflags_appended_once_per_variant() {
        let plain = BootloaderService::boot_options_script(false, &Ok(Some("@".into())));
        assert_eq!(plain.matches("rootflags=subvol=@").count(), 1, "{plain}");
        assert!(
            plain.contains("root=UUID=$rootuuid rw rootflags=subvol=@\""),
            "{plain}"
        );

        let luks = BootloaderService::boot_options_script(true, &Ok(Some("@".into())));
        // rd.luks.name and cryptdevice; an encrypted root has no unencrypted fallback (E6).
        assert_eq!(
            luks.matches(" rw rootflags=subvol=@\"").count(),
            2,
            "{luks}"
        );
        assert!(!luks.contains(" rw\""), "{luks}");

        for encrypted in [false, true] {
            let none = BootloaderService::boot_options_script(encrypted, &Ok(None));
            assert!(!none.contains("rootflags"), "{none}");
        }
    }

    #[test]
    fn boot_options_refuse_empty_lookups() {
        use std::os::unix::fs::PermissionsExt;
        // Earlier releases printed `root=UUID= rw` and succeeded when blkid found nothing.
        let base = std::env::temp_dir().join(format!("ai-bootopts-{}", std::process::id()));
        let run = |name: &str, findmnt: &str, blkid: &str| {
            let bin = base.join(name);
            std::fs::create_dir_all(&bin).unwrap();
            for (cmd, body) in [("findmnt", findmnt), ("blkid", blkid)] {
                let path = bin.join(cmd);
                std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let script = BootloaderService::boot_options_script(false, &Ok(None));
            let path = format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            );
            let out = std::process::Command::new("bash")
                .args(["-c", &format!("OPTS=$({script}) || exit 1; echo \"$OPTS\"")])
                .env("PATH", path)
                .output()
                .unwrap();
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).into_owned()
                    + &String::from_utf8_lossy(&out.stderr),
            )
        };
        let (ok, out) = run("nomount", "exit 1", "echo u");
        assert!(!ok && out.contains("no device is mounted at /"), "{out}");
        let (ok, out) = run("nouuid", "echo '/dev/vda2[/@]'", "exit 2");
        assert!(!ok && out.contains("no UUID for /dev/vda2"), "{out}");
        let (ok, out) = run("ok", "echo '/dev/vda2[/@]'", "echo 1234");
        assert!(ok && out.trim() == "root=UUID=1234 rw", "{out}");
        std::fs::remove_dir_all(&base).ok();
    }

    /// Runs the encrypted-root options script with stubbed tools and a sandboxed
    /// `/etc/mkinitcpio.conf` (systemd hooks). `findmnt` prints `rootdev`; `cat` resolves
    /// `/sys/class/block/dm-0/dm/name` to `cryptroot`; `cryptsetup status` fails unless
    /// `luks_open`.
    fn run_encrypted_options(name: &str, rootdev: &str, luks_open: bool) -> (bool, String) {
        let dir = std::env::temp_dir().join(format!("ai-luksopts-{}-{name}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            dir.join("mkinitcpio.conf"),
            "HOOKS=(base systemd autodetect block sd-encrypt filesystems)\n",
        )
        .unwrap();
        // The status is printed only in the C locale, the way a translated cryptsetup would
        // break a parser that does not ask for it.
        let status = if luks_open {
            "[ \"$LC_ALL\" = C ] || { echo '  Typ:  LUKS2'; exit 0; }; \
             [ \"$2\" = cryptroot ] || { echo \"Device $2 not found\" >&2; exit 4; }; \
             echo '  type:    LUKS2'; echo '  device:  /dev/vda2'"
        } else {
            "echo \"Device $2 not found\" >&2; exit 4"
        };
        for (cmd, body) in [
            ("findmnt", format!("echo '{rootdev}'")),
            (
                "realpath",
                "case \"${!#}\" in \
                   (/dev/mapper/cryptroot|/dev/dm-0|/dev/disk/by-id/dm-name-cryptroot|/dev/disk/by-uuid/root-fs) echo /dev/dm-0;; \
                   (*) echo \"${!#}\";; esac"
                    .to_string(),
            ),
            (
                "cat",
                "[ \"$1\" = /sys/class/block/dm-0/dm/name ] && { echo cryptroot; exit 0; }; \
                 exit 1"
                    .to_string(),
            ),
            ("cryptsetup", status.to_string()),
            (
                "blkid",
                "[ \"${!#}\" = /dev/vda2 ] && echo LUKS-UUID || exit 2".to_string(),
            ),
        ] {
            // Written by a child process: a descriptor held open here could be inherited by
            // a sibling test's fork, and executing the stub would then fail with ETXTBSY.
            let out = std::process::Command::new("sh")
                .args([
                    "-c",
                    "printf '%s\\n' \"#!/bin/bash\" \"$2\" > \"$1\" && chmod 755 \"$1\"",
                ])
                .arg("sh")
                .arg(bin.join(cmd))
                .arg(body)
                .status()
                .unwrap();
            assert!(out.success());
        }
        let script = BootloaderService::boot_options_script(true, &Ok(None)).replace(
            "/etc/mkinitcpio.conf",
            &dir.join("mkinitcpio.conf").display().to_string(),
        );
        let out = std::process::Command::new("bash")
            .args([
                "--norc",
                "--noprofile",
                "-c",
                &format!("OPTS=$({script}) || exit 1; echo \"$OPTS\""),
            ])
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    bin.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).ok();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr),
        )
    }

    #[test]
    fn encrypted_boot_options_resolve_dm_nodes_to_the_mapper() {
        for (name, rootdev) in [
            ("mapper", "/dev/mapper/cryptroot[/@]"),
            ("dm", "/dev/dm-0"),
            ("by-id", "/dev/disk/by-id/dm-name-cryptroot"),
            ("by-uuid", "/dev/disk/by-uuid/root-fs[/@]"),
        ] {
            let (ok, out) = run_encrypted_options(name, rootdev, true);
            assert!(ok, "{rootdev}: {out}");
            assert_eq!(
                out.trim(),
                "rd.luks.name=LUKS-UUID=cryptroot root=/dev/mapper/cryptroot rw",
                "{rootdev}"
            );
        }
    }

    #[test]
    fn encrypted_boot_options_fail_instead_of_dropping_the_unlock() {
        // Earlier releases fell back to `root=UUID=` here, and the system could not find its
        // root at boot (E6).
        let (ok, out) = run_encrypted_options("closed", "/dev/vda2", false);
        assert!(!ok, "{out}");
        assert!(out.contains("is not an open LUKS volume"), "{out}");
        assert!(!out.contains("root=UUID="), "{out}");
    }

    #[test]
    fn boot_options_unsafe_subvolume_aborts_the_caller() {
        let script = BootloaderService::boot_options_script(
            false,
            &Err(ValidationError {
                message: "unsafe".into(),
            }),
        );
        assert!(!script.contains("rootflags"), "{script}");
        // Same propagation pattern the bootloader call sites use.
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!("OPTS=$({script}) || exit 1; echo reached"))
            .output()
            .expect("bash runs");
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stdout).contains("reached"));
        assert!(String::from_utf8_lossy(&out.stderr).contains("unsafe btrfs root subvolume"));
    }

    #[test]
    fn systemd_boot_ucode_line_ends_in_a_real_newline() {
        assert_eq!(
            super::systemd_boot_ucode_line(Some("amd-ucode.img")),
            "initrd  /amd-ucode.img\n"
        );
        assert_eq!(super::systemd_boot_ucode_line(None), "");
    }

    #[test]
    fn effective_bios_grub_disk_passes_through_partition_target() {
        let mut state = AppState::new(true);
        state.bootloader_index = 1;
        assert_eq!(
            BootloaderService::effective_bios_grub_disk(&state, "/dev/zda").as_str(),
            "/dev/zda"
        );
    }

    #[test]
    fn effective_bios_grub_disk_non_grub_returns_empty_for_empty_target() {
        let state = AppState::new(true);
        assert!(BootloaderService::effective_bios_grub_disk(&state, "").is_empty());
    }

    #[test]
    fn effective_bios_grub_disk_limine_passes_through_partition_target() {
        let mut state = AppState::new(true);
        state.bootloader_index = 3;
        state.firmware_uefi_override = Some(false);
        assert_eq!(
            BootloaderService::effective_bios_grub_disk(&state, "/dev/zda").as_str(),
            "/dev/zda"
        );
    }

    #[test]
    fn effective_bios_grub_disk_limine_empty_on_uefi_override() {
        let mut state = AppState::new(true);
        state.bootloader_index = 3;
        state.firmware_uefi_override = Some(true);
        assert!(BootloaderService::effective_bios_grub_disk(&state, "").is_empty());
    }
}
