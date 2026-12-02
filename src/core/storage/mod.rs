pub mod planner;

use std::fmt;

use crate::common::install_cmd::InstallCmd;

#[derive(Clone, Debug)]
pub struct StoragePlan {
    pub devices: Vec<PlannedDevice>,
    pub mounts: Vec<PlannedMount>,
    pub mode: StorageMode,
    /// LUKS volumes the user opened before a pre-mounted install. Kept apart from the
    /// volumes this plan creates: they are never formatted, opened or closed here, so they
    /// must not reach [`StoragePlan::luks_mapper_names`] (pre-cleanup closes those).
    pub existing_luks: Vec<ExistingLuksVolume>,
    /// Layered device stacks for LVM, RAID, or multi-layer encryption setups.
    /// Empty for simple partition-based layouts. Command generation is stubbed (Phase 6).
    pub stacks: Vec<DeviceStack>,
}

/// An open LUKS volume found under a pre-mounted filesystem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExistingLuksVolume {
    /// The device-mapper name (`/dev/mapper/<mapper_name>`), checked against
    /// [`is_safe_existing_mapper_name`] before it is stored.
    pub mapper_name: String,
    /// The partition or disk that holds the LUKS header.
    pub backing_device: String,
    /// The mount source as findmnt reported it, without a btrfs `[/subvol]` suffix
    /// (`/dev/mapper/<name>`, or `/dev/dm-<n>` on some systems).
    pub mount_source: String,
}

/// A LUKS volume of the plan, created or pre-existing, as the boot setup needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuksVolume {
    pub mapper_name: String,
    pub backing_device: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageMode {
    Automatic,
    Manual,
    PreMounted,
}

#[derive(Clone, Debug)]
pub struct PlannedDevice {
    pub path: String,
    pub label: DiskLabel,
    /// Always true for planner-built devices: partitioning replaces the whole disk
    /// (preservation of existing partitions is not supported).
    pub wipe: bool,
    pub partitions: Vec<PlannedPartition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskLabel {
    Gpt,
    Msdos,
}

impl DiskLabel {
    pub fn as_parted_str(&self) -> &str {
        match self {
            DiskLabel::Gpt => "gpt",
            DiskLabel::Msdos => "msdos",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlannedPartition {
    pub number: u32,
    pub role: PartitionRole,
    pub start: String,
    pub end: String,
    pub filesystem: FilesystemSpec,
    pub flags: Vec<PartitionFlag>,
    pub encryption: Option<EncryptionSpec>,
    pub subvolumes: Vec<SubvolumeSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PartitionRole {
    Esp,
    BiosBoot,
    Swap,
    Root,
    Home,
    Var,
    Other(String),
}

impl PartitionRole {
    pub fn from_str_role(s: &str) -> Self {
        match s.to_uppercase().as_str() {
            "BOOT" | "EFI" | "ESP" => PartitionRole::Esp,
            "BIOS_BOOT" => PartitionRole::BiosBoot,
            "SWAP" => PartitionRole::Swap,
            "ROOT" => PartitionRole::Root,
            "HOME" => PartitionRole::Home,
            "VAR" => PartitionRole::Var,
            other => PartitionRole::Other(other.to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PartitionFlag {
    Esp,
    BiosGrub,
}

impl PartitionFlag {
    pub fn as_parted_str(&self) -> &str {
        match self {
            PartitionFlag::Esp => "esp",
            PartitionFlag::BiosGrub => "bios_grub",
        }
    }
}

#[derive(Clone, Debug)]
pub struct FilesystemSpec {
    pub fstype: String,
    pub mkfs_options: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct EncryptionSpec {
    pub method: EncryptionMethod,
    pub mapper_name: String,
    /// Passphrase for LUKS encryption (piped to cryptsetup via stdin at install time).
    /// Not optional: without it cryptsetup would prompt on a null stdin and fail after the
    /// disk was already wiped, so the planner rejects LUKS without a confirmed passphrase.
    pub passphrase: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncryptionMethod {
    Luks2,
}

// ── LVM / RAID / Volume layer abstractions (Phase 6) ──

/// LVM logical volume specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LvmSpec {
    pub vg_name: String,
    pub lv_name: String,
    /// Size expression: bytes, "100%FREE", or a parted-style unit like "50GiB".
    pub size: String,
}

/// Software RAID specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RaidSpec {
    /// RAID level: "0", "1", "5", "6", "10".
    pub level: String,
    /// Member device paths (partitions or other stacks).
    pub members: Vec<String>,
    /// md device name (used in /dev/md/<name>).
    pub name: String,
}

/// A single transformation layer in a device stack.
#[derive(Clone, Debug)]
pub enum VolumeLayer {
    Luks(EncryptionSpec),
    Lvm(LvmSpec),
    Raid(RaidSpec),
}

/// An ordered stack of volume transformations from a base device to a final usable device.
///
/// Represents chains like: `/dev/sda3` → LUKS → LVM VG/LV → filesystem → mount.
/// Each layer transforms the previous device path into a new one.
#[derive(Clone, Debug)]
pub struct DeviceStack {
    /// Base device path (e.g., a partition like "/dev/sda3").
    pub base: String,
    /// Ordered transformations applied on top of the base device.
    pub layers: Vec<VolumeLayer>,
    /// Filesystem to create on the final device.
    pub filesystem: Option<FilesystemSpec>,
}

impl DeviceStack {
    /// Resolve the final device path after all layers are applied.
    pub fn final_device_path(&self) -> String {
        let mut current = self.base.clone();
        for layer in &self.layers {
            match layer {
                VolumeLayer::Luks(enc) => {
                    current = format!("/dev/mapper/{}", enc.mapper_name);
                }
                VolumeLayer::Lvm(lvm) => {
                    current = format!("/dev/{}/{}", lvm.vg_name, lvm.lv_name);
                }
                VolumeLayer::Raid(raid) => {
                    current = format!("/dev/md/{}", raid.name);
                }
            }
        }
        current
    }

    /// Generate setup commands for this device stack.
    ///
    /// Walks each layer in order, tracking the current device path and emitting
    /// the commands needed to set up that layer. Finishes with filesystem creation
    /// on the final device when a `FilesystemSpec` is present.
    pub fn setup_commands(&self) -> Vec<InstallCmd> {
        let mut cmds = Vec::new();
        let mut current = self.base.clone();

        for layer in &self.layers {
            match layer {
                VolumeLayer::Luks(enc) => {
                    cmds.push(InstallCmd::shell(
                        "modprobe -q dm_crypt 2>/dev/null || modprobe -q dm-crypt 2>/dev/null || true",
                    ));
                    cmds.push(Self::luks_format_cmd(&current, &enc.passphrase));
                    cmds.push(InstallCmd::shell("udevadm settle"));
                    cmds.push(Self::luks_open_cmd(
                        &current,
                        &enc.mapper_name,
                        &enc.passphrase,
                    ));
                    current = format!("/dev/mapper/{}", enc.mapper_name);
                }
                VolumeLayer::Lvm(lvm) => {
                    cmds.push(InstallCmd::shell(format!("pvcreate {current}")));
                    cmds.push(InstallCmd::shell(format!(
                        "vgcreate {} {current}",
                        lvm.vg_name
                    )));
                    let size_flag = if lvm.size.contains('%') {
                        format!("-l {}", lvm.size)
                    } else {
                        format!("-L {}", lvm.size)
                    };
                    cmds.push(InstallCmd::shell(format!(
                        "lvcreate {size_flag} {} -n {}",
                        lvm.vg_name, lvm.lv_name
                    )));
                    current = format!("/dev/{}/{}", lvm.vg_name, lvm.lv_name);
                }
                VolumeLayer::Raid(raid) => {
                    let members_str = raid.members.join(" ");
                    cmds.push(InstallCmd::shell(format!(
                        "mdadm --create /dev/md/{} --level={} --raid-devices={} {}",
                        raid.name,
                        raid.level,
                        raid.members.len(),
                        members_str
                    )));
                    current = format!("/dev/md/{}", raid.name);
                }
            }
        }

        if let Some(ref fs) = self.filesystem {
            cmds.push(Self::mkfs_or_fail(&fs.fstype, &current));
        }

        cmds
    }

    /// LUKS format step; the runner passes the passphrase via stdin, so it never appears
    /// in a logged shell string.
    pub(crate) fn luks_format_cmd(device: &str, passphrase: &str) -> InstallCmd {
        InstallCmd::CryptsetupLuksFormat {
            device: device.to_string(),
            passphrase: passphrase.to_string(),
        }
    }

    /// LUKS open step; passphrase handling matches [`Self::luks_format_cmd`].
    pub(crate) fn luks_open_cmd(device: &str, mapper: &str, passphrase: &str) -> InstallCmd {
        InstallCmd::CryptsetupOpen {
            device: device.to_string(),
            mapper: mapper.to_string(),
            passphrase: passphrase.to_string(),
        }
    }

    /// The command that creates `fstype` on `device`, or `None` for a filesystem the installer
    /// cannot create. [`StoragePlan::validate`] rejects those, so an unknown name never turns
    /// into a different filesystem.
    pub(crate) fn mkfs_command(fstype: &str, device: &str) -> Option<String> {
        Some(match fstype {
            "fat32" => format!("mkfs.fat -F 32 {device}"),
            "fat16" => format!("mkfs.fat -F 16 {device}"),
            "fat12" => format!("mkfs.fat -F 12 {device}"),
            "linux-swap" => format!("mkswap {device}"),
            "btrfs" => format!("mkfs.btrfs -f {device}"),
            "ext4" => format!("mkfs.ext4 -F {device}"),
            "ext3" => format!("mkfs.ext3 -F {device}"),
            "ext2" => format!("mkfs.ext2 -F {device}"),
            "xfs" => format!("mkfs.xfs -f {device}"),
            "f2fs" => format!("mkfs.f2fs -f {device}"),
            _ => return None,
        })
    }

    /// [`Self::mkfs_command`], or a command that fails the install for an unsupported name.
    fn mkfs_or_fail(fstype: &str, device: &str) -> InstallCmd {
        InstallCmd::shell(Self::mkfs_command(fstype, device).unwrap_or_else(|| {
            format!("echo 'Unsupported filesystem {fstype:?} for {device}' >&2; exit 1")
        }))
    }
}

/// Root filesystem of the Best-effort (automatic) layout.
///
/// A short list on purpose: manual mode offers every filesystem `DeviceStack::mkfs_command`
/// can create, the automatic layout only those that make sense for a new root. On BIOS the
/// root also holds `/boot`, which GRUB reads, so f2fs (incomplete GRUB support) is left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoRootFilesystem {
    /// The previous fixed choice, so configs without `root_filesystem` install as before.
    #[default]
    Btrfs,
    Ext4,
    Xfs,
}

impl AutoRootFilesystem {
    /// Popup order; the index of each entry is its row.
    pub const ALL: [AutoRootFilesystem; 3] = [Self::Btrfs, Self::Ext4, Self::Xfs];

    /// The fstype for the planner, the config value and the label shown on the Disks screen.
    pub fn name(self) -> &'static str {
        match self {
            Self::Btrfs => "btrfs",
            Self::Ext4 => "ext4",
            Self::Xfs => "xfs",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SubvolumeSpec {
    pub name: String,
    pub mountpoint: String,
    pub mount_options: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtrfsSubvolumePreset {
    Flat,
    Standard,
    Extended,
}

impl BtrfsSubvolumePreset {
    pub fn subvolumes(&self) -> Vec<SubvolumeSpec> {
        let default_opts = vec!["compress=zstd".into(), "noatime".into()];
        match self {
            BtrfsSubvolumePreset::Flat => vec![],
            BtrfsSubvolumePreset::Standard => vec![
                SubvolumeSpec {
                    name: "@".into(),
                    mountpoint: "/".into(),
                    mount_options: default_opts.clone(),
                },
                SubvolumeSpec {
                    name: "@home".into(),
                    mountpoint: "/home".into(),
                    mount_options: default_opts.clone(),
                },
                SubvolumeSpec {
                    name: "@snapshots".into(),
                    mountpoint: "/.snapshots".into(),
                    mount_options: default_opts,
                },
            ],
            BtrfsSubvolumePreset::Extended => vec![
                SubvolumeSpec {
                    name: "@".into(),
                    mountpoint: "/".into(),
                    mount_options: default_opts.clone(),
                },
                SubvolumeSpec {
                    name: "@home".into(),
                    mountpoint: "/home".into(),
                    mount_options: default_opts.clone(),
                },
                SubvolumeSpec {
                    name: "@var_log".into(),
                    mountpoint: "/var/log".into(),
                    mount_options: default_opts.clone(),
                },
                SubvolumeSpec {
                    name: "@snapshots".into(),
                    mountpoint: "/.snapshots".into(),
                    mount_options: default_opts,
                },
            ],
        }
    }

    pub fn label(&self) -> &str {
        match self {
            BtrfsSubvolumePreset::Flat => "Flat (no subvolumes)",
            BtrfsSubvolumePreset::Standard => "Standard (@, @home, @snapshots)",
            BtrfsSubvolumePreset::Extended => "Extended (@, @home, @var_log, @snapshots)",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlannedMount {
    pub source: String,
    pub target: String,
    pub fstype: String,
    pub options: Vec<String>,
    pub is_swap: bool,
    pub subvolume: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError {
    pub message: String,
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl StoragePlan {
    /// Collect all LUKS mapper names used by this plan (for pre-cleanup).
    pub fn luks_mapper_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for device in &self.devices {
            for part in &device.partitions {
                if let Some(enc) = &part.encryption {
                    names.push(enc.mapper_name.clone());
                }
            }
        }
        for stack in &self.stacks {
            for layer in &stack.layers {
                if let VolumeLayer::Luks(enc) = layer {
                    names.push(enc.mapper_name.clone());
                }
            }
        }
        names
    }

    /// Generate partition path for a device + partition number.
    /// Handles nvme-style devices (ending in digit) with a `p` separator.
    pub fn partition_path(device: &str, number: u32) -> String {
        if device.chars().last().is_some_and(|c| c.is_ascii_digit()) {
            format!("{device}p{number}")
        } else {
            format!("{device}{number}")
        }
    }

    pub fn partition_commands(&self) -> Vec<InstallCmd> {
        let mut cmds = Vec::new();

        for device in &self.devices {
            if device.wipe {
                cmds.push(InstallCmd::shell(format!("wipefs -a {}", device.path)));
            }

            cmds.push(InstallCmd::shell(format!(
                "parted -s {} mklabel {}",
                device.path,
                device.label.as_parted_str()
            )));
            cmds.push(InstallCmd::shell(format!(
                "partprobe {} || true",
                device.path
            )));
            cmds.push(InstallCmd::shell("udevadm settle"));

            for part in &device.partitions {
                // GPT takes a partition name here; msdos takes a partition type and refuses
                // anything but primary/logical/extended ("invalid token").
                let parted_type = match (&device.label, &part.role) {
                    (DiskLabel::Msdos, _) => "primary",
                    (_, PartitionRole::Esp) => "ESP",
                    (_, PartitionRole::BiosBoot) => "biosboot",
                    (_, PartitionRole::Swap) => "swap",
                    (_, PartitionRole::Root) => "root",
                    _ => "primary",
                };

                // biosboot partitions use only a label, no filesystem hint
                if part.role == PartitionRole::BiosBoot {
                    cmds.push(InstallCmd::shell(format!(
                        "parted -s {} mkpart {} {} {}",
                        device.path, parted_type, part.start, part.end
                    )));
                } else {
                    cmds.push(InstallCmd::shell(format!(
                        "parted -s {} mkpart {} {} {} {}",
                        device.path, parted_type, part.filesystem.fstype, part.start, part.end
                    )));
                }

                for flag in &part.flags {
                    cmds.push(InstallCmd::shell(format!(
                        "parted -s {} set {} {} on",
                        device.path,
                        part.number,
                        flag.as_parted_str()
                    )));
                }

                // biosboot partitions are not formatted
                if part.role == PartitionRole::BiosBoot {
                    continue;
                }

                let part_path = Self::partition_path(&device.path, part.number);

                if let Some(enc) = &part.encryption {
                    match enc.method {
                        EncryptionMethod::Luks2 => {
                            cmds.push(InstallCmd::shell(
                                "modprobe -q dm_crypt 2>/dev/null || modprobe -q dm-crypt 2>/dev/null || true",
                            ));
                            cmds.push(DeviceStack::luks_format_cmd(&part_path, &enc.passphrase));
                            cmds.push(InstallCmd::shell("udevadm settle"));
                            cmds.push(DeviceStack::luks_open_cmd(
                                &part_path,
                                &enc.mapper_name,
                                &enc.passphrase,
                            ));
                        }
                    }
                }

                let format_target = if let Some(enc) = &part.encryption {
                    format!("/dev/mapper/{}", enc.mapper_name)
                } else {
                    part_path
                };

                cmds.push(DeviceStack::mkfs_or_fail(
                    &part.filesystem.fstype,
                    &format_target,
                ));

                if !part.subvolumes.is_empty() && part.filesystem.fstype == "btrfs" {
                    cmds.push(InstallCmd::shell(format!("mount {format_target} /mnt")));
                    for sv in &part.subvolumes {
                        cmds.push(InstallCmd::shell(format!(
                            "btrfs subvolume create /mnt/{}",
                            sv.name
                        )));
                    }
                    cmds.push(InstallCmd::shell("umount /mnt"));
                }
            }

            cmds.push(InstallCmd::shell(format!(
                "partprobe {} || true",
                device.path
            )));
            cmds.push(InstallCmd::shell("udevadm settle"));
        }

        cmds
    }

    pub fn mount_commands(&self) -> Vec<String> {
        if self.mode == StorageMode::PreMounted {
            return vec![];
        }

        let mut cmds = Vec::new();
        cmds.push("mkdir -p /mnt".into());

        for mount in &self.mounts {
            if mount.is_swap {
                cmds.push(format!("swapon {}", mount.source));
            } else {
                let mut opts = mount.options.clone();
                if let Some(ref sv) = mount.subvolume {
                    opts.insert(0, format!("subvol={sv}"));
                }

                // Load FAT filesystem modules and verify support before mounting.
                //
                // On Arch ISOs the running kernel version can differ from the
                // module directory on disk (e.g. kernel 6.18.x booted but
                // /lib/modules/6.19.x on the squashfs).  The strategy is:
                //   1. Plain modprobe (works when versions match).
                //   2. Symlink an available module dir and depmod + retry.
                //   3. modprobe --force to bypass vermagic mismatch.
                //   4. Verify /proc/filesystems or fail with diagnostics.
                if mount.fstype == "vfat" {
                    cmds.push(
                        "modprobe -q fat 2>/dev/null; modprobe -q vfat 2>/dev/null; modprobe -q msdos 2>/dev/null; modprobe -q nls_cp437 2>/dev/null; modprobe -q nls_iso8859_1 2>/dev/null; modprobe -q nls_ascii 2>/dev/null; true"
                            .into(),
                    );
                    // Symlink mismatched module dir + depmod, then retry with --force
                    // to handle vermagic mismatch between kernel and module versions.
                    cmds.push(
                        "if ! grep -qE '\\bvfat\\b|\\bfat\\b|\\bmsdos\\b' /proc/filesystems; then if [ ! -d /lib/modules/$(uname -r) ]; then AVAIL=$(ls -1d /lib/modules/*/kernel 2>/dev/null | head -1 | sed 's|/kernel$||;s|.*/||'); if [ -n \"$AVAIL\" ]; then ln -sfn /lib/modules/\"$AVAIL\" /lib/modules/$(uname -r); fi; fi; depmod -a 2>/dev/null; modprobe fat 2>/dev/null; modprobe vfat 2>/dev/null; modprobe nls_cp437 2>/dev/null; modprobe nls_iso8859_1 2>/dev/null; modprobe nls_ascii 2>/dev/null; true; fi"
                            .into(),
                    );
                    // Last resort: force-load to bypass vermagic version check.
                    cmds.push(
                        "if ! grep -qE '\\bvfat\\b|\\bfat\\b|\\bmsdos\\b' /proc/filesystems; then modprobe --force fat 2>/dev/null; modprobe --force vfat 2>/dev/null; modprobe --force nls_cp437 2>/dev/null; modprobe --force nls_iso8859_1 2>/dev/null; modprobe --force nls_ascii 2>/dev/null; true; fi"
                            .into(),
                    );
                    // Verify FAT support is actually available before attempting mount
                    cmds.push(format!(
                        "grep -qE '\\bvfat\\b|\\bfat\\b|\\bmsdos\\b' /proc/filesystems || {{ echo 'ERROR: FAT filesystem support is not available in the running kernel after loading modules.' >&2; echo 'Cannot mount {} -- ensure CONFIG_VFAT_FS is enabled or the vfat module is loadable.' >&2; echo 'Running kernel: '$(uname -r) >&2; echo 'Available module dirs:' >&2; ls /lib/modules/ >&2 2>/dev/null; echo 'Available filesystems:' >&2; cat /proc/filesystems >&2; exit 1; }}",
                        mount.source
                    ));
                }

                let build_mount_cmd = |fstype: Option<&str>| -> String {
                    let type_flag = fstype.map(|t| format!("-t {t} ")).unwrap_or_default();
                    if opts.is_empty() {
                        if mount.target == "/mnt" {
                            format!("mount {type_flag}{} /mnt", mount.source)
                        } else {
                            format!("mount {type_flag}--mkdir {} {}", mount.source, mount.target)
                        }
                    } else {
                        let opt_str = opts.join(",");
                        if mount.target == "/mnt" {
                            format!("mount {type_flag}-o {opt_str} {} /mnt", mount.source)
                        } else {
                            format!(
                                "mount {type_flag}--mkdir -o {opt_str} {} {}",
                                mount.source, mount.target
                            )
                        }
                    }
                };

                if mount.fstype == "vfat" {
                    // FAT support verified above; try vfat first, fall back to fat/msdos
                    // for environments that register the type under a different name.
                    let cmd_vfat = build_mount_cmd(Some("vfat"));
                    let cmd_fat = build_mount_cmd(Some("fat"));
                    let cmd_msdos = build_mount_cmd(Some("msdos"));
                    cmds.push(format!("{cmd_vfat} || {cmd_fat} || {cmd_msdos}"));
                } else {
                    cmds.push(build_mount_cmd(None));
                }
            }
        }

        cmds
    }

    /// Checks that every planned mount and swap is active from its planned device, then writes
    /// `/etc/fstab` from the live mounts. Each check fails the install instead of printing a
    /// warning; the fstab is replaced, so a retried install does not list mounts twice.
    pub fn fstab_check_commands(&self) -> Vec<String> {
        let mut cmds = Vec::new();
        let created = self.mode != StorageMode::PreMounted;

        for mount in &self.mounts {
            // Pre-mounted filesystems were not created here, so their type is whatever the
            // user chose; only that they are still mounted from the same device matters.
            if created {
                cmds.push(filesystem_type_check(&mount.source, &mount.fstype));
            }
            cmds.push(if mount.is_swap {
                swap_active_check(&mount.source)
            } else {
                mounted_from_check(&mount.target, &mount.source)
            });
        }

        cmds.push(
            "genfstab -U /mnt > /mnt/etc/fstab.archinstall-rs && \
             mv /mnt/etc/fstab.archinstall-rs /mnt/etc/fstab"
                .into(),
        );
        cmds.extend(self.crypttab_commands());
        cmds
    }

    pub fn validate(&self) -> Vec<ValidationError> {
        let mut errors = Vec::new();

        if let Err(e) = self.root_subvolume() {
            errors.push(e);
        }

        if self.mode == StorageMode::PreMounted {
            let has_root = self.mounts.iter().any(|m| m.target == "/mnt");
            if !has_root {
                errors.push(ValidationError {
                    message: "Pre-mounted mode requires a filesystem mounted at /mnt".into(),
                });
            }
            return errors;
        }

        let has_root = self
            .devices
            .iter()
            .any(|d| d.partitions.iter().any(|p| p.role == PartitionRole::Root));
        if !has_root {
            errors.push(ValidationError {
                message: "No root partition defined".into(),
            });
        }

        // Which boot partitions the firmware and bootloader need is checked by the planner
        // (`firmware_layout_errors`), which knows the real firmware; auto layouts are built
        // for it. What the partition table itself can hold is checked here, for every mode.
        for device in &self.devices {
            if device.label != DiskLabel::Msdos {
                continue;
            }
            if device
                .partitions
                .iter()
                .any(|p| p.role == PartitionRole::BiosBoot)
            {
                errors.push(ValidationError {
                    message: "A BIOS boot partition only works on a GPT disk; remove it (GRUB \
                              and Limine use the gap after the MBR on msdos disks)."
                        .into(),
                });
            }
            // Every partition is created as primary; logical partitions are not supported.
            if device.partitions.len() > 4 {
                errors.push(ValidationError {
                    message: format!(
                        "An msdos disk holds at most 4 partitions here, but {} has {}. Use a \
                         GPT label or fewer partitions.",
                        device.path,
                        device.partitions.len()
                    ),
                });
            }
        }

        for device in &self.devices {
            for part in &device.partitions {
                let fstype = part.filesystem.fstype.as_str();
                if part.role == PartitionRole::Root
                    && matches!(fstype, "fat12" | "fat16" | "fat32" | "linux-swap")
                {
                    errors.push(ValidationError {
                        message: format!(
                            "The root partition #{} on {} cannot use {fstype}: it needs a Linux \
                             filesystem (btrfs, ext4, ext3, ext2, f2fs or xfs)",
                            part.number, device.path
                        ),
                    });
                } else if part.role != PartitionRole::BiosBoot
                    && DeviceStack::mkfs_command(fstype, "").is_none()
                {
                    errors.push(ValidationError {
                        message: format!(
                            "Unsupported filesystem \"{}\" for partition #{} on {}",
                            part.filesystem.fstype, part.number, device.path
                        ),
                    });
                }
            }
        }

        let mut mountpoints: Vec<&str> = Vec::new();
        for mount in &self.mounts {
            if mount.is_swap {
                continue;
            }
            if mountpoints.contains(&mount.target.as_str()) {
                errors.push(ValidationError {
                    message: format!("Duplicate mountpoint: {}", mount.target),
                });
            }
            mountpoints.push(&mount.target);
        }

        for device in &self.devices {
            for (i, a) in device.partitions.iter().enumerate() {
                for b in device.partitions.iter().skip(i + 1) {
                    if let (Ok(a_start), Ok(a_end), Ok(b_start), Ok(b_end)) = (
                        parse_parted_to_mib(&a.start),
                        parse_parted_to_mib(&a.end),
                        parse_parted_to_mib(&b.start),
                        parse_parted_to_mib(&b.end),
                    ) && a_start < b_end
                        && b_start < a_end
                    {
                        errors.push(ValidationError {
                            message: format!(
                                "Overlapping partitions: #{} and #{} on {}",
                                a.number, b.number, device.path
                            ),
                        });
                    }
                }
            }
        }

        errors
    }

    /// Packages with the check and repair tools (fsck, xfs_repair, btrfs check) for every
    /// filesystem the installer creates or the installed system mounts.
    ///
    /// pacstrap pulls in only `e2fsprogs` as a dependency. Without the others the target
    /// cannot check or repair its own filesystems, and systemd-fsck silently skips them at
    /// boot. Pre-mounted filesystems are included: the installed system mounts them too.
    pub fn filesystem_tools_packages(&self) -> std::collections::BTreeSet<&'static str> {
        let created = self
            .devices
            .iter()
            .flat_map(|d| d.partitions.iter().map(|p| p.filesystem.fstype.as_str()));
        let stacked = self
            .stacks
            .iter()
            .filter_map(|s| s.filesystem.as_ref().map(|f| f.fstype.as_str()));
        let mounted = self
            .mounts
            .iter()
            .filter(|m| !m.is_swap)
            .map(|m| m.fstype.as_str());
        created
            .chain(stacked)
            .chain(mounted)
            .filter_map(filesystem_tools_package)
            .collect()
    }

    pub fn root_device_path(&self) -> Option<String> {
        for mount in &self.mounts {
            if mount.target == "/mnt" && !mount.is_swap {
                return Some(mount.source.clone());
            }
        }
        None
    }

    /// What: Returns the btrfs subvolume the installed system's `/` lives on.
    ///
    /// Output:
    /// - `Ok(Some(name))` for a root mount with a subvolume, without a leading `/`
    ///   (pre-mounted findmnt reports `subvol=/@`, the kernel's `rootflags=subvol=` takes `@`).
    /// - `Ok(None)` for non-btrfs roots, the flat preset, or the top-level subvolume (`/`).
    /// - `Err` when the name contains characters outside `[A-Za-z0-9@._/-]`.
    ///
    /// Details:
    /// - The name is embedded unquoted in generated shell, heredocs and the kernel cmdline,
    ///   so anything outside the safe set is rejected rather than quoted.
    pub fn root_subvolume(&self) -> Result<Option<String>, ValidationError> {
        let Some(raw) = self
            .mounts
            .iter()
            .find(|m| m.target == "/mnt" && !m.is_swap)
            .and_then(|m| m.subvolume.as_deref())
        else {
            return Ok(None);
        };
        let name = raw.trim_start_matches('/');
        if name.is_empty() {
            return Ok(None);
        }
        let safe = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '/' | '-'));
        if !safe {
            return Err(ValidationError {
                message: format!(
                    "Root btrfs subvolume name {raw:?} contains characters outside [A-Za-z0-9@._/-]"
                ),
            });
        }
        Ok(Some(name.to_string()))
    }

    pub fn esp_device_path(&self) -> Option<String> {
        self.esp_mount().map(|m| m.source.clone())
    }

    /// Returns the chroot-relative ESP mountpoint (`/boot` or `/efi`).
    /// `/efi` wins when a FAT filesystem is mounted there (then `/boot` is a separate boot
    /// partition); otherwise `/boot`.
    pub fn esp_chroot_mountpoint(&self) -> &str {
        match self.esp_mount() {
            Some(m) if m.target == "/mnt/efi" => "/efi",
            _ => "/boot",
        }
    }

    /// The ESP: a FAT filesystem mounted at `/mnt/efi`, else at `/mnt/boot`. Any other
    /// filesystem at `/efi` is an ordinary data mount, not the ESP.
    fn esp_mount(&self) -> Option<&PlannedMount> {
        ["/mnt/efi", "/mnt/boot"].into_iter().find_map(|target| {
            self.mounts
                .iter()
                .find(|m| m.target == target && !m.is_swap && m.fstype == "vfat")
        })
    }

    /// Collect setup commands for all device stacks (LVM, RAID, multi-layer).
    /// Returns an empty vec for simple partition-based layouts with no stacks.
    pub fn stack_setup_commands(&self) -> Vec<InstallCmd> {
        let mut cmds = Vec::new();
        for stack in &self.stacks {
            cmds.extend(stack.setup_commands());
        }
        cmds
    }

    /// Every LUKS volume the installed system has to unlock: the ones this plan creates
    /// (with the partition that will hold the header) and the pre-mounted ones.
    pub fn luks_volumes(&self) -> Vec<LuksVolume> {
        let mut volumes = Vec::new();
        for device in &self.devices {
            for part in &device.partitions {
                if let Some(enc) = &part.encryption {
                    volumes.push(LuksVolume {
                        mapper_name: enc.mapper_name.clone(),
                        backing_device: Self::partition_path(&device.path, part.number),
                    });
                }
            }
        }
        for stack in &self.stacks {
            let mut current = stack.base.clone();
            for layer in &stack.layers {
                if let VolumeLayer::Luks(enc) = layer {
                    volumes.push(LuksVolume {
                        mapper_name: enc.mapper_name.clone(),
                        backing_device: current.clone(),
                    });
                }
                current = match layer {
                    VolumeLayer::Luks(enc) => format!("/dev/mapper/{}", enc.mapper_name),
                    VolumeLayer::Lvm(lvm) => format!("/dev/{}/{}", lvm.vg_name, lvm.lv_name),
                    VolumeLayer::Raid(raid) => format!("/dev/md/{}", raid.name),
                };
            }
        }
        for vol in &self.existing_luks {
            volumes.push(LuksVolume {
                mapper_name: vol.mapper_name.clone(),
                backing_device: vol.backing_device.clone(),
            });
        }
        volumes
    }

    /// The LUKS volume a mount source lies on, if any. Sources may carry a btrfs
    /// `[/subvol]` suffix; pre-mounted sources may also be a `/dev/dm-<n>` path.
    pub fn luks_volume_for_source(&self, source: &str) -> Option<LuksVolume> {
        let device = source_device(source);
        if let Some(vol) = self.existing_luks.iter().find(|v| {
            v.mount_source == device || format!("/dev/mapper/{}", v.mapper_name) == device
        }) {
            return Some(LuksVolume {
                mapper_name: vol.mapper_name.clone(),
                backing_device: vol.backing_device.clone(),
            });
        }
        if let Some(vol) = self
            .luks_volumes()
            .into_iter()
            .find(|v| format!("/dev/mapper/{}", v.mapper_name) == device)
        {
            return Some(vol);
        }
        // A stack whose last layer is not LUKS (LVM on LUKS) still lies inside a LUKS volume.
        self.stacks.iter().find_map(|s| {
            if s.final_device_path() != device {
                return None;
            }
            let mut current = s.base.clone();
            let mut found = None;
            for layer in &s.layers {
                if let VolumeLayer::Luks(enc) = layer
                    && found.is_none()
                {
                    found = Some(LuksVolume {
                        mapper_name: enc.mapper_name.clone(),
                        backing_device: current.clone(),
                    });
                }
                current = match layer {
                    VolumeLayer::Luks(enc) => format!("/dev/mapper/{}", enc.mapper_name),
                    VolumeLayer::Lvm(lvm) => format!("/dev/{}/{}", lvm.vg_name, lvm.lv_name),
                    VolumeLayer::Raid(raid) => format!("/dev/md/{}", raid.name),
                };
            }
            found
        })
    }

    fn mount_at(&self, target: &str) -> Option<&PlannedMount> {
        self.mounts
            .iter()
            .find(|m| m.target == target && !m.is_swap)
    }

    /// The LUKS volume holding the installed system's `/`, if it is encrypted.
    pub fn root_luks_volume(&self) -> Option<LuksVolume> {
        self.mount_at("/mnt")
            .and_then(|m| self.luks_volume_for_source(&m.source))
    }

    /// Whether `/` lies on LUKS. The initramfs encryption hook and the kernel unlock options
    /// follow this, not whether any volume is encrypted: other volumes are unlocked by the
    /// installed system through `/etc/crypttab` after the root is mounted.
    pub fn root_encrypted(&self) -> bool {
        self.root_luks_volume().is_some()
    }

    /// Whether `/boot` lies on a LUKS volume of this plan: the volume mounted at `/mnt/boot`,
    /// or the root's when nothing is mounted there (Best-effort on BIOS has no ESP). A boot
    /// loader then has to unlock the volume itself before it can read its own files.
    pub fn boot_dir_encrypted(&self) -> bool {
        self.mount_at("/mnt/boot")
            .or_else(|| self.mount_at("/mnt"))
            .is_some_and(|m| self.luks_volume_for_source(&m.source).is_some())
    }

    pub fn has_encryption(&self) -> bool {
        self.devices
            .iter()
            .any(|d| d.partitions.iter().any(|p| p.encryption.is_some()))
            || self
                .stacks
                .iter()
                .any(|s| s.layers.iter().any(|l| matches!(l, VolumeLayer::Luks(_))))
            || !self.existing_luks.is_empty()
    }

    /// The LUKS volumes that `/etc/crypttab` must unlock: every volume a filesystem or swap of
    /// the plan lies on, except the root's (the initramfs unlocks that one from the kernel
    /// options). One entry per volume, even when several btrfs subvolumes share it.
    pub fn crypttab_volumes(&self) -> Vec<LuksVolume> {
        let root = self.root_luks_volume().map(|v| v.mapper_name);
        let mut out: Vec<LuksVolume> = Vec::new();
        for mount in &self.mounts {
            let Some(vol) = self.luks_volume_for_source(&mount.source) else {
                continue;
            };
            if Some(&vol.mapper_name) == root.as_ref()
                || out.iter().any(|v| v.mapper_name == vol.mapper_name)
            {
                continue;
            }
            out.push(vol);
        }
        out
    }

    /// Writes `/mnt/etc/crypttab` for [`Self::crypttab_volumes`].
    ///
    /// The file is built in a temporary file with mode 0600 and renamed over the old one, so
    /// a retried install never lists a volume twice. Each entry takes the LUKS UUID of the
    /// backing device and fails the install when it cannot be read: an entry without a UUID
    /// would stop the installed system at boot. No keyfile: the passphrase is asked at boot.
    ///
    /// Without volumes, only entries left by an earlier attempt on the same (pre-mounted)
    /// root are removed: their volumes may no longer exist, and the boot would wait for
    /// them. The comments of the packaged file stay, and a file without entries is not
    /// touched.
    pub fn crypttab_commands(&self) -> Vec<String> {
        let volumes = self.crypttab_volumes();
        if volumes.is_empty() {
            return vec![
                "f=/mnt/etc/crypttab; \
                 if [ -f \"$f\" ] && grep -qE '^[[:space:]]*[^#[:space:]]' \"$f\"; then \
                 sed -i -E '/^[[:space:]]*[^#[:space:]]/d' \"$f\" || exit 1; fi"
                    .into(),
            ];
        }
        let mut script = String::from(
            "tmp=/mnt/etc/crypttab.archinstall-rs; rm -f \"$tmp\"; \
             (umask 077 && : > \"$tmp\") || exit 1",
        );
        for vol in volumes {
            let dev = shell_quote(&vol.backing_device);
            let mapper = shell_quote(&vol.mapper_name);
            script.push_str(&format!(
                "; uuid=$(cryptsetup luksUUID {dev}); \
                 [ -n \"$uuid\" ] || {{ echo \"ERROR: no LUKS UUID for {dev}\" >&2; exit 1; }}; \
                 printf '%s UUID=%s none luks\\n' {mapper} \"$uuid\" >> \"$tmp\" || exit 1"
            ));
        }
        script.push_str("; chmod 0600 \"$tmp\" && mv -f \"$tmp\" /mnt/etc/crypttab");
        vec![script]
    }
}

/// True when `size` is a plain decimal byte length (manual UI and typical configs).
/// Values like `100%` or `512MiB` are treated as absolute `parted` end coordinates.
/// The package with the tools for `fstype`, a planner name (`fat32`) or a kernel/findmnt
/// name (`vfat`). `None` for swap, the BIOS boot partition and types without a known package.
pub(crate) fn filesystem_tools_package(fstype: &str) -> Option<&'static str> {
    Some(match fstype {
        "btrfs" => "btrfs-progs",
        "ext2" | "ext3" | "ext4" => "e2fsprogs",
        "xfs" => "xfsprogs",
        "f2fs" => "f2fs-tools",
        "vfat" | "fat12" | "fat16" | "fat32" => "dosfstools",
        "exfat" => "exfatprogs",
        _ => return None,
    })
}

/// The mountpoint as the installed system sees it: a leading `/`, no empty or `.` components
/// and no trailing `/` (`home//` gives `/home`), or why it is refused. The manual editor and
/// the planner (which also checks loaded configurations) both use this rule.
///
/// Refused: a `..` component, which would let `/x/../boot` pass a check for `/boot` and still
/// mount there, and any byte outside `[A-Za-z0-9._@+-]` and `/`. The path ends up unquoted in
/// mount commands and in `/etc/fstab`, where whitespace, control characters and shell
/// metacharacters would break the command after the disk was wiped, or run something else.
pub fn validate_mountpoint(mountpoint: &str) -> Result<String, String> {
    let trimmed = mountpoint.trim();
    if let Some(bad) = trimmed
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '@' | '+' | '-')))
    {
        return Err(format!(
            "mountpoint {trimmed:?} contains {bad:?}; use only letters, digits, '/', '.', \
             '_', '@', '+' and '-'"
        ));
    }
    let mut parts = Vec::new();
    for part in trimmed.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                return Err(format!(
                    "mountpoint {trimmed:?} contains \"..\"; give the path without it"
                ));
            }
            other => parts.push(other),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

/// [`validate_mountpoint`] without the reason.
pub fn normalize_mountpoint(mountpoint: &str) -> Option<String> {
    validate_mountpoint(mountpoint).ok()
}

/// Longest mapper name accepted; device-mapper names are limited to 127 bytes.
const MAX_MAPPER_NAME_LEN: usize = 127;

/// The device-mapper name of a LUKS volume this installer creates for `mountpoint`
/// (already normalised): `cryptroot` for `/`, else `crypt-` and the path with `/` as `-`
/// (`/var/log` gives `crypt-var-log`). Bytes outside `[A-Za-z0-9_-]` become `_`, because the
/// name is used unquoted in kernel options and `/etc/crypttab`.
pub fn luks_mapper_name_for(mountpoint: &str) -> Result<String, String> {
    let mountpoint = validate_mountpoint(mountpoint)?;
    let mountpoint = mountpoint.as_str();
    if mountpoint == "/" {
        return Ok("cryptroot".into());
    }
    let path: String = mountpoint
        .trim_matches('/')
        .chars()
        .map(|c| match c {
            '/' => '-',
            c if c.is_ascii_alphanumeric() || c == '_' || c == '-' => c,
            _ => '_',
        })
        .collect();
    if path.is_empty() {
        return Err(format!(
            "no LUKS mapper name can be derived from {mountpoint:?}"
        ));
    }
    let name = format!("crypt-{path}");
    if name.len() > MAX_MAPPER_NAME_LEN {
        return Err(format!(
            "the LUKS mapper name for {mountpoint} would be longer than {MAX_MAPPER_NAME_LEN} \
             bytes; use a shorter mountpoint"
        ));
    }
    Ok(name)
}

/// Whether a pre-existing mapper name can be written unquoted into kernel options and
/// `/etc/crypttab`: `[A-Za-z0-9_.-]+`, not starting with `-` or `.`, at most 127 bytes.
pub fn is_safe_existing_mapper_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_MAPPER_NAME_LEN
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Mountpoints whose filesystem must not be a LUKS volume of its own: `/boot`, `/efi`, `/usr`,
/// `/etc` and anything below them. The boot loader or firmware reads `/boot` and `/efi` before
/// anything is unlocked (an encrypted `/boot` is supported only as part of the root, see
/// `boot_layout_error`); `/usr` and `/etc` are needed before `/etc/crypttab` can be processed.
/// A descendant counts too: GRUB reads `/boot/grub` before unlocking, and the root cannot
/// switch over without `/usr/lib`, yet neither makes `boot_dir_encrypted` true.
pub fn mountpoint_refuses_own_luks(mountpoint: &str) -> bool {
    ["/boot", "/efi", "/usr", "/etc"].iter().any(|early| {
        mountpoint
            .strip_prefix(early)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

pub(crate) fn spec_size_is_byte_length(size: &str) -> bool {
    let s = size.trim();
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A btrfs source as findmnt prints it carries the subvolume: `/dev/vda2[/@]`.
pub(crate) fn source_device(source: &str) -> &str {
    source.split('[').next().unwrap_or(source)
}

/// Fails unless `target` is a mountpoint whose (top) mount comes from `source`. Both sides are
/// resolved with `realpath`, so `/dev/mapper/<name>` and `/dev/dm-<n>` compare equal.
pub(crate) fn mounted_from_check(target: &str, source: &str) -> String {
    let target = shell_quote(target);
    let want = shell_quote(source_device(source));
    format!(
        "src=$(findmnt -rn -o SOURCE --mountpoint {target} | tail -n 1 | sed 's/\\[.*//'); \
         [ -n \"$src\" ] && [ \"$(realpath -- \"$src\")\" = \"$(realpath -- {want})\" ] || \
         {{ echo \"ERROR: {target} is not mounted from {want} (found: ${{src:-nothing}})\" >&2; exit 1; }}"
    )
}

/// Fails unless swap is active on `source` itself (not merely on some device).
pub(crate) fn swap_active_check(source: &str) -> String {
    let want = shell_quote(source);
    format!(
        "swapon --show=NAME --noheadings --raw | while read -r d; do realpath -- \"$d\"; done \
         | grep -qxF -- \"$(realpath -- {want})\" || \
         {{ echo \"ERROR: swap on {want} is not active\" >&2; exit 1; }}"
    )
}

/// Fails unless `source` holds the filesystem type the plan created (`swap` for swap).
pub(crate) fn filesystem_type_check(source: &str, fstype: &str) -> String {
    let want = match fstype {
        "fat32" | "fat16" | "fat12" => "vfat",
        other => other,
    };
    let dev = shell_quote(source_device(source));
    format!(
        "t=$(blkid -s TYPE -o value {dev}); [ \"$t\" = {want} ] || \
         {{ echo \"ERROR: {dev} holds '${{t:-no filesystem}}', expected {want}\" >&2; exit 1; }}",
        want = shell_quote(want)
    )
}

/// Partitions start on 1 MiB boundaries. The first MiB holds the partition table (and the gap
/// GRUB uses on msdos disks); on GPT the last MiB is kept free for the backup table.
pub(crate) const PARTITION_ALIGN_BYTES: u64 = 1024 * 1024;

/// The byte range partitions may use on a disk of `disk_size` bytes, MiB-aligned.
pub(crate) fn usable_disk_range(disk_size: u64) -> (u64, u64) {
    let end = disk_size.saturating_sub(PARTITION_ALIGN_BYTES) / PARTITION_ALIGN_BYTES
        * PARTITION_ALIGN_BYTES;
    (PARTITION_ALIGN_BYTES, end.max(PARTITION_ALIGN_BYTES))
}

pub(crate) fn bytes_to_parted_unit(bytes_str: &str) -> String {
    let bytes_str = bytes_str.trim();
    if bytes_str.contains("MiB")
        || bytes_str.contains("GiB")
        || bytes_str.contains("KiB")
        || bytes_str.contains("MB")
        || bytes_str.contains("GB")
        || bytes_str.contains("KB")
        || bytes_str == "100%"
    {
        return bytes_str.to_string();
    }

    if let Ok(bytes) = bytes_str.parse::<u64>() {
        let mib = bytes / (1024 * 1024);
        if mib == 0 {
            "1MiB".to_string()
        } else {
            format!("{mib}MiB")
        }
    } else {
        bytes_str.to_string()
    }
}

/// `parted mkpart` uses start and end positions. When `size` is a byte length, end is
/// `start + size` in byte space; otherwise `size` is an end specifier (`100%`, `NMiB`, …).
pub(crate) fn manual_disk_spec_end_for_parted(start: &str, size: &str) -> Result<String, String> {
    let start = start.trim();
    let size = size.trim();
    if spec_size_is_byte_length(size) {
        let start_b: u64 = start.parse().map_err(|_| {
            "start must be a decimal byte offset when size is a plain byte length".to_string()
        })?;
        let size_b: u64 = size
            .parse()
            .map_err(|_| "invalid partition size bytes".to_string())?;
        let end_b = start_b.saturating_add(size_b);
        Ok(bytes_to_parted_unit(&end_b.to_string()))
    } else {
        Ok(bytes_to_parted_unit(size))
    }
}

/// Byte position of a parted-style location: plain bytes, `<n>KiB|MiB|GiB|TiB` (binary),
/// `<n>KB|MB|GB|TB` (decimal) or `<n>%` of `disk_size`; `<n>` may be fractional. `None` for anything else.
fn parted_position_bytes(s: &str, disk_size: u64) -> Option<u64> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        let pct = p.trim();
        if let Ok(pct) = pct.parse::<u64>() {
            return (pct <= 100).then(|| (u128::from(disk_size) * u128::from(pct) / 100) as u64);
        }
        let pct: f64 = pct.parse().ok().filter(|v: &f64| v.is_finite())?;
        return (0.0..=100.0)
            .contains(&pct)
            .then(|| (disk_size as f64 * pct / 100.0) as u64);
    }
    const UNITS: [(&str, u64); 8] = [
        ("KiB", 1 << 10),
        ("MiB", 1 << 20),
        ("GiB", 1 << 30),
        ("TiB", 1 << 40),
        ("KB", 1_000),
        ("MB", 1_000_000),
        ("GB", 1_000_000_000),
        ("TB", 1_000_000_000_000),
    ];
    for (suffix, mult) in UNITS {
        if let Some(n) = s.strip_suffix(suffix) {
            return scaled_position(n.trim(), mult);
        }
    }
    s.parse::<u64>().ok()
}

/// `n * mult` in bytes. Integers stay exact; fractions (`5.5GiB`) are accepted because the
/// planner passes them to `parted` unchanged. `None` for negative, non-finite or overflowing input.
fn scaled_position(n: &str, mult: u64) -> Option<u64> {
    if let Ok(v) = n.parse::<u64>() {
        return v.checked_mul(mult);
    }
    let bytes = n.parse::<f64>().ok()? * mult as f64;
    (bytes.is_finite() && bytes >= 0.0 && bytes < u64::MAX as f64).then_some(bytes as u64)
}

/// Byte range `[start, end)` that a manual partition spec occupies on a disk of
/// `disk_size` bytes, using the planner's semantics: a plain-digit `size` is a length added
/// to `start`; anything else (`100%`, `<n>MiB`, …) is the absolute end position passed to
/// `parted`. `None` when the spec cannot be resolved or is empty.
pub(crate) fn manual_spec_byte_range(
    start: &str,
    size: &str,
    disk_size: u64,
) -> Option<(u64, u64)> {
    let start_b = parted_position_bytes(start, disk_size)?;
    let end_b = if spec_size_is_byte_length(size) {
        start_b.checked_add(size.trim().parse::<u64>().ok()?)?
    } else {
        parted_position_bytes(size, disk_size)?
    };
    let end_b = if disk_size > 0 {
        end_b.min(disk_size)
    } else {
        end_b
    };
    (end_b > start_b).then_some((start_b, end_b))
}

fn parse_parted_to_mib(s: &str) -> Result<f64, ()> {
    let s = s.trim();
    if let Some(v) = s.strip_suffix("MiB") {
        v.trim().parse::<f64>().map_err(|_| ())
    } else if let Some(v) = s.strip_suffix("GiB") {
        v.trim().parse::<f64>().map(|n| n * 1024.0).map_err(|_| ())
    } else if s == "100%" {
        Ok(f64::MAX)
    } else {
        s.parse::<f64>().map_err(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::{PlannedMount, StorageMode, StoragePlan};

    fn mount(source: &str, target: &str, fstype: &str) -> PlannedMount {
        PlannedMount {
            source: source.into(),
            target: target.into(),
            fstype: fstype.into(),
            options: Vec::new(),
            is_swap: false,
            subvolume: None,
        }
    }

    #[test]
    fn early_mountpoints_and_everything_below_them_refuse_their_own_luks_volume() {
        for mp in [
            "/boot",
            "/boot/grub",
            "/efi",
            "/efi/EFI",
            "/usr",
            "/usr/lib",
            "/usr/",
            "/etc",
            "/etc/ssl",
        ] {
            assert!(super::mountpoint_refuses_own_luks(mp), "{mp}");
        }
        for mp in [
            "/",
            "/home",
            "/bootstrap",
            "/usrdata",
            "/etcetera",
            "/efivars",
            "/srv/boot",
            "/var/usr",
        ] {
            assert!(!super::mountpoint_refuses_own_luks(mp), "{mp}");
        }
    }

    fn plan(mounts: Vec<PlannedMount>) -> StoragePlan {
        StoragePlan {
            devices: Vec::new(),
            mounts,
            mode: StorageMode::PreMounted,
            existing_luks: Vec::new(),
            stacks: Vec::new(),
        }
    }

    #[test]
    fn only_a_fat_filesystem_at_efi_is_the_esp() {
        let data_at_efi = plan(vec![
            mount("/dev/vda2", "/mnt", "ext4"),
            mount("/dev/vda1", "/mnt/boot", "vfat"),
            mount("/dev/vda3", "/mnt/efi", "ext4"),
        ]);
        assert_eq!(data_at_efi.esp_chroot_mountpoint(), "/boot");
        assert_eq!(data_at_efi.esp_device_path(), Some("/dev/vda1".into()));

        let esp_at_efi = plan(vec![
            mount("/dev/vda2", "/mnt", "ext4"),
            mount("/dev/vda3", "/mnt/boot", "ext4"),
            mount("/dev/vda1", "/mnt/efi", "vfat"),
        ]);
        assert_eq!(esp_at_efi.esp_chroot_mountpoint(), "/efi");
        assert_eq!(esp_at_efi.esp_device_path(), Some("/dev/vda1".into()));
    }
}
