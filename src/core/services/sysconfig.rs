use crate::common::install_cmd::InstallCmd;
use crate::core::services::bootloader::{BootloaderService, kernel_artifacts};
use crate::core::state::AppState;
use crate::core::storage::StoragePlan;

#[derive(Clone, Debug)]
pub struct SysConfigPlan {
    pub commands: Vec<InstallCmd>,
}

impl SysConfigPlan {
    pub fn new(commands: Vec<InstallCmd>) -> Self {
        Self { commands }
    }
}

pub struct SysConfigService;

impl SysConfigService {
    pub fn build_plan(state: &AppState, storage_plan: &StoragePlan) -> SysConfigPlan {
        let mut cmds: Vec<InstallCmd> = Vec::new();
        // Only an encrypted root needs the initramfs hook and kernel unlock options; other
        // volumes are unlocked from /etc/crypttab once the root is mounted.
        let encrypted = storage_plan.root_encrypted();
        let uki = BootloaderService::uki_requested(state);
        let boot_options_script =
            BootloaderService::boot_options_script(encrypted, &storage_plan.root_subvolume());

        const MKINITCPIO_P: &str = "out=$(mkinitcpio -P 2>&1); rc=$?; printf '%s\\n' \"$out\"; if [ \"$rc\" -ne 0 ]; then if printf '%s\\n' \"$out\" | grep -q '^==> ERROR:'; then exit \"$rc\"; fi; if printf '%s\\n' \"$out\" | grep -q 'WARNING: errors were encountered during the build'; then echo 'mkinitcpio returned warnings-only non-zero exit; continuing install' >&2; else exit \"$rc\"; fi; fi";

        // Helper: wrap a command to run inside the target system via arch-chroot
        fn chroot_cmd(inner: &str) -> InstallCmd {
            // Escape single quotes for safe embedding within single-quoted bash -lc
            let escaped = inner.replace("'", "'\\''");
            InstallCmd::shell(format!("arch-chroot /mnt bash -lc '{escaped}'"))
        }

        // Timezone and hardware clock
        let timezone = if state.timezone_value.is_empty() {
            "UTC".to_string()
        } else {
            state.timezone_value.clone()
        };
        // A missing zone would leave a dangling /etc/localtime and the clock in UTC.
        cmds.push(chroot_cmd(&format!(
            "[ -f /usr/share/zoneinfo/{timezone} ] || {{ echo \"ERROR: unknown timezone {timezone}\" >&2; exit 1; }}; \
             ln -sf /usr/share/zoneinfo/{timezone} /etc/localtime"
        )));
        cmds.push(chroot_cmd("hwclock --systohc"));

        // Locale configuration
        let language = state
            .locale_language_options
            .get(state.locale_language_index)
            .cloned()
            .unwrap_or_else(|| "en_US.UTF-8".to_string());
        let encoding = state
            .locale_language_to_encoding
            .get(&language)
            .cloned()
            .unwrap_or_else(|| "UTF-8".to_string());
        let locale_gen_line = format!("{language} {encoding}");
        // Ensure desired locale line is uncommented or appended in /etc/locale.gen
        cmds.push(chroot_cmd(&format!(
            "sed -i 's/^#\\s*{locale_gen_line}/{locale_gen_line}/' /etc/locale.gen"
        )));
        cmds.push(chroot_cmd(&format!(
            "grep -q '^{locale_gen_line}$' /etc/locale.gen || echo '{locale_gen_line}' >> /etc/locale.gen"
        )));
        cmds.push(chroot_cmd("locale-gen"));

        // /etc/locale.conf
        cmds.push(chroot_cmd(&format!(
            "printf 'LANG=%s\\n' '{language}' > /etc/locale.conf"
        )));

        // /etc/vconsole.conf (keyboard layout)
        let keymap = state
            .keyboard_layout_options
            .get(state.keyboard_layout_index)
            .cloned()
            .unwrap_or_else(|| "us".to_string());
        cmds.push(chroot_cmd(&format!(
            "printf 'KEYMAP=%s\\n' '{keymap}' > /etc/vconsole.conf"
        )));

        // Hostname and hosts
        let hostname = if state.hostname_value.is_empty() {
            "archlinux".to_string()
        } else {
            state.hostname_value.clone()
        };
        cmds.push(chroot_cmd(&format!(
            "printf '%s\\n' '{hostname}' > /etc/hostname"
        )));
        cmds.push(chroot_cmd(&format!(
            "printf '%s\\n%s\\n%s\\n' '127.0.0.1   localhost' '::1         localhost' '127.0.1.1   {hostname}.localdomain {hostname}' > /etc/hosts"
        )));

        // Enable NetworkManager if chosen
        if state.network_mode_index == 2 {
            cmds.push(InstallCmd::shell(
                "systemctl --root=/mnt enable NetworkManager",
            ));
        }

        // Enable NTP if chosen (avoid timedatectl in chroot)
        if state.ats_enabled {
            cmds.push(InstallCmd::shell(
                "systemctl --root=/mnt enable systemd-timesyncd",
            ));
        }

        // Enable SSH daemon when the active profile selects the SSH server type
        // (openssh installs the `sshd.service` unit on Arch).
        let profile = state.active_profile();
        let wants_sshd = profile.server_types.contains_key("sshd");
        let openssh_in_server_pkgs = profile.has_server_package("sshd", "openssh");
        let openssh_in_additional_pkgs = state
            .additional_packages
            .iter()
            .any(|p| p.name == "openssh");
        if wants_sshd && (openssh_in_server_pkgs || openssh_in_additional_pkgs) {
            cmds.push(InstallCmd::shell("systemctl --root=/mnt enable sshd"));
        }

        // Root password (set only if provided and confirmed). Dry-run plans the same step;
        // only the runner decides whether to execute it.
        if !state.root_password.is_empty() && state.root_password == state.root_password_confirm {
            cmds.push(InstallCmd::Chpasswd {
                target_root: "/mnt".into(),
                entries: vec![("root".into(), state.root_password.clone())],
            });
        }

        // AUR helper (optional). One step, so its EXIT trap removes the temporary build user
        // and its passwordless pacman rule whether the build succeeds or fails; the step
        // still fails when the build does.
        if state.aur_selected {
            let (helper, toolchain) = match state.aur_helper_index {
                Some(1) => ("paru", "rust"),
                _ => ("yay", "go"),
            };
            let script = [
                "set -e".to_string(),
                "cleanup() { rm -f /etc/sudoers.d/aurbuild; userdel -r aurbuild 2>/dev/null || true; rm -rf /tmp/yay /tmp/paru; }".into(),
                "trap cleanup EXIT".into(),
                "id -u aurbuild >/dev/null 2>&1 || useradd -m -s /bin/bash aurbuild".into(),
                "install -d -m0755 /etc/sudoers.d".into(),
                "printf '%s\\n' 'aurbuild ALL=(ALL) NOPASSWD: /usr/bin/pacman' > /etc/sudoers.d/aurbuild".into(),
                "chmod 0440 /etc/sudoers.d/aurbuild".into(),
                format!("pacman -Syu --noconfirm --needed base-devel git {toolchain}"),
                format!(
                    "sudo -u aurbuild bash -lc 'cd /tmp && rm -rf {helper} && git clone https://aur.archlinux.org/{helper}.git && cd {helper} && makepkg -si --noconfirm'"
                ),
                format!("{helper} --version"),
            ]
            .join("\n");
            cmds.push(chroot_cmd(&script));
        }

        // UKI: kernel cmdline file, output dir, and preset per kernel must exist before mkinitcpio -P.
        let esp = storage_plan.esp_chroot_mountpoint();
        if uki {
            cmds.push(chroot_cmd(&format!(
                "install -d -m 0755 /etc/kernel && OPTS=$({boot_options_script}) && printf '%s\\n' \"$OPTS\" > /etc/kernel/cmdline"
            )));
            cmds.push(chroot_cmd(&format!("install -d -m 0755 {esp}/EFI/Linux")));
            for kernel in state.selected_kernels.iter() {
                let ka = kernel_artifacts(kernel);
                cmds.push(chroot_cmd(&format!(
                    "PRESET=/etc/mkinitcpio.d/{preset}; \
                     if [ -f \"$PRESET\" ]; then \
                       sed -i -E 's/^default_image=/#default_image=/' \"$PRESET\"; \
                       sed -i -E 's/^fallback_image=/#fallback_image=/' \"$PRESET\"; \
                       sed -i -E 's|^#?default_uki=.*|default_uki=\"{esp}/EFI/Linux/{uki_default}\"|' \"$PRESET\"; \
                       grep -q '^default_uki=' \"$PRESET\" || printf '%s\\n' 'default_uki=\"{esp}/EFI/Linux/{uki_default}\"' >> \"$PRESET\"; \
                       sed -i -E 's|^#?fallback_uki=.*|fallback_uki=\"{esp}/EFI/Linux/{uki_fallback}\"|' \"$PRESET\"; \
                       grep -q '^fallback_uki=' \"$PRESET\" || printf '%s\\n' 'fallback_uki=\"{esp}/EFI/Linux/{uki_fallback}\"' >> \"$PRESET\"; \
                     fi",
                    preset = ka.preset,
                    uki_default = ka.uki_default,
                    uki_fallback = ka.uki_fallback,
                )));
            }
        }

        // mkinitcpio: for LUKS, ensure the correct encrypt hook is present.
        // Modern Arch (mkinitcpio >=37) defaults to `systemd` hooks → use `sd-encrypt`.
        // Older ISOs still ship `udev` hooks → need `encrypt` instead.  Detect which is
        // active and insert the matching hook after `block` (idempotent: skip if already there).
        // Also ensure `systemd` users have `sd-vconsole` (not `keymap consolefont`).
        if encrypted {
            cmds.push(chroot_cmd(
                "if grep -qP '^HOOKS=.*\\bsystemd\\b' /etc/mkinitcpio.conf; then \
                   grep -qP '^HOOKS=.*\\bsd-encrypt\\b' /etc/mkinitcpio.conf || \
                     sed -i '/^HOOKS=/s/\\bblock\\b/block sd-encrypt/' /etc/mkinitcpio.conf; \
                 else \
                   grep -qP '^HOOKS=.*\\bencrypt\\b' /etc/mkinitcpio.conf || \
                     sed -i '/^HOOKS=/s/\\bblock\\b/block encrypt/' /etc/mkinitcpio.conf; \
                 fi",
            ));
        }
        if encrypted || uki {
            cmds.push(chroot_cmd(MKINITCPIO_P));
        }

        // Debug summary (log only, do not add to command list)
        state.debug_log(&format!(
            "sysconfig: hostname={} timezone={} ats={} kernels={} addpkgs={} sudoers_edits={} aur_selected={} aur_helper={} uki={}",
            hostname,
            timezone,
            state.ats_enabled,
            state.selected_kernels.len(),
            state.additional_packages.len(),
            if state.aur_selected { 1 } else { 0 },
            state.aur_selected,
            state
                .aur_helper_index
                .map(|i| if i == 1 { "paru" } else { "yay" })
                .unwrap_or("none"),
            uki
        ));

        SysConfigPlan::new(cmds)
    }
}
