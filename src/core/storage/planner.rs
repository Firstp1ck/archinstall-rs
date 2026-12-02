use crate::core::state::AppState;
use crate::core::storage::*;

pub struct StoragePlanner;

impl StoragePlanner {
    pub fn compile(state: &AppState) -> Result<StoragePlan, Vec<ValidationError>> {
        let (plan, mut errors) = Self::compile_storage(state);
        if let Some(e) = plan.as_ref().and_then(|p| boot_layout_error(state, p)) {
            errors.push(e);
        }
        match plan {
            Some(plan) if errors.is_empty() => Ok(plan),
            _ => Err(errors),
        }
    }

    /// The storage plan as the Disks screen judges it, with the boot-layout problem split off.
    ///
    /// The Bootloader and UKI screens come after Disks, so a layout that only conflicts with
    /// the current (often still default) bootloader selection is returned as a notice, not an
    /// error. `compile` keeps it an error, so Install still refuses the combination.
    pub fn compile_with_boot_notice(
        state: &AppState,
    ) -> Result<(StoragePlan, Option<ValidationError>), Vec<ValidationError>> {
        Self::with_boot_notice(state, Self::compile_storage(state))
    }

    /// [`Self::compile_with_boot_notice`] without the passphrase check, for the Disks screen
    /// in manual mode: the passphrase for partitions marked for encryption is entered on the
    /// Disk Encryption screen, which comes after Disks. `compile` and the install gate still
    /// require it.
    pub fn compile_layout_with_boot_notice(
        state: &AppState,
    ) -> Result<(StoragePlan, Option<ValidationError>), Vec<ValidationError>> {
        Self::with_boot_notice(state, Self::compile_layout(state))
    }

    fn with_boot_notice(
        state: &AppState,
        compiled: (Option<StoragePlan>, Vec<ValidationError>),
    ) -> Result<(StoragePlan, Option<ValidationError>), Vec<ValidationError>> {
        match compiled {
            (Some(plan), errors) if errors.is_empty() => {
                let notice = boot_layout_error(state, &plan);
                Ok((plan, notice))
            }
            (_, errors) => Err(errors),
        }
    }

    fn compile_storage(state: &AppState) -> (Option<StoragePlan>, Vec<ValidationError>) {
        // Checked up front but reported together with layout errors, so a missing
        // passphrase does not hide other problems on screens that show this result.
        let credentials_error = luks_credentials_error(state);
        let (plan, mut errors) = Self::compile_layout(state);
        if let Some(e) = credentials_error {
            errors.insert(0, e);
        }
        (plan, errors)
    }

    fn compile_layout(state: &AppState) -> (Option<StoragePlan>, Vec<ValidationError>) {
        let compiled = match state.disks_mode_index {
            0 => Self::compile_automatic(state),
            1 => Self::compile_manual(state),
            _ => Self::compile_pre_mounted(state),
        };
        match compiled {
            Ok(plan) => {
                let mut errors = plan.validate();
                if state.disks_mode_index == 1 {
                    errors.extend(firmware_layout_errors(state, &plan));
                }
                (Some(plan), errors)
            }
            Err(errors) => (None, errors),
        }
    }

    fn compile_automatic(state: &AppState) -> Result<StoragePlan, Vec<ValidationError>> {
        let device_path = match &state.disks_selected_device {
            Some(p) => p.clone(),
            None => {
                return Err(vec![ValidationError {
                    message: "No target disk selected".into(),
                }]);
            }
        };

        let label = match state.disks_label.as_deref().unwrap_or("gpt") {
            "msdos" => DiskLabel::Msdos,
            _ => DiskLabel::Gpt,
        };
        let align = state.disks_align.clone().unwrap_or_else(|| "1MiB".into());
        let is_uefi = state.is_uefi();
        // Limine reads its stage 3, limine.conf and the kernels only from FAT, so on BIOS it
        // gets a FAT /boot partition. On GPT that follows a BIOS boot partition, which `limine
        // bios-install` needs for its stage 2 just as GRUB does for its core image; on msdos
        // both use the gap after the MBR, and msdos has no BIOS boot partition type.
        let limine_bios = !is_uefi && state.bootloader_index == 3;
        let bios_boot = !is_uefi && label == DiskLabel::Gpt;
        let luks = state.disk_encryption_type_index == 1;

        let mut partitions = Vec::new();
        let mut mounts = Vec::new();
        let mut part_num: u32 = 1;

        let fat_boot_partition = |number: u32, start: String, end: &str| PlannedPartition {
            number,
            role: PartitionRole::Esp,
            start,
            end: end.into(),
            filesystem: FilesystemSpec {
                fstype: "fat32".into(),
                mkfs_options: vec![],
            },
            flags: if is_uefi {
                vec![PartitionFlag::Esp]
            } else {
                vec![]
            },
            encryption: None,
            subvolumes: vec![],
        };
        let fat_boot_mount = |number: u32| PlannedMount {
            source: StoragePlan::partition_path(&device_path, number),
            target: "/mnt/boot".into(),
            fstype: "vfat".into(),
            options: vec![],
            is_swap: false,
            subvolume: None,
        };

        // The MiB where the partitions after the boot partitions start.
        let mut next_mib: u64 = 1;
        if bios_boot {
            partitions.push(PlannedPartition {
                number: part_num,
                role: PartitionRole::BiosBoot,
                start: align.clone(),
                end: "2MiB".into(),
                filesystem: FilesystemSpec {
                    fstype: "biosboot".into(),
                    mkfs_options: vec![],
                },
                flags: vec![PartitionFlag::BiosGrub],
                encryption: None,
                subvolumes: vec![],
            });
            part_num += 1;
            next_mib = 2;
        }
        if is_uefi || limine_bios {
            let start = if next_mib == 1 {
                align.clone()
            } else {
                format!("{next_mib}MiB")
            };
            next_mib += 1024;
            partitions.push(fat_boot_partition(
                part_num,
                start,
                &format!("{next_mib}MiB"),
            ));
            mounts.push(fat_boot_mount(part_num));
            part_num += 1;
        }

        let swap_start_mib = next_mib;
        let swap_end_mib = swap_start_mib + state.swap_size_mib;
        // The first partition honours the alignment setting, as the boot partitions do.
        let mib_or_align = |mib: u64| {
            if mib == 1 {
                align.clone()
            } else {
                format!("{mib}MiB")
            }
        };

        if state.swap_enabled {
            partitions.push(PlannedPartition {
                number: part_num,
                role: PartitionRole::Swap,
                start: mib_or_align(swap_start_mib),
                end: format!("{swap_end_mib}MiB"),
                filesystem: FilesystemSpec {
                    fstype: "linux-swap".into(),
                    mkfs_options: vec![],
                },
                flags: vec![],
                encryption: None,
                subvolumes: vec![],
            });
            let swap_path = StoragePlan::partition_path(&device_path, part_num);
            mounts.push(PlannedMount {
                source: swap_path,
                target: String::new(),
                fstype: "swap".into(),
                options: vec![],
                is_swap: true,
                subvolume: None,
            });
            part_num += 1;
        }

        let root_start = if state.swap_enabled {
            format!("{swap_end_mib}MiB")
        } else {
            mib_or_align(swap_start_mib)
        };

        let encryption = if luks {
            Some(EncryptionSpec {
                method: EncryptionMethod::Luks2,
                mapper_name: "cryptroot".into(),
                passphrase: state.disk_encryption_password.clone(),
            })
        } else {
            None
        };

        let root_fs = state.auto_root_filesystem;
        // The preset is kept in the state (and the config) when another filesystem is chosen,
        // so switching back to btrfs restores it; it only applies to a btrfs root.
        let subvolumes = if root_fs == AutoRootFilesystem::Btrfs {
            match state.btrfs_subvolume_preset {
                1 => BtrfsSubvolumePreset::Standard,
                2 => BtrfsSubvolumePreset::Extended,
                _ => BtrfsSubvolumePreset::Flat,
            }
            .subvolumes()
        } else {
            Vec::new()
        };

        partitions.push(PlannedPartition {
            number: part_num,
            role: PartitionRole::Root,
            start: root_start,
            end: "100%".into(),
            filesystem: FilesystemSpec {
                fstype: root_fs.name().into(),
                mkfs_options: vec![],
            },
            flags: vec![],
            encryption: encryption.clone(),
            subvolumes: subvolumes.clone(),
        });

        let root_source = if luks {
            "/dev/mapper/cryptroot".into()
        } else {
            StoragePlan::partition_path(&device_path, part_num)
        };

        if subvolumes.is_empty() {
            // A non-btrfs root or the flat preset: single root mount, no subvolumes
            mounts.insert(
                0,
                PlannedMount {
                    source: root_source,
                    target: "/mnt".into(),
                    fstype: root_fs.name().into(),
                    options: vec![],
                    is_swap: false,
                    subvolume: None,
                },
            );
        } else {
            // Subvolume mounts — root (@) first, then others sorted by mountpoint depth
            let mut subvol_mounts: Vec<PlannedMount> = subvolumes
                .iter()
                .map(|sv| {
                    let target = if sv.mountpoint == "/" {
                        "/mnt".into()
                    } else {
                        format!("/mnt{}", sv.mountpoint)
                    };
                    PlannedMount {
                        source: root_source.clone(),
                        target,
                        fstype: "btrfs".into(),
                        options: sv.mount_options.clone(),
                        is_swap: false,
                        subvolume: Some(sv.name.clone()),
                    }
                })
                .collect();
            subvol_mounts.sort_by(|a, b| {
                if a.target == "/mnt" {
                    return std::cmp::Ordering::Less;
                }
                if b.target == "/mnt" {
                    return std::cmp::Ordering::Greater;
                }
                a.target.cmp(&b.target)
            });
            // Insert subvolume mounts at the beginning (before ESP/swap mounts)
            for (i, m) in subvol_mounts.into_iter().enumerate() {
                mounts.insert(i, m);
            }
        }

        let device = PlannedDevice {
            path: device_path,
            label,
            // partition_commands always recreates the label, so existing partitions are
            // destroyed either way; the plan must not claim otherwise.
            wipe: true,
            partitions,
        };

        Ok(StoragePlan {
            devices: vec![device],
            mounts,
            mode: StorageMode::Automatic,
            existing_luks: Vec::new(),
            stacks: vec![],
        })
    }

    fn compile_manual(state: &AppState) -> Result<StoragePlan, Vec<ValidationError>> {
        let device_path = match &state.disks_selected_device {
            Some(p) => p.clone(),
            None => {
                return Err(vec![ValidationError {
                    message: "No target disk selected".into(),
                }]);
            }
        };

        if state.disks_partitions.is_empty() {
            return Err(vec![ValidationError {
                message: "No partitions defined for manual mode".into(),
            }]);
        }

        // Pre-validate each spec before conversion
        let mut pre_errors = Vec::new();
        let mut mappers: Vec<(String, String)> = Vec::new();
        for (i, spec) in state.disks_partitions.iter().enumerate() {
            if let Some(spec_device) = &spec.name
                && spec_device != &device_path
            {
                continue;
            }

            let label = format!("Partition {}", i + 1);

            if spec.role.is_none() || spec.role.as_deref() == Some("") {
                pre_errors.push(ValidationError {
                    message: format!("{label}: missing role (BOOT/SWAP/ROOT/OTHER)"),
                });
            }

            let role_str = spec.role.as_deref().unwrap_or("");
            let role = PartitionRole::from_str_role(role_str);

            if (spec.fs.is_none() || spec.fs.as_deref() == Some(""))
                && role != PartitionRole::BiosBoot
            {
                pre_errors.push(ValidationError {
                    message: format!("{label}: missing filesystem type"),
                });
            }

            if spec.start.is_none() || spec.start.as_deref() == Some("") {
                pre_errors.push(ValidationError {
                    message: format!("{label}: missing start position"),
                });
            }

            if spec.size.is_none() || spec.size.as_deref() == Some("") {
                pre_errors.push(ValidationError {
                    message: format!("{label}: missing size"),
                });
            }

            if let Some(start) = spec.start.as_deref()
                && let Ok(start) = start.trim().parse::<u64>()
                && start < super::PARTITION_ALIGN_BYTES
            {
                pre_errors.push(ValidationError {
                    message: format!(
                        "{label}: starts at byte {start}, inside the first MiB that holds the \
                         partition table; start it at 1 MiB (1048576) or later"
                    ),
                });
            }

            if let Some(sz) = spec.size.as_deref()
                && super::spec_size_is_byte_length(sz)
                && sz.trim().parse::<u64>() == Ok(0)
            {
                pre_errors.push(ValidationError {
                    message: format!("{label}: size must be greater than zero"),
                });
            }

            if let Some(sz) = spec.size.as_deref()
                && super::spec_size_is_byte_length(sz)
                && spec
                    .start
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .parse::<u64>()
                    .is_err()
            {
                pre_errors.push(ValidationError {
                    message: format!(
                        "{label}: start must be a decimal byte offset when size is a byte length"
                    ),
                });
            }

            if role != PartitionRole::Swap && role != PartitionRole::BiosBoot {
                let mp = spec.mountpoint.as_deref().unwrap_or("");
                if mp.is_empty() {
                    pre_errors.push(ValidationError {
                        message: format!("{label} ({role_str}): missing mountpoint"),
                    });
                } else if let Err(e) = super::validate_mountpoint(mp) {
                    pre_errors.push(ValidationError {
                        message: format!("{label} ({role_str}): {e}"),
                    });
                    // The mapper name derives from the mountpoint; one error is enough.
                    continue;
                }
            }

            if spec.encrypt.unwrap_or(false) {
                match manual_luks_mapper(spec, &role) {
                    Err(message) => pre_errors.push(ValidationError {
                        message: format!("{label} ({role_str}): {message}"),
                    }),
                    Ok(Some(mapper)) => {
                        if let Some((other, _)) = mappers.iter().find(|(_, m)| *m == mapper) {
                            pre_errors.push(ValidationError {
                                message: format!(
                                    "{other} and {label} would both use the LUKS mapper name \
                                     {mapper}; give one of them a different mountpoint"
                                ),
                            });
                        }
                        mappers.push((label.clone(), mapper));
                    }
                    Ok(None) => {}
                }
            }
        }

        if !pre_errors.is_empty() {
            return Err(pre_errors);
        }

        let label = match state.disks_label.as_deref().unwrap_or("gpt") {
            "msdos" => DiskLabel::Msdos,
            _ => DiskLabel::Gpt,
        };

        let mut sorted_specs = state.disks_partitions.clone();
        sorted_specs.sort_by_key(spec_start_sort_key);

        #[derive(Clone, Copy)]
        enum PrevRegion {
            None,
            EndsAtByte(u64),
            ExtendsToDiskEnd,
        }

        let mut overlap_errors: Vec<ValidationError> = Vec::new();
        let mut prev = PrevRegion::None;
        for spec in &sorted_specs {
            if let Some(spec_device) = &spec.name
                && spec_device != &device_path
            {
                continue;
            }

            let start_s = spec.start.as_deref().unwrap_or("").trim();
            let size_s = spec.size.as_deref().unwrap_or("").trim();
            let Ok(start_b) = start_s.parse::<u64>() else {
                prev = PrevRegion::None;
                continue;
            };

            match prev {
                PrevRegion::ExtendsToDiskEnd => {
                    overlap_errors.push(ValidationError {
                        message: "A partition is defined after one that already extends to the end of the disk (size 100%)".into(),
                    });
                    break;
                }
                PrevRegion::EndsAtByte(end_prev) if start_b < end_prev => {
                    overlap_errors.push(ValidationError {
                        message: format!(
                            "Partition specs overlap on the target disk (byte {start_b} starts before byte {end_prev})"
                        ),
                    });
                    break;
                }
                _ => {}
            }

            if super::spec_size_is_byte_length(size_s) {
                if let Ok(len) = size_s.parse::<u64>() {
                    let end_b = start_b.saturating_add(len);
                    prev = PrevRegion::EndsAtByte(end_b);
                } else {
                    prev = PrevRegion::None;
                }
            } else if size_s == "100%" {
                prev = PrevRegion::ExtendsToDiskEnd;
            } else {
                prev = PrevRegion::None;
            }
        }

        if !overlap_errors.is_empty() {
            return Err(overlap_errors);
        }

        let mut partitions = Vec::new();
        let mut mounts = Vec::new();
        let mut part_num: u32 = 1;

        for spec in &sorted_specs {
            if let Some(spec_device) = &spec.name
                && spec_device != &device_path
            {
                continue;
            }

            let role_str = spec.role.as_deref().unwrap_or("OTHER");
            let role = PartitionRole::from_str_role(role_str);
            let fs = spec.fs.as_deref().unwrap_or("ext4");
            let start = spec.start.as_deref().unwrap_or("0");
            let size = spec.size.as_deref().unwrap_or("100%");

            let start_str = super::bytes_to_parted_unit(start);
            let end_str = super::manual_disk_spec_end_for_parted(start, size).map_err(|msg| {
                vec![ValidationError {
                    message: format!("Partition {}: {msg}", part_num),
                }]
            })?;

            let mut flags = Vec::new();
            match role {
                PartitionRole::Esp => flags.push(PartitionFlag::Esp),
                PartitionRole::BiosBoot => flags.push(PartitionFlag::BiosGrub),
                _ => {}
            }

            // Pre-validation rejected every encrypted spec without a usable mapper name.
            let encryption = match manual_luks_mapper(spec, &role) {
                Ok(Some(mapper_name)) if spec.encrypt.unwrap_or(false) => Some(EncryptionSpec {
                    method: EncryptionMethod::Luks2,
                    mapper_name,
                    passphrase: state.disk_encryption_password.clone(),
                }),
                _ => None,
            };

            let is_btrfs_root = role == PartitionRole::Root && fs == "btrfs";
            let subvolumes = if is_btrfs_root {
                let preset = match state.btrfs_subvolume_preset {
                    1 => BtrfsSubvolumePreset::Standard,
                    2 => BtrfsSubvolumePreset::Extended,
                    _ => BtrfsSubvolumePreset::Flat,
                };
                preset.subvolumes()
            } else {
                vec![]
            };

            partitions.push(PlannedPartition {
                number: part_num,
                role: role.clone(),
                start: start_str,
                end: end_str,
                filesystem: FilesystemSpec {
                    fstype: fs.into(),
                    mkfs_options: vec![],
                },
                flags,
                encryption: encryption.clone(),
                subvolumes: subvolumes.clone(),
            });

            let part_path = StoragePlan::partition_path(&device_path, part_num);
            let source = if let Some(ref enc) = encryption {
                format!("/dev/mapper/{}", enc.mapper_name)
            } else {
                part_path
            };

            match role {
                PartitionRole::Swap => {
                    mounts.push(PlannedMount {
                        source,
                        target: String::new(),
                        fstype: "swap".into(),
                        options: vec![],
                        is_swap: true,
                        subvolume: None,
                    });
                }
                PartitionRole::BiosBoot => {}
                _ if !subvolumes.is_empty() => {
                    let mut subvol_mounts: Vec<PlannedMount> = subvolumes
                        .iter()
                        .map(|sv| {
                            let target = if sv.mountpoint == "/" {
                                "/mnt".into()
                            } else {
                                format!("/mnt{}", sv.mountpoint)
                            };
                            PlannedMount {
                                source: source.clone(),
                                target,
                                fstype: "btrfs".into(),
                                options: sv.mount_options.clone(),
                                is_swap: false,
                                subvolume: Some(sv.name.clone()),
                            }
                        })
                        .collect();
                    subvol_mounts.sort_by(|a, b| {
                        if a.target == "/mnt" {
                            return std::cmp::Ordering::Less;
                        }
                        if b.target == "/mnt" {
                            return std::cmp::Ordering::Greater;
                        }
                        a.target.cmp(&b.target)
                    });
                    mounts.extend(subvol_mounts);
                }
                _ => {
                    let mountpoint = manual_spec_mountpoint(spec, &role);
                    let target = if mountpoint == "/" {
                        "/mnt".into()
                    } else {
                        format!("/mnt{mountpoint}")
                    };

                    let mount_fstype = if fs == "fat32" || fs == "fat16" || fs == "fat12" {
                        "vfat".into()
                    } else {
                        fs.to_string()
                    };

                    let options: Vec<String> = spec
                        .mount_options
                        .as_ref()
                        .map(|o| o.split(',').map(|s| s.trim().to_string()).collect())
                        .unwrap_or_default();

                    mounts.push(PlannedMount {
                        source,
                        target,
                        fstype: mount_fstype,
                        options,
                        is_swap: false,
                        subvolume: None,
                    });
                }
            }

            part_num += 1;
        }

        // Sort mounts: root first, then by path depth
        mounts.sort_by(|a, b| {
            if a.is_swap != b.is_swap {
                return a.is_swap.cmp(&b.is_swap);
            }
            if a.target == "/mnt" {
                return std::cmp::Ordering::Less;
            }
            if b.target == "/mnt" {
                return std::cmp::Ordering::Greater;
            }
            a.target.cmp(&b.target)
        });

        let device = PlannedDevice {
            path: device_path,
            label,
            // partition_commands always recreates the label, so existing partitions are
            // destroyed either way; the plan must not claim otherwise.
            wipe: true,
            partitions,
        };

        Ok(StoragePlan {
            devices: vec![device],
            mounts,
            mode: StorageMode::Manual,
            existing_luks: Vec::new(),
            stacks: vec![],
        })
    }

    fn compile_pre_mounted(state: &AppState) -> Result<StoragePlan, Vec<ValidationError>> {
        let findmnt = std::process::Command::new("findmnt")
            .args(["-J", "-R", "--target", "/mnt"])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| out.stdout);
        let swapon = std::process::Command::new("swapon")
            .args(["--raw", "--noheadings"])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default();
        Self::pre_mounted_plan_from(state, findmnt.as_deref(), &swapon, &HostBlockProbe)
    }

    /// The pre-mounted plan from `findmnt -J -R --target /mnt` output (`None` when findmnt
    /// failed), `swapon --raw --noheadings` output and the block-device probes in `probe`;
    /// separate from the probes so tests can feed real tool output.
    pub(crate) fn pre_mounted_plan_from(
        state: &AppState,
        findmnt_json: Option<&[u8]>,
        swapon: &str,
        probe: &dyn BlockProbe,
    ) -> Result<StoragePlan, Vec<ValidationError>> {
        let mut mounts = Vec::new();
        let Some(findmnt_json) = findmnt_json else {
            return Err(vec![ValidationError {
                message: "Failed to detect mounts under /mnt (findmnt failed). \
                          Ensure filesystems are mounted at /mnt before selecting pre-mounted mode."
                    .into(),
            }]);
        };
        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(findmnt_json)
            && let Some(filesystems) = json.get("filesystems").and_then(|v| v.as_array())
        {
            collect_findmnt_mounts(filesystems, &mut mounts);
        }

        let mut swap_files = Vec::new();
        for line in swapon.lines() {
            let mut cols = line.split_whitespace();
            if let Some(device) = cols.next() {
                if cols.next() == Some("file") {
                    swap_files.push(device.to_string());
                }
                mounts.push(PlannedMount {
                    source: device.to_string(),
                    target: String::new(),
                    fstype: "swap".into(),
                    options: vec![],
                    is_swap: true,
                    subvolume: None,
                });
            }
        }

        // Pre-return validation with detailed messages
        let mut errors = Vec::new();

        let has_root = mounts.iter().any(|m| m.target == "/mnt");
        if !has_root {
            errors.push(ValidationError {
                message: "Pre-mounted mode requires a filesystem mounted at /mnt (root)".into(),
            });
        }

        // UEFI firmware reads only FAT, and the bootloader steps take the ESP from the vfat
        // mount (StoragePlan::esp_mount), so another filesystem there is not an ESP.
        let is_uefi = state.is_uefi();
        if is_uefi {
            let has_esp = mounts
                .iter()
                .any(|m| (m.target == "/mnt/boot" || m.target == "/mnt/efi") && m.fstype == "vfat");
            if !has_esp {
                errors.push(ValidationError {
                    message: "UEFI system detected but no FAT (vfat) ESP mounted at /mnt/boot \
                              or /mnt/efi"
                        .into(),
                });
            }
        }

        if state.swap_enabled && !mounts.iter().any(|m| m.is_swap) {
            errors.push(ValidationError {
                message: "Swap is enabled but no active swap device detected".into(),
            });
        }

        let existing_luks = pre_mounted_luks_volumes(&mounts, &swap_files, probe, &mut errors);

        if !errors.is_empty() {
            return Err(errors);
        }

        // Sort: non-swap first with root (/mnt) at top, then by path depth
        mounts.sort_by(|a, b| {
            if a.is_swap != b.is_swap {
                return a.is_swap.cmp(&b.is_swap);
            }
            if a.target == "/mnt" {
                return std::cmp::Ordering::Less;
            }
            if b.target == "/mnt" {
                return std::cmp::Ordering::Greater;
            }
            a.target.cmp(&b.target)
        });

        Ok(StoragePlan {
            devices: vec![],
            mounts,
            mode: StorageMode::PreMounted,
            existing_luks,
            stacks: vec![],
        })
    }
}

/// Block-device probes the pre-mounted planner needs; tests feed recorded tool output.
pub(crate) trait BlockProbe {
    /// `lsblk -J -s -o NAME,PATH,TYPE -- <device>`: the device and, as its
    /// `children`, the devices it is built on.
    fn ancestry(&self, device: &str) -> Result<Vec<u8>, String>;
    /// `cryptsetup status <mapper>` output.
    fn crypt_status(&self, mapper: &str) -> Result<String, String>;
    /// The device-mapper UUID of the open mapping `mapper` (`/sys/block/dm-N/dm/uuid`),
    /// `CRYPT-LUKS<n>-<uuid without dashes>-<mapper>` for a LUKS volume.
    fn dm_uuid(&self, mapper: &str) -> Result<String, String>;
    /// `cryptsetup luksUUID <device>`: the UUID of the LUKS header on `device`; fails when
    /// the device carries none.
    fn luks_uuid(&self, device: &str) -> Result<String, String>;
}

/// The live system's `lsblk`, `cryptsetup` and sysfs; read-only queries.
pub(crate) struct HostBlockProbe;

impl BlockProbe for HostBlockProbe {
    fn ancestry(&self, device: &str) -> Result<Vec<u8>, String> {
        run_probe("lsblk", &["-J", "-s", "-o", "NAME,PATH,TYPE", "--", device])
    }

    fn crypt_status(&self, mapper: &str) -> Result<String, String> {
        run_probe("cryptsetup", &["status", "--", mapper])
            .map(|out| String::from_utf8_lossy(&out).into_owned())
    }

    fn dm_uuid(&self, mapper: &str) -> Result<String, String> {
        let node = std::fs::canonicalize(format!("/dev/mapper/{mapper}"))
            .map_err(|e| format!("/dev/mapper/{mapper}: {e}"))?;
        let name = node
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("/dev/mapper/{mapper} resolves to {}", node.display()))?;
        let path = format!("/sys/block/{name}/dm/uuid");
        std::fs::read_to_string(&path)
            .map(|s| s.trim().to_string())
            .map_err(|e| format!("{path}: {e}"))
    }

    fn luks_uuid(&self, device: &str) -> Result<String, String> {
        run_probe("cryptsetup", &["luksUUID", "--", device])
            .map(|out| String::from_utf8_lossy(&out).trim().to_string())
    }
}

/// The probe command; `LC_ALL=C` because the output (`cryptsetup status` field names, lsblk
/// errors in refusal messages) is parsed or shown as the C locale prints it.
fn probe_command(program: &str, args: &[&str]) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).env("LC_ALL", "C");
    cmd
}

fn run_probe(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = probe_command(program, args)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(format!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// One node of `lsblk -J -s` output.
struct AncestryNode {
    name: String,
    path: String,
    kind: String,
    parents: Vec<AncestryNode>,
}

impl AncestryNode {
    fn from_json(v: &serde_json::Value) -> Self {
        let text = |key: &str| {
            v.get(key)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string()
        };
        AncestryNode {
            name: text("name"),
            path: text("path"),
            kind: text("type"),
            parents: v
                .get("children")
                .and_then(|c| c.as_array())
                .map(|c| c.iter().map(Self::from_json).collect())
                .unwrap_or_default(),
        }
    }

    /// A plain disk, or a partition directly on a disk.
    fn is_plain(&self) -> bool {
        match self.kind.as_str() {
            "disk" => self.parents.is_empty(),
            "part" => {
                self.parents.len() == 1
                    && self.parents[0].kind == "disk"
                    && self.parents[0].parents.is_empty()
            }
            _ => false,
        }
    }

    /// What makes this tree unsupported, for the refusal message.
    fn unsupported_layer(&self) -> String {
        let mut kinds = Vec::new();
        fn walk(node: &AncestryNode, kinds: &mut Vec<String>) {
            kinds.push(node.kind.clone());
            for p in &node.parents {
                walk(p, kinds);
            }
        }
        walk(self, &mut kinds);
        let crypts = kinds.iter().filter(|k| *k == "crypt").count();
        if kinds.iter().any(|k| k == "lvm") {
            "LVM".into()
        } else if kinds.iter().any(|k| k.starts_with("raid") || k == "linear") {
            "software RAID".into()
        } else if kinds.iter().any(|k| k == "mpath") {
            "multipath".into()
        } else if crypts > 1 {
            "nested encryption".into()
        } else if self.parents.len() > 1 || self.parents.iter().any(|p| p.parents.len() > 1) {
            "a device built on several devices".into()
        } else {
            let other = kinds
                .iter()
                .find(|k| !matches!(k.as_str(), "disk" | "part" | "crypt"))
                .cloned()
                .unwrap_or_else(|| self.kind.clone());
            format!("a {other:?} device")
        }
    }
}

/// The one partitioned whole disk under `device` (a partition, a LUKS volume or an LVM
/// volume on a partition, ...), or `None` when the probe fails, the device spans several
/// disks, or no partition lies between it and the disk. A BIOS boot loader is written to the
/// start of that disk, so a disk used whole (a LUKS header or a filesystem at sector 0, no
/// partition table) is never returned. Reads the inverse tree because `lsblk -d` leaves
/// PKNAME empty for device-mapper nodes.
pub(crate) fn whole_disk_behind(device: &str, probe: &dyn BlockProbe) -> Option<String> {
    let json = probe.ancestry(device).ok()?;
    let parsed: serde_json::Value = serde_json::from_slice(&json).ok()?;
    let nodes = parsed.get("blockdevices")?.as_array()?;
    let mut disks = Vec::new();
    // Each disk with whether it was reached through a partition.
    fn walk(node: &AncestryNode, via_part: bool, disks: &mut Vec<(String, bool)>) {
        if node.kind == "disk" && !node.path.is_empty() {
            match disks.iter_mut().find(|(p, _)| *p == node.path) {
                Some(entry) => entry.1 &= via_part,
                None => disks.push((node.path.clone(), via_part)),
            }
        }
        for p in &node.parents {
            walk(p, node.kind == "part", disks);
        }
    }
    for n in nodes {
        walk(&AncestryNode::from_json(n), false, &mut disks);
    }
    match disks.as_slice() {
        [(one, true)] => Some(one.clone()),
        _ => None,
    }
}

/// How the device under a pre-mounted filesystem is built: `Ok(None)` for a plain partition
/// or disk, `Ok(Some(volume))` for one LUKS volume directly on one, and `Err` for anything the
/// installer cannot set up to boot (LVM, RAID, other device-mapper targets, nested or detached
/// header encryption) or could not inspect. Every probe failure refuses: an unknown stack
/// installed as if it were plain would leave a system that cannot mount its root.
fn classify_pre_mounted_device(
    device: &str,
    probe: &dyn BlockProbe,
) -> Result<Option<ExistingLuksVolume>, String> {
    let json = probe
        .ancestry(device)
        .map_err(|e| format!("could not read how {device} is built ({e})"))?;
    let parsed: serde_json::Value = serde_json::from_slice(&json)
        .map_err(|e| format!("could not read how {device} is built (lsblk output: {e})"))?;
    let nodes = parsed
        .get("blockdevices")
        .and_then(|v| v.as_array())
        .ok_or_else(|| format!("could not read how {device} is built (lsblk listed no device)"))?;
    let top = match nodes.as_slice() {
        [one] => AncestryNode::from_json(one),
        [] => {
            return Err(format!(
                "could not read how {device} is built (lsblk listed no device)"
            ));
        }
        several => {
            return Err(format!(
                "could not read how {device} is built (lsblk listed {} devices for it)",
                several.len()
            ));
        }
    };
    if top.is_plain() {
        return Ok(None);
    }
    if top.kind == "crypt" && top.parents.is_empty() {
        return Err(format!(
            "{device} is the encrypted volume {}, but the device it was opened from is \
             missing (unplugged or removed?); reconnect it or close the volume",
            top.name
        ));
    }
    let unsupported = || {
        format!(
            "{device} is on {}, which pre-mounted installs do not support (only a plain \
             partition or disk, or one LUKS volume directly on one)",
            top.unsupported_layer()
        )
    };
    if top.kind != "crypt" || top.parents.len() != 1 || !top.parents[0].is_plain() {
        return Err(unsupported());
    }
    let backing = &top.parents[0];
    let mapper = top.name.clone();
    if !is_safe_existing_mapper_name(&mapper) {
        return Err(format!(
            "{device} is the LUKS volume {mapper:?}, whose name is not usable in kernel options \
             and /etc/crypttab; reopen it under a name of letters, digits, '_', '.' and '-' \
             that does not start with '-' or '.'"
        ));
    }
    let status = probe
        .crypt_status(&mapper)
        .map_err(|e| format!("could not inspect the encrypted volume {mapper} ({e})"))?;
    let field = |key: &str| {
        status.lines().find_map(|l| {
            let (k, v) = l.trim().split_once(':')?;
            (k.trim() == key).then(|| v.trim().to_string())
        })
    };
    let kind = field("type").unwrap_or_default();
    if kind != "LUKS1" && kind != "LUKS2" {
        return Err(format!(
            "{device} is the encrypted volume {mapper} of type {:?}; only LUKS1 and LUKS2 \
             volumes can be unlocked at boot",
            if kind.is_empty() {
                "unknown"
            } else {
                kind.as_str()
            }
        ));
    }
    if field("device").as_deref() != Some(backing.path.as_str()) {
        return Err(format!(
            "could not confirm the device under the LUKS volume {mapper}: lsblk names {}, \
             cryptsetup names {}",
            backing.path,
            field("device").unwrap_or_else(|| "nothing".into())
        ));
    }
    // The boot-time unlock (kernel options, crypttab) finds the volume by the UUID of the
    // header on the backing device. `cryptsetup status` does not say where the header of an
    // active mapping is, so the mapping's own UUID must match the backing device's header:
    // a detached header leaves none there, or an old one with another UUID.
    let detached = |why: String| {
        format!(
            "the LUKS volume {mapper} under {device} may use a detached header ({why}); the \
             installed system could not unlock it at boot"
        )
    };
    let header_uuid = probe
        .luks_uuid(&backing.path)
        .map_err(|e| detached(format!("{} has no LUKS header: {e}", backing.path)))?;
    let dm_uuid = probe
        .dm_uuid(&mapper)
        .map_err(|e| format!("could not inspect the encrypted volume {mapper} ({e})"))?;
    let active_uuid = luks_uuid_of_dm_uuid(&dm_uuid).ok_or_else(|| {
        format!(
            "could not inspect the encrypted volume {mapper} (device-mapper UUID {dm_uuid:?} \
             is not a LUKS one)"
        )
    })?;
    if !active_uuid.eq_ignore_ascii_case(&header_uuid.replace('-', "")) {
        return Err(detached(format!(
            "it was opened with LUKS UUID {active_uuid}, but the header on {} has UUID \
             {header_uuid}",
            backing.path
        )));
    }
    Ok(Some(ExistingLuksVolume {
        mapper_name: mapper,
        backing_device: backing.path.clone(),
        mount_source: device.to_string(),
    }))
}

/// The LUKS UUID (32 hex digits, no dashes) in a device-mapper UUID
/// `CRYPT-LUKS<n>-<uuid>-<name>`; `None` for any other mapping.
fn luks_uuid_of_dm_uuid(dm_uuid: &str) -> Option<&str> {
    let rest = dm_uuid.strip_prefix("CRYPT-LUKS")?;
    let (version, rest) = rest.split_once('-')?;
    if version.is_empty() || !version.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let uuid = rest.get(..32)?;
    (uuid.chars().all(|c| c.is_ascii_hexdigit()) && rest[32..].starts_with('-')).then_some(uuid)
}

/// The LUKS volumes under the pre-mounted filesystems and swap, adding a refusal to `errors`
/// for every mount the installed system could not unlock or boot from. Swap files and
/// pseudo filesystems (no `/dev/` source) have no block ancestry and are skipped.
fn pre_mounted_luks_volumes(
    mounts: &[PlannedMount],
    swap_files: &[String],
    probe: &dyn BlockProbe,
    errors: &mut Vec<ValidationError>,
) -> Vec<ExistingLuksVolume> {
    let mut error = |message: String| errors.push(ValidationError { message });
    let mut classified: Vec<(&PlannedMount, Option<ExistingLuksVolume>)> = Vec::new();
    for mount in mounts {
        let device = super::source_device(&mount.source);
        if !device.starts_with("/dev/") || swap_files.iter().any(|f| f == device) {
            continue;
        }
        match classify_pre_mounted_device(device, probe) {
            Ok(vol) => classified.push((mount, vol)),
            // The install only reads the live swap, so switching it off is always a way out.
            Err(message) if mount.is_swap => error(format!(
                "swap: {message}; turn that swap off (swapoff) before installing"
            )),
            Err(message) => error(format!("{}: {message}", mount_label(&mount.target))),
        }
    }
    let root_mapper = classified
        .iter()
        .find(|(m, _)| m.target == "/mnt" && !m.is_swap)
        .and_then(|(_, v)| v.as_ref().map(|v| v.mapper_name.clone()));
    let mut volumes: Vec<ExistingLuksVolume> = Vec::new();
    for (mount, vol) in classified {
        let Some(vol) = vol else { continue };
        let at = mount_label(&mount.target);
        if mount.is_swap {
            error(format!(
                "swap on {} lies on the LUKS volume {}; encrypted swap is not supported. Turn \
                 that swap off before installing.",
                mount.source, vol.mapper_name
            ));
            continue;
        }
        if mount.fstype == "vfat" && (mount.target == "/mnt/boot" || mount.target == "/mnt/efi")
            || mount.target == "/mnt/efi"
        {
            error(format!(
                "{at} lies on the LUKS volume {}; the firmware reads the EFI system partition \
                 before anything is unlocked, so it must not be encrypted",
                vol.mapper_name
            ));
            continue;
        }
        let own_volume = root_mapper.as_deref() != Some(vol.mapper_name.as_str());
        if own_volume && at == "/boot" {
            error(format!(
                "/boot lies on its own LUKS volume {}; a separate encrypted /boot volume is \
                 not supported. Keep /boot on the encrypted root (with GRUB, or with Unified \
                 Kernel Images and the ESP at /efi), or leave it unencrypted.",
                vol.mapper_name
            ));
            continue;
        }
        if own_volume && super::mountpoint_refuses_own_luks(&at) {
            error(format!(
                "{at} lies on its own LUKS volume {}; it is needed before encrypted volumes \
                 other than the root are unlocked. Put it on the root filesystem or leave it \
                 unencrypted.",
                vol.mapper_name
            ));
            continue;
        }
        if !volumes.iter().any(|v| v.mapper_name == vol.mapper_name) {
            volumes.push(vol);
        }
    }
    volumes
}

/// `/mnt/home` as `/home`, `/mnt` as `/`.
fn mount_label(target: &str) -> String {
    match target.strip_prefix("/mnt") {
        Some("") | None => "/".into(),
        Some(rest) => rest.to_string(),
    }
}

/// The mountpoint a manual spec of `role` gets when it names none.
fn role_default_mountpoint(role: &PartitionRole) -> Option<&'static str> {
    match role {
        PartitionRole::Esp => Some("/boot"),
        PartitionRole::Root => Some("/"),
        PartitionRole::Home => Some("/home"),
        PartitionRole::Var => Some("/var"),
        _ => None,
    }
}

/// The normalised mountpoint of a manual spec, with the role's default when none is set.
/// A mountpoint [`super::validate_mountpoint`] refuses is rejected during pre-validation; it
/// is passed through unchanged here only so this function stays total.
fn manual_spec_mountpoint(
    spec: &crate::core::types::DiskPartitionSpec,
    role: &PartitionRole,
) -> String {
    let raw = spec
        .mountpoint
        .as_deref()
        .or(role_default_mountpoint(role))
        .unwrap_or("/mnt/unknown");
    super::normalize_mountpoint(raw).unwrap_or_else(|| raw.to_string())
}

/// How the Disk Encryption screen and the install summary name an encrypted manual spec:
/// `<mountpoint> (<mapper>)`, or the role alone when the spec has no valid mountpoint yet
/// (no mapper name can be derived then; the planner reports the problem).
pub(crate) fn manual_encrypted_label(spec: &crate::core::types::DiskPartitionSpec) -> String {
    let role_str = spec.role.as_deref().unwrap_or("OTHER");
    let role = PartitionRole::from_str_role(role_str);
    let mountpoint = spec
        .mountpoint
        .as_deref()
        .filter(|mp| !mp.trim().is_empty())
        .or(role_default_mountpoint(&role))
        .and_then(super::normalize_mountpoint);
    match mountpoint {
        Some(mp) => match manual_luks_mapper(spec, &role) {
            Ok(Some(mapper)) => format!("{mp} ({mapper})"),
            _ => mp,
        },
        None => format!("{role_str} partition (no valid mountpoint)"),
    }
}

/// The mapper name an encrypted manual spec gets, `Ok(None)` when it is not encrypted, or why
/// it cannot be encrypted: the ESP, BIOS boot and swap partitions never are (swap encryption
/// is not supported), nor a partition at or below `/boot`, `/efi`, `/usr` or `/etc`.
/// Configurations are checked here as well as the editor, which offers the choice only for
/// ROOT and OTHER.
fn manual_luks_mapper(
    spec: &crate::core::types::DiskPartitionSpec,
    role: &PartitionRole,
) -> Result<Option<String>, String> {
    if !spec.encrypt.unwrap_or(false) {
        return Ok(None);
    }
    match role {
        PartitionRole::Esp => {
            return Err(
                "the boot (EFI system) partition cannot be encrypted: the firmware \
                        reads it before anything is unlocked"
                    .into(),
            );
        }
        PartitionRole::BiosBoot => {
            return Err("the BIOS boot partition cannot be encrypted".into());
        }
        PartitionRole::Swap => {
            return Err("encrypted swap is not supported; turn encryption off for it".into());
        }
        _ => {}
    }
    let mountpoint = manual_spec_mountpoint(spec, role);
    if super::mountpoint_refuses_own_luks(&mountpoint) {
        return Err(format!(
            "a partition mounted at {mountpoint} cannot be encrypted on its own (it is needed \
             before encrypted volumes are unlocked); turn encryption off for it"
        ));
    }
    super::luks_mapper_name_for(&mountpoint).map(Some)
}

/// Recursively collect mount entries from findmnt JSON output into PlannedMount list.
fn collect_findmnt_mounts(fs_array: &[serde_json::Value], mounts: &mut Vec<PlannedMount>) {
    for fs in fs_array {
        let target = fs.get("target").and_then(|v| v.as_str()).unwrap_or("");
        let source = fs.get("source").and_then(|v| v.as_str()).unwrap_or("");
        let fstype = fs.get("fstype").and_then(|v| v.as_str()).unwrap_or("");
        let options_str = fs.get("options").and_then(|v| v.as_str()).unwrap_or("");

        if !target.is_empty() && !source.is_empty() {
            let opts: Vec<String> = if options_str.is_empty() {
                vec![]
            } else {
                options_str
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .collect()
            };

            let subvolume = opts
                .iter()
                .find(|o| o.starts_with("subvol="))
                .and_then(|o| o.strip_prefix("subvol="))
                .map(|s| s.to_string());

            mounts.push(PlannedMount {
                source: source.to_string(),
                target: target.to_string(),
                fstype: fstype.to_string(),
                options: opts,
                is_swap: false,
                subvolume,
            });
        }

        if let Some(children) = fs.get("children").and_then(|v| v.as_array()) {
            collect_findmnt_mounts(children, mounts);
        }
    }
}

/// Whether the current selection would encrypt any partition with LUKS.
///
/// Mirrors the planner: automatic mode uses the Disk Encryption type, manual mode the
/// per-partition `encrypt` flag of specs on the selected disk; pre-mounted never encrypts.
pub fn luks_requested(state: &AppState) -> bool {
    match state.disks_mode_index {
        0 => state.disk_encryption_type_index == 1,
        1 => state.disks_partitions.iter().any(|spec| {
            spec.encrypt.unwrap_or(false)
                && match (&spec.name, &state.disks_selected_device) {
                    (Some(spec_device), Some(selected)) => spec_device == selected,
                    _ => true,
                }
        }),
        _ => false,
    }
}

/// Bootloader and ESP mountpoint combinations whose generated boot setup cannot find the kernel.
///
/// Kernels and initramfs images are installed to `/boot`. systemd-boot and Limine without UKI
/// read them from the ESP (Limine on BIOS: from the partition holding `limine.conf`), so an ESP
/// mounted at `/efi` leaves their entries pointing at missing files; no XBOOTLDR partition or
/// kernel-copy hook is set up. EFISTUB without UKI copies kernels to the ESP only when it is
/// at `/boot`. On BIOS the install gate switches systemd-boot and EFISTUB to GRUB, and UKI is
/// not offered as a remedy because Limine's UKI entries use the EFI protocol. Limine on BIOS
/// also needs `/boot` on FAT, the only filesystem (besides ISO9660) it reads. Install refuses
/// these through `compile`; the Disks screen shows them as a notice
/// (`compile_with_boot_notice`).
pub fn boot_layout_error(state: &AppState, plan: &StoragePlan) -> Option<ValidationError> {
    // The ESP and Limine rules name a concrete fix for the chosen loader, so they win over
    // the generic encrypted-/boot rule when both apply.
    loader_layout_error(state, plan)
        .or_else(|| encrypted_boot_error(state, plan))
        .map(|message| ValidationError { message })
}

/// Only GRUB unlocks LUKS itself (cryptodisk), so a `/boot` inside an encrypted volume needs
/// it. On BIOS the install gate switches systemd-boot and EFISTUB to GRUB, so only Limine is
/// left to refuse there. With a UKI the firmware or loader reads the kernel image from the
/// unencrypted ESP (at `/efi`, see `loader_layout_error`) and never reads `/boot`, so the
/// rule does not apply.
fn encrypted_boot_error(state: &AppState, plan: &StoragePlan) -> Option<String> {
    let loader_switched_to_grub = !state.is_uefi() && matches!(state.bootloader_index, 0 | 2);
    (plan.boot_dir_encrypted()
        && state.bootloader_index != 1
        && !loader_switched_to_grub
        && !state.uki_applies())
    .then(|| {
        "/boot lies inside an encrypted volume, and only GRUB can unlock it before loading \
             the kernel. Choose GRUB, or mount an unencrypted partition at /boot."
            .into()
    })
}

fn loader_layout_error(state: &AppState, plan: &StoragePlan) -> Option<String> {
    if state.bootloader_index == 3 && !state.is_uefi() {
        return limine_bios_layout_error(plan);
    }
    if plan.esp_chroot_mountpoint() != "/efi" {
        return None;
    }
    match (state.bootloader_index, state.is_uefi(), state.uki_applies()) {
        (0, true, false) | (3, true, false) => Some(format!(
            "{} without UKI requires the ESP mounted at /boot (kernel files must reside on the \
             ESP). Either mount the ESP at /boot, enable Unified Kernel Images, or choose GRUB.",
            if state.bootloader_index == 0 {
                "systemd-boot"
            } else {
                "Limine"
            }
        )),
        (2, true, false) => Some(
            "Efistub (experimental) without UKI requires the ESP mounted at /boot \
             (kernel files must reside on the ESP). Either mount the ESP at /boot, or enable \
             Unified Kernel Images."
                .to_string(),
        ),
        _ => None,
    }
}

/// Limine on BIOS loads `limine.conf`, `limine-bios.sys` and the kernels from `/boot`, and
/// its BIOS stage reads only FAT (and ISO 9660); on any other filesystem the installed disk
/// stops at "Stage 3 file not found". The best-effort layout gives Limine on BIOS a FAT
/// `/boot`; a manual or pre-mounted `/boot` on the root filesystem or on any other type is
/// refused before the disk is touched.
fn limine_bios_layout_error(plan: &StoragePlan) -> Option<String> {
    if plan.esp_chroot_mountpoint() == "/efi" {
        return Some(
            "Limine on BIOS reads kernels from the partition mounted at /efi, but they are \
             installed to /boot. Mount that partition at /boot, or choose GRUB."
                .into(),
        );
    }
    let boot = plan
        .mounts
        .iter()
        .find(|m| m.target == "/mnt/boot" && !m.is_swap);
    match boot {
        Some(m) if m.fstype == "vfat" => None,
        Some(m) => Some(format!(
            "Limine on BIOS reads its files and the kernels only from FAT, but /boot is {}. \
             Format the partition at /boot as FAT32, or choose GRUB.",
            m.fstype
        )),
        None => Some(
            "Limine on BIOS reads its files and the kernels only from FAT, but /boot is on the \
             root filesystem. Add a FAT32 partition at /boot (and a BIOS_BOOT partition on \
             GPT), or choose GRUB."
                .into(),
        ),
    }
}

/// Order in which manual specs become partitions 1, 2, …; the Disks preview uses it too.
pub(crate) fn spec_start_sort_key(spec: &crate::core::types::DiskPartitionSpec) -> u64 {
    spec.start
        .as_ref()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
}

/// Boot partitions a manual layout lacks (or has wrongly) for this machine's firmware and the
/// selected bootloader. Decided from the real firmware, not guessed from the layout.
fn firmware_layout_errors(state: &AppState, plan: &StoragePlan) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let mut error = |message: String| errors.push(ValidationError { message });
    for device in &plan.devices {
        let esps: Vec<&PlannedPartition> = device
            .partitions
            .iter()
            .filter(|p| p.role == PartitionRole::Esp)
            .collect();
        let has_bios_boot = device
            .partitions
            .iter()
            .any(|p| p.role == PartitionRole::BiosBoot);
        if state.is_uefi() {
            if esps.is_empty() {
                error(
                    "This machine boots with UEFI, so the layout needs an EFI system partition: \
                     add a BOOT partition with FAT32."
                        .into(),
                );
            }
            for esp in &esps {
                let fs = esp.filesystem.fstype.as_str();
                if !matches!(fs, "fat32" | "fat16" | "fat12") {
                    error(format!(
                        "The EFI system partition #{} on {} uses {fs}; UEFI firmware only reads \
                         FAT. Use FAT32.",
                        esp.number, device.path
                    ));
                }
            }
        } else if matches!(state.bootloader_index, 1 | 3)
            && device.label == DiskLabel::Gpt
            && !has_bios_boot
        {
            // grub-install and `limine bios-install` both embed their second stage in the
            // BIOS boot partition on GPT, and both refuse to install without one. A BIOS boot
            // partition on msdos is refused for every bootloader by `StoragePlan::validate`.
            let loader = if state.bootloader_index == 1 {
                "GRUB"
            } else {
                "Limine"
            };
            error(format!(
                "{loader} on a BIOS machine with a GPT disk needs a BIOS boot partition: add a \
                 BIOS_BOOT partition (1 MiB, no filesystem)."
            ));
        }
    }
    errors
}

/// Credential problem that blocks a LUKS install, if any.
///
/// Configs never store the passphrase, so after a config load this reports it as missing
/// until the user re-enters it.
pub fn luks_credentials_error(state: &AppState) -> Option<ValidationError> {
    if !luks_requested(state) {
        return None;
    }
    let confirmed = !state.disk_encryption_password.is_empty()
        && state.disk_encryption_password == state.disk_encryption_password_confirm;
    let message = if state.disks_mode_index == 1 && !confirmed {
        "Manual partitions marked for encryption need a LUKS passphrase (one for all of \
         them). Enter and confirm it on the Disk Encryption screen (configs never store it, \
         so re-enter it after loading a config)."
    } else if state.disk_encryption_password.is_empty() {
        "LUKS passphrase is not set. Enter and confirm it on the Disk Encryption screen \
         (configs never store it, so re-enter it after loading a config)."
    } else if state.disk_encryption_password != state.disk_encryption_password_confirm {
        "LUKS passphrase is not confirmed (confirmation is empty or does not match). \
         Re-enter it on the Disk Encryption screen."
    } else {
        return None;
    };
    Some(ValidationError {
        message: message.into(),
    })
}

#[cfg(test)]
#[path = "planner_luks_tests.rs"]
mod luks_tests;

#[cfg(test)]
mod tests {
    use super::*;

    use crate::common::install_cmd::InstallCmd;

    fn assert_structured_luks_format(cmd: &InstallCmd, expected_device: &str) {
        match cmd {
            InstallCmd::CryptsetupLuksFormat { device, passphrase } => {
                assert_eq!(device, expected_device);
                assert!(!passphrase.is_empty());
            }
            other => panic!("expected stdin luksFormat, got {}", other.for_log()),
        }
    }

    fn assert_structured_luks_open(cmd: &InstallCmd, expected_device: &str, expected_mapper: &str) {
        match cmd {
            InstallCmd::CryptsetupOpen {
                device,
                mapper,
                passphrase,
            } => {
                assert_eq!(device, expected_device);
                assert_eq!(mapper, expected_mapper);
                assert!(!passphrase.is_empty());
            }
            other => panic!("expected stdin cryptsetup open, got {}", other.for_log()),
        }
    }

    fn partition_cmds_joined(cmds: &[InstallCmd]) -> String {
        cmds.iter()
            .map(|c| c.for_log())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn compile_auto_uefi(swap: bool, luks: bool) -> StoragePlan {
        // Build a plan manually matching what the planner would produce for UEFI
        let device_path = "/dev/sda";
        let mut partitions = Vec::new();
        let mut mounts = Vec::new();
        let mut part_num: u32 = 1;

        // ESP
        partitions.push(PlannedPartition {
            number: part_num,
            role: PartitionRole::Esp,
            start: "1MiB".into(),
            end: "1025MiB".into(),
            filesystem: FilesystemSpec {
                fstype: "fat32".into(),
                mkfs_options: vec![],
            },
            flags: vec![PartitionFlag::Esp],
            encryption: None,
            subvolumes: vec![],
        });
        mounts.push(PlannedMount {
            source: format!("{device_path}{part_num}"),
            target: "/mnt/boot".into(),
            fstype: "vfat".into(),
            options: vec![],
            is_swap: false,
            subvolume: None,
        });
        part_num += 1;

        if swap {
            partitions.push(PlannedPartition {
                number: part_num,
                role: PartitionRole::Swap,
                start: "1025MiB".into(),
                end: "5121MiB".into(),
                filesystem: FilesystemSpec {
                    fstype: "linux-swap".into(),
                    mkfs_options: vec![],
                },
                flags: vec![],
                encryption: None,
                subvolumes: vec![],
            });
            mounts.push(PlannedMount {
                source: format!("{device_path}{part_num}"),
                target: String::new(),
                fstype: "swap".into(),
                options: vec![],
                is_swap: true,
                subvolume: None,
            });
            part_num += 1;
        }

        let root_start = if swap { "5121MiB" } else { "1025MiB" };
        let encryption = if luks {
            Some(EncryptionSpec {
                method: EncryptionMethod::Luks2,
                mapper_name: "cryptroot".into(),
                passphrase: "test-pass".into(),
            })
        } else {
            None
        };

        partitions.push(PlannedPartition {
            number: part_num,
            role: PartitionRole::Root,
            start: root_start.into(),
            end: "100%".into(),
            filesystem: FilesystemSpec {
                fstype: "btrfs".into(),
                mkfs_options: vec![],
            },
            flags: vec![],
            encryption: encryption.clone(),
            subvolumes: vec![],
        });

        let root_source = if luks {
            "/dev/mapper/cryptroot".into()
        } else {
            format!("{device_path}{part_num}")
        };

        mounts.insert(
            0,
            PlannedMount {
                source: root_source,
                target: "/mnt".into(),
                fstype: "btrfs".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            },
        );

        let device = PlannedDevice {
            path: device_path.into(),
            label: DiskLabel::Gpt,
            wipe: true,
            partitions,
        };

        StoragePlan {
            devices: vec![device],
            mounts,
            mode: StorageMode::Automatic,
            existing_luks: Vec::new(),
            stacks: vec![],
        }
    }

    fn compile_auto_bios(swap: bool, luks: bool) -> StoragePlan {
        let device_path = "/dev/sda";
        let mut partitions = Vec::new();
        let mut mounts = Vec::new();
        let mut part_num: u32 = 1;

        // BIOS boot
        partitions.push(PlannedPartition {
            number: part_num,
            role: PartitionRole::BiosBoot,
            start: "1MiB".into(),
            end: "2MiB".into(),
            filesystem: FilesystemSpec {
                fstype: "biosboot".into(),
                mkfs_options: vec![],
            },
            flags: vec![PartitionFlag::BiosGrub],
            encryption: None,
            subvolumes: vec![],
        });
        part_num += 1;

        if swap {
            partitions.push(PlannedPartition {
                number: part_num,
                role: PartitionRole::Swap,
                start: "2MiB".into(),
                end: "4098MiB".into(),
                filesystem: FilesystemSpec {
                    fstype: "linux-swap".into(),
                    mkfs_options: vec![],
                },
                flags: vec![],
                encryption: None,
                subvolumes: vec![],
            });
            mounts.push(PlannedMount {
                source: format!("{device_path}{part_num}"),
                target: String::new(),
                fstype: "swap".into(),
                options: vec![],
                is_swap: true,
                subvolume: None,
            });
            part_num += 1;
        }

        let root_start = if swap { "4098MiB" } else { "2MiB" };
        let encryption = if luks {
            Some(EncryptionSpec {
                method: EncryptionMethod::Luks2,
                mapper_name: "cryptroot".into(),
                passphrase: "test-pass".into(),
            })
        } else {
            None
        };

        partitions.push(PlannedPartition {
            number: part_num,
            role: PartitionRole::Root,
            start: root_start.into(),
            end: "100%".into(),
            filesystem: FilesystemSpec {
                fstype: "btrfs".into(),
                mkfs_options: vec![],
            },
            flags: vec![],
            encryption: encryption.clone(),
            subvolumes: vec![],
        });

        let root_source = if luks {
            "/dev/mapper/cryptroot".into()
        } else {
            format!("{device_path}{part_num}")
        };

        mounts.insert(
            0,
            PlannedMount {
                source: root_source,
                target: "/mnt".into(),
                fstype: "btrfs".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            },
        );

        let device = PlannedDevice {
            path: device_path.into(),
            label: DiskLabel::Gpt,
            wipe: true,
            partitions,
        };

        StoragePlan {
            devices: vec![device],
            mounts,
            mode: StorageMode::Automatic,
            existing_luks: Vec::new(),
            stacks: vec![],
        }
    }

    // ── Partition command tests ──

    #[test]
    fn test_partition_cmds_uefi_swap_no_luks() {
        let plan = compile_auto_uefi(true, false);
        let cmds = plan.partition_commands();
        let device = "/dev/sda";

        assert_eq!(cmds[0].for_log(), format!("wipefs -a {device}"));
        assert_eq!(cmds[1].for_log(), format!("parted -s {device} mklabel gpt"));
        assert_eq!(cmds[2].for_log(), format!("partprobe {device} || true"));
        assert_eq!(cmds[3].for_log(), "udevadm settle");
        assert_eq!(
            cmds[4].for_log(),
            format!("parted -s {device} mkpart ESP fat32 1MiB 1025MiB")
        );
        assert_eq!(
            cmds[5].for_log(),
            format!("parted -s {device} set 1 esp on")
        );
        assert_eq!(cmds[6].for_log(), format!("mkfs.fat -F 32 {device}1"));
        assert_eq!(
            cmds[7].for_log(),
            format!("parted -s {device} mkpart swap linux-swap 1025MiB 5121MiB")
        );
        assert_eq!(cmds[8].for_log(), format!("mkswap {device}2"));
        assert_eq!(
            cmds[9].for_log(),
            format!("parted -s {device} mkpart root btrfs 5121MiB 100%")
        );
        assert_eq!(cmds[10].for_log(), format!("mkfs.btrfs -f {device}3"));
    }

    #[test]
    fn test_partition_cmds_uefi_swap_luks() {
        let plan = compile_auto_uefi(true, true);
        let cmds = plan.partition_commands();
        let device = "/dev/sda";

        assert_eq!(
            cmds[9].for_log(),
            format!("parted -s {device} mkpart root btrfs 5121MiB 100%")
        );
        assert_eq!(
            cmds[10].for_log(),
            "modprobe -q dm_crypt 2>/dev/null || modprobe -q dm-crypt 2>/dev/null || true"
        );
        assert_structured_luks_format(&cmds[11], "/dev/sda3");
        assert_eq!(cmds[12].for_log(), "udevadm settle");
        assert_structured_luks_open(&cmds[13], "/dev/sda3", "cryptroot");
        assert_eq!(cmds[14].for_log(), "mkfs.btrfs -f /dev/mapper/cryptroot");
    }

    #[test]
    fn test_partition_cmds_uefi_no_swap_no_luks() {
        let plan = compile_auto_uefi(false, false);
        let cmds = plan.partition_commands();
        let device = "/dev/sda";

        assert_eq!(
            cmds[4].for_log(),
            format!("parted -s {device} mkpart ESP fat32 1MiB 1025MiB")
        );
        assert_eq!(
            cmds[5].for_log(),
            format!("parted -s {device} set 1 esp on")
        );
        assert_eq!(cmds[6].for_log(), format!("mkfs.fat -F 32 {device}1"));
        assert_eq!(
            cmds[7].for_log(),
            format!("parted -s {device} mkpart root btrfs 1025MiB 100%")
        );
        assert_eq!(cmds[8].for_log(), format!("mkfs.btrfs -f {device}2"));
    }

    #[test]
    fn test_partition_cmds_bios_swap_no_luks() {
        let plan = compile_auto_bios(true, false);
        let cmds = plan.partition_commands();
        let device = "/dev/sda";

        assert_eq!(cmds[0].for_log(), format!("wipefs -a {device}"));
        assert_eq!(cmds[1].for_log(), format!("parted -s {device} mklabel gpt"));
        assert_eq!(cmds[2].for_log(), format!("partprobe {device} || true"));
        assert_eq!(cmds[3].for_log(), "udevadm settle");
        assert_eq!(
            cmds[4].for_log(),
            format!("parted -s {device} mkpart biosboot 1MiB 2MiB")
        );
        assert_eq!(
            cmds[5].for_log(),
            format!("parted -s {device} set 1 bios_grub on")
        );
        // no mkfs for biosboot — next is swap
        assert_eq!(
            cmds[6].for_log(),
            format!("parted -s {device} mkpart swap linux-swap 2MiB 4098MiB")
        );
        assert_eq!(cmds[7].for_log(), format!("mkswap {device}2"));
        assert_eq!(
            cmds[8].for_log(),
            format!("parted -s {device} mkpart root btrfs 4098MiB 100%")
        );
        assert_eq!(cmds[9].for_log(), format!("mkfs.btrfs -f {device}3"));
    }

    #[test]
    fn test_partition_cmds_bios_swap_luks() {
        let plan = compile_auto_bios(true, true);
        let cmds = plan.partition_commands();
        let device = "/dev/sda";

        assert_eq!(
            cmds[8].for_log(),
            format!("parted -s {device} mkpart root btrfs 4098MiB 100%")
        );
        assert_eq!(
            cmds[9].for_log(),
            "modprobe -q dm_crypt 2>/dev/null || modprobe -q dm-crypt 2>/dev/null || true"
        );
        assert_structured_luks_format(&cmds[10], "/dev/sda3");
        assert_eq!(cmds[11].for_log(), "udevadm settle");
        assert_structured_luks_open(&cmds[12], "/dev/sda3", "cryptroot");
        assert_eq!(cmds[13].for_log(), "mkfs.btrfs -f /dev/mapper/cryptroot");
    }

    // ── Mount command tests ──

    #[test]
    fn test_mount_cmds_uefi_swap_no_luks() {
        let plan = compile_auto_uefi(true, false);
        let cmds = plan.mount_commands();

        assert_eq!(cmds[0], "mkdir -p /mnt");
        assert_eq!(cmds[1], "mount /dev/sda3 /mnt");
        // cmds[2]: modprobe chain
        assert!(cmds[2].contains("modprobe -q fat"));
        // cmds[3]: symlink + depmod + modprobe retry
        assert!(cmds[3].contains("depmod -a"));
        // cmds[4]: modprobe --force (vermagic bypass)
        assert!(cmds[4].contains("modprobe --force fat"));
        // cmds[5]: /proc/filesystems verification
        assert!(cmds[5].contains("grep -qE"));
        assert!(cmds[5].contains("/proc/filesystems"));
        assert_eq!(
            cmds[6],
            "mount -t vfat --mkdir /dev/sda1 /mnt/boot || mount -t fat --mkdir /dev/sda1 /mnt/boot || mount -t msdos --mkdir /dev/sda1 /mnt/boot"
        );
        assert_eq!(cmds[7], "swapon /dev/sda2");
    }

    #[test]
    fn test_mount_cmds_uefi_swap_luks() {
        let plan = compile_auto_uefi(true, true);
        let cmds = plan.mount_commands();

        assert_eq!(cmds[0], "mkdir -p /mnt");
        assert_eq!(cmds[1], "mount /dev/mapper/cryptroot /mnt");
        assert!(cmds[2].contains("modprobe -q fat"));
        assert!(cmds[3].contains("depmod -a"));
        assert!(cmds[4].contains("modprobe --force fat"));
        assert!(cmds[5].contains("grep -qE"));
        assert!(cmds[5].contains("/proc/filesystems"));
        assert_eq!(
            cmds[6],
            "mount -t vfat --mkdir /dev/sda1 /mnt/boot || mount -t fat --mkdir /dev/sda1 /mnt/boot || mount -t msdos --mkdir /dev/sda1 /mnt/boot"
        );
        assert_eq!(cmds[7], "swapon /dev/sda2");
    }

    #[test]
    fn test_mount_cmds_bios_swap_no_luks() {
        let plan = compile_auto_bios(true, false);
        let cmds = plan.mount_commands();

        assert_eq!(cmds[0], "mkdir -p /mnt");
        assert_eq!(cmds[1], "mount /dev/sda3 /mnt");
        assert_eq!(cmds[2], "swapon /dev/sda2");
        assert_eq!(cmds.len(), 3);
    }

    #[test]
    fn test_mount_cmds_uefi_no_swap() {
        let plan = compile_auto_uefi(false, false);
        let cmds = plan.mount_commands();

        assert_eq!(cmds[0], "mkdir -p /mnt");
        assert_eq!(cmds[1], "mount /dev/sda2 /mnt");
        assert!(cmds[2].contains("modprobe -q fat"));
        assert!(cmds[3].contains("depmod -a"));
        assert!(cmds[4].contains("modprobe --force fat"));
        assert!(cmds[5].contains("grep -qE"));
        assert!(cmds[5].contains("/proc/filesystems"));
        assert_eq!(
            cmds[6],
            "mount -t vfat --mkdir /dev/sda1 /mnt/boot || mount -t fat --mkdir /dev/sda1 /mnt/boot || mount -t msdos --mkdir /dev/sda1 /mnt/boot"
        );
        assert_eq!(cmds.len(), 7);
    }

    // ── Fstab command tests ──

    #[test]
    fn test_fstab_cmds_uefi_swap_no_luks() {
        let plan = compile_auto_uefi(true, false);
        let cmds = plan.fstab_check_commands();
        for mount in &plan.mounts {
            let check = if mount.is_swap {
                swap_active_check(&mount.source)
            } else {
                mounted_from_check(&mount.target, &mount.source)
            };
            assert!(cmds.contains(&check), "{}: {cmds:#?}", mount.source);
            assert!(cmds.contains(&filesystem_type_check(&mount.source, &mount.fstype)));
        }
        assert!(
            !cmds.iter().any(|c| c.contains("WARN") || c.contains(">>")),
            "{cmds:#?}"
        );
        // genfstab, then the crypttab step (only removing stale entries without LUKS).
        assert_eq!(
            cmds[cmds.len() - 2],
            "genfstab -U /mnt > /mnt/etc/fstab.archinstall-rs && mv /mnt/etc/fstab.archinstall-rs /mnt/etc/fstab"
        );
        assert_eq!(cmds[cmds.len() - 1..], plan.crypttab_commands()[..]);
    }

    #[test]
    fn test_fstab_cmds_uefi_swap_luks() {
        let plan = compile_auto_uefi(true, true);
        let cmds = plan.fstab_check_commands();
        assert!(
            cmds.contains(&filesystem_type_check("/dev/mapper/cryptroot", "btrfs")),
            "{cmds:#?}"
        );
        assert!(cmds[cmds.len() - 2].contains("genfstab"), "{cmds:#?}");
        assert_eq!(cmds[cmds.len() - 1..], plan.crypttab_commands()[..]);
    }

    fn run_check(cmd: &str) -> (bool, String) {
        let out = std::process::Command::new("bash")
            .args(["-c", cmd])
            .output()
            .expect("bash");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    #[test]
    fn mount_checks_fail_the_install_on_a_mismatch() {
        // Earlier releases printed "ERROR: ... is not mounted" and carried on.
        let Ok(root) = std::process::Command::new("findmnt")
            .args(["-rn", "-o", "SOURCE", "--mountpoint", "/"])
            .output()
        else {
            return; // no findmnt on this machine
        };
        let root = String::from_utf8_lossy(&root.stdout)
            .lines()
            .last()
            .unwrap_or("")
            .to_string();
        assert!(run_check(&mounted_from_check("/", &root)).0, "root={root}");
        let (ok, err) = run_check(&mounted_from_check("/", "/dev/archinstall-rs-none"));
        assert!(!ok && err.contains("is not mounted from"), "{err}");
        let (ok, err) = run_check(&mounted_from_check(
            "/archinstall-rs-not-a-mountpoint",
            &root,
        ));
        assert!(!ok && err.contains("found: nothing"), "{err}");
        // Some swap being active is not enough: it must be on the planned device.
        let (ok, err) = run_check(&swap_active_check("/dev/archinstall-rs-none"));
        assert!(
            !ok && err.contains("swap on '/dev/archinstall-rs-none' is not active"),
            "{err}"
        );
    }

    #[test]
    fn filesystem_type_check_compares_the_created_type() {
        let dir = std::env::temp_dir().join(format!("ai-fstype-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("swap.img");
        std::fs::write(&img, vec![0u8; 1024 * 1024]).unwrap();
        let made = std::process::Command::new("mkswap")
            .arg(&img)
            .output()
            .is_ok_and(|o| o.status.success());
        if made {
            let img = img.to_str().unwrap();
            assert!(run_check(&filesystem_type_check(img, "swap")).0);
            let (ok, err) = run_check(&filesystem_type_check(img, "ext4"));
            assert!(
                !ok && err.contains("holds 'swap', expected 'ext4'"),
                "{err}"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    // ── Validation tests ──

    #[test]
    fn test_validation_missing_root() {
        let plan = StoragePlan {
            devices: vec![PlannedDevice {
                path: "/dev/sda".into(),
                label: DiskLabel::Gpt,
                wipe: true,
                partitions: vec![PlannedPartition {
                    number: 1,
                    role: PartitionRole::Esp,
                    start: "1MiB".into(),
                    end: "1025MiB".into(),
                    filesystem: FilesystemSpec {
                        fstype: "fat32".into(),
                        mkfs_options: vec![],
                    },
                    flags: vec![PartitionFlag::Esp],
                    encryption: None,
                    subvolumes: vec![],
                }],
            }],
            mounts: vec![PlannedMount {
                source: "/dev/sda1".into(),
                target: "/mnt/boot".into(),
                fstype: "vfat".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            }],
            mode: StorageMode::Automatic,
            existing_luks: Vec::new(),
            stacks: vec![],
        };

        let errors = plan.validate();
        assert!(!errors.is_empty());
        assert!(errors.iter().any(|e| e.message.contains("root")));
    }

    #[test]
    fn test_validation_duplicate_mountpoints() {
        let plan = compile_auto_uefi(true, false);
        let mut bad_plan = plan;
        bad_plan.mounts.push(PlannedMount {
            source: "/dev/sda99".into(),
            target: "/mnt".into(),
            fstype: "ext4".into(),
            options: vec![],
            is_swap: false,
            subvolume: None,
        });

        let errors = bad_plan.validate();
        assert!(errors.iter().any(|e| e.message.contains("Duplicate")));
    }

    #[test]
    fn test_nvme_partition_path() {
        assert_eq!(
            StoragePlan::partition_path("/dev/nvme0n1", 1),
            "/dev/nvme0n1p1"
        );
        assert_eq!(StoragePlan::partition_path("/dev/sda", 3), "/dev/sda3");
    }

    #[test]
    fn test_plan_accessors() {
        let plan = compile_auto_uefi(true, false);
        assert_eq!(plan.root_device_path(), Some("/dev/sda3".into()));
        assert_eq!(plan.esp_device_path(), Some("/dev/sda1".into()));
        assert!(!plan.has_encryption());

        let plan_luks = compile_auto_uefi(true, true);
        assert_eq!(
            plan_luks.root_device_path(),
            Some("/dev/mapper/cryptroot".into())
        );
        assert!(plan_luks.has_encryption());
    }

    // ── Manual mode tests ──

    /// `findmnt -J -R --target /mnt` output in the tool's own shape: ext4 root, FAT ESP at
    /// /mnt/boot, `efi_fstype` at /mnt/efi.
    fn findmnt_json(efi_fstype: &str) -> String {
        format!(
            r#"{{"filesystems": [{{"target": "/mnt", "source": "/dev/vda3", "fstype": "ext4",
                "options": "rw,relatime", "children": [
                {{"target": "/mnt/boot", "source": "/dev/vda1", "fstype": "vfat",
                  "options": "rw,relatime,fmask=0022"}},
                {{"target": "/mnt/efi", "source": "/dev/vda2", "fstype": "{efi_fstype}",
                  "options": "rw,relatime"}}]}}]}}"#
        )
    }

    /// Every device is a partition directly on a disk (`/dev/vdaN` on `/dev/vda`).
    pub(super) struct PlainDisks;

    impl BlockProbe for PlainDisks {
        fn ancestry(&self, device: &str) -> Result<Vec<u8>, String> {
            let disk = device.trim_end_matches(|c: char| c.is_ascii_digit());
            Ok(format!(
                r#"{{"blockdevices": [{{"name": "x", "path": "{device}", "type": "part",
                    "fstype": "ext4", "children": [{{"name": "y", "path": "{disk}",
                    "type": "disk", "fstype": null}}]}}]}}"#
            )
            .into_bytes())
        }

        fn crypt_status(&self, mapper: &str) -> Result<String, String> {
            Err(format!("{mapper} is not active"))
        }

        fn dm_uuid(&self, mapper: &str) -> Result<String, String> {
            Err(format!("{mapper} is not active"))
        }

        fn luks_uuid(&self, device: &str) -> Result<String, String> {
            Err(format!("Device {device} is not a valid LUKS device."))
        }
    }

    fn uefi_state() -> crate::core::state::AppState {
        let mut state = crate::core::state::AppState::new(true);
        state.firmware_uefi_override = Some(true);
        state
    }

    #[test]
    fn pre_mounted_plan_reads_findmnt_and_swapon_output() {
        let mut state = uefi_state();
        state.swap_enabled = true;
        let plan = StoragePlanner::pre_mounted_plan_from(
            &state,
            Some(findmnt_json("ext4").as_bytes()),
            "/dev/vda4 partition 2G 0B -2\n",
            &PlainDisks,
        )
        .expect("plan");
        let targets: Vec<&str> = plan.mounts.iter().map(|m| m.target.as_str()).collect();
        assert_eq!(targets, ["/mnt", "/mnt/boot", "/mnt/efi", ""]);
        assert!(plan.mounts[3].is_swap && plan.mounts[3].source == "/dev/vda4");
        // The ext4 partition at /efi is data; the FAT one at /boot is the ESP.
        assert_eq!(plan.esp_chroot_mountpoint(), "/boot");
        assert_eq!(plan.esp_device_path(), Some("/dev/vda1".into()));
    }

    #[test]
    fn pre_mounted_plan_reports_a_failed_findmnt_and_a_missing_fat_esp() {
        let state = uefi_state();
        let err = StoragePlanner::pre_mounted_plan_from(&state, None, "", &PlainDisks).unwrap_err();
        assert!(err[0].message.contains("findmnt failed"), "{err:?}");

        let no_fat = r#"{"filesystems": [{"target": "/mnt", "source": "/dev/vda3",
            "fstype": "ext4", "options": "rw", "children": [{"target": "/mnt/boot",
            "source": "/dev/vda1", "fstype": "ext4", "options": "rw"}]}]}"#;
        let err =
            StoragePlanner::pre_mounted_plan_from(&state, Some(no_fat.as_bytes()), "", &PlainDisks)
                .unwrap_err();
        assert!(
            err.iter().any(|e| e.message.contains("no FAT (vfat) ESP")),
            "{err:?}"
        );
    }

    fn make_manual_state() -> crate::core::state::AppState {
        let mut state = crate::core::state::AppState::new(true);
        state.firmware_uefi_override = Some(true);
        state.disks_mode_index = 1;
        state.disks_selected_device = Some("/dev/sda".into());
        state
    }

    #[test]
    fn test_manual_esp_root() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BOOT".into()),
                fs: Some("fat32".into()),
                start: Some("1048576".into()),   // 1 MiB
                size: Some("1073741824".into()), // 1 GiB
                mountpoint: Some("/boot".into()),
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("btrfs".into()),
                start: Some("1074790400".into()), // ~1025 MiB
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                ..Default::default()
            });

        let plan = StoragePlanner::compile(&state).expect("should compile");
        assert_eq!(plan.mode, StorageMode::Manual);
        assert_eq!(plan.devices.len(), 1);
        assert_eq!(plan.devices[0].partitions.len(), 2);
        assert_eq!(plan.devices[0].partitions[0].role, PartitionRole::Esp);
        assert_eq!(plan.devices[0].partitions[1].role, PartitionRole::Root);

        let esp = &plan.devices[0].partitions[0];
        assert_eq!(esp.start, "1MiB");
        assert_eq!(
            esp.end, "1025MiB",
            "byte size must become start+size, not raw size as end"
        );

        // Mounts: root first, then boot
        assert_eq!(plan.mounts[0].target, "/mnt");
        assert_eq!(plan.mounts[1].target, "/mnt/boot");

        // Commands should include ESP and root formatting
        let cmds = plan.partition_commands();
        let joined = cmds
            .iter()
            .map(|c| c.for_log())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("mkfs.fat -F 32"), "{joined}");
        assert!(joined.contains("mkfs.btrfs -f"), "{joined}");
    }

    #[test]
    fn test_manual_esp_swap_root() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BOOT".into()),
                fs: Some("fat32".into()),
                start: Some("1048576".into()),
                size: Some("1073741824".into()),
                mountpoint: Some("/boot".into()),
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("SWAP".into()),
                fs: Some("linux-swap".into()),
                start: Some("1074790400".into()),
                size: Some("4294967296".into()), // 4 GiB
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("ext4".into()),
                start: Some("5369757696".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                ..Default::default()
            });

        let plan = StoragePlanner::compile(&state).expect("should compile");
        assert_eq!(plan.devices[0].partitions.len(), 3);
        assert!(plan.mounts.iter().any(|m| m.is_swap));
        assert!(plan.mounts.iter().any(|m| m.target == "/mnt"));
        assert!(plan.mounts.iter().any(|m| m.target == "/mnt/boot"));

        let mount_cmds = plan.mount_commands();
        let joined = mount_cmds.join("\n");
        assert!(joined.contains("mount"), "{joined}");
        assert!(joined.contains("swapon"), "{joined}");
    }

    #[test]
    fn test_manual_bios_root() {
        let mut state = make_manual_state();
        state.firmware_uefi_override = Some(false);
        state.bootloader_index = 1;
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BIOS_BOOT".into()),
                fs: Some("biosboot".into()),
                start: Some("1048576".into()),
                size: Some("1048576".into()), // 1 MiB
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("ext4".into()),
                start: Some("2097152".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                ..Default::default()
            });

        let plan = StoragePlanner::compile(&state).expect("should compile");
        assert_eq!(plan.devices[0].partitions[0].role, PartitionRole::BiosBoot);
        assert_eq!(plan.devices[0].partitions[1].role, PartitionRole::Root);
        assert_eq!(plan.mounts.len(), 1);
        assert_eq!(plan.mounts[0].target, "/mnt");
    }

    #[test]
    fn test_manual_root_with_encryption() {
        let mut state = make_manual_state();
        state.disk_encryption_password = "test-pass".into();
        state.disk_encryption_password_confirm = "test-pass".into();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BOOT".into()),
                fs: Some("fat32".into()),
                start: Some("1048576".into()),
                size: Some("1073741824".into()),
                mountpoint: Some("/boot".into()),
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("btrfs".into()),
                start: Some("1074790400".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                encrypt: Some(true),
                ..Default::default()
            });

        let plan = StoragePlanner::compile(&state).expect("should compile");
        assert!(plan.has_encryption());
        assert_eq!(
            plan.root_device_path(),
            Some("/dev/mapper/cryptroot".into())
        );

        let cmds = plan.partition_commands();
        let joined = partition_cmds_joined(&cmds);
        assert!(joined.contains("cryptsetup luksFormat"), "{joined}");
        assert!(joined.contains("cryptsetup open"), "{joined}");
        assert!(
            joined.contains("mkfs.btrfs -f /dev/mapper/cryptroot"),
            "{joined}"
        );
    }

    fn esp_root_specs(state: &mut crate::core::state::AppState) {
        for (role, fs, start, size, mp) in [
            ("BOOT", "fat32", "1048576", "1073741824", "/boot"),
            ("ROOT", "btrfs", "1074790400", "100%", "/"),
        ] {
            state
                .disks_partitions
                .push(crate::core::types::DiskPartitionSpec {
                    name: Some("/dev/sda".into()),
                    role: Some(role.into()),
                    fs: Some(fs.into()),
                    start: Some(start.into()),
                    size: Some(size.into()),
                    mountpoint: Some(mp.into()),
                    ..Default::default()
                });
        }
    }

    fn assert_whole_disk_erased(plan: &StoragePlan) {
        assert!(
            plan.devices.iter().all(|d| d.wipe),
            "auto/manual plans recreate the label, so they must report wipe"
        );
        let joined = partition_cmds_joined(&plan.partition_commands());
        assert!(joined.contains("wipefs -a /dev/sda"), "{joined}");
        assert!(joined.contains("parted -s /dev/sda mklabel"), "{joined}");
    }

    fn with_partition_fs(role: &str, fs: &str) -> crate::core::state::AppState {
        let mut state = make_manual_state();
        esp_root_specs(&mut state);
        let spec = state
            .disks_partitions
            .iter_mut()
            .find(|p| p.role.as_deref() == Some(role))
            .unwrap();
        spec.fs = Some(fs.into());
        state
    }

    #[test]
    fn manual_plan_rejects_a_filesystem_it_cannot_create() {
        // Earlier releases offered NTFS and formatted unknown names as ext4.
        let err = StoragePlanner::compile(&with_partition_fs("ROOT", "ntfs")).unwrap_err();
        assert!(
            err.iter().any(
                |e| e.message == "Unsupported filesystem \"ntfs\" for partition #2 on /dev/sda"
            ),
            "{err:?}"
        );
        assert_eq!(
            crate::core::storage::DeviceStack::mkfs_command("ntfs", "/dev/sda2"),
            None
        );
    }

    #[test]
    fn manual_plan_rejects_fat_as_root() {
        let err = StoragePlanner::compile(&with_partition_fs("ROOT", "fat32")).unwrap_err();
        assert!(
            err.iter().any(|e| e
                .message
                .contains("cannot use fat32: it needs a Linux filesystem")),
            "{err:?}"
        );
    }

    #[test]
    fn manual_plan_formats_every_offered_filesystem_as_itself() {
        for fs in ["btrfs", "ext2", "ext3", "ext4", "f2fs", "xfs"] {
            let plan = StoragePlanner::compile(&with_partition_fs("ROOT", fs))
                .unwrap_or_else(|e| panic!("{fs}: {e:?}"));
            let joined = partition_cmds_joined(&plan.partition_commands());
            assert!(joined.contains(&format!("mkfs.{fs} ")), "{fs}: {joined}");
            if fs != "ext4" {
                assert!(!joined.contains("mkfs.ext4"), "{fs}: {joined}");
            }
        }
    }

    fn messages(state: &crate::core::state::AppState) -> Vec<String> {
        match StoragePlanner::compile(state) {
            Ok(_) => vec![],
            Err(errors) => errors.into_iter().map(|e| e.message).collect(),
        }
    }

    #[test]
    fn manual_layout_on_uefi_needs_a_fat_esp() {
        let mut state = make_manual_state();
        esp_root_specs(&mut state);
        assert_eq!(messages(&state), Vec::<String>::new());

        state
            .disks_partitions
            .retain(|p| p.role.as_deref() != Some("BOOT"));
        let msgs = messages(&state);
        assert!(
            msgs.iter().any(|m| m.contains("boots with UEFI")),
            "{msgs:?}"
        );

        let msgs = messages(&with_partition_fs("BOOT", "ext4"));
        assert!(
            msgs.iter().any(|m| m.contains("only reads FAT")),
            "{msgs:?}"
        );
    }

    #[test]
    fn manual_layout_for_limine_on_bios_gpt_needs_a_bios_boot_partition() {
        // `limine bios-install` fails on GPT without one, after the disk was written.
        let mut state = make_manual_state();
        state.firmware_uefi_override = Some(false);
        state.bootloader_index = 3;
        esp_root_specs(&mut state);
        let msgs = messages(&state);
        assert!(
            msgs.iter()
                .any(|m| m.contains("Limine on a BIOS machine with a GPT disk needs a BIOS boot")),
            "{msgs:?}"
        );

        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BIOS_BOOT".into()),
                start: Some("1048576".into()),
                size: Some("1048576".into()),
                ..Default::default()
            });
        state.disks_partitions[0].start = Some("2097152".into());
        state.disks_partitions[1].start = Some("1075838976".into());
        assert_eq!(messages(&state), Vec::<String>::new());
    }

    #[test]
    fn manual_layout_for_grub_on_bios_gpt_needs_a_bios_boot_partition() {
        // Earlier releases accepted an ESP instead, and grub-install failed mid-install.
        let mut state = make_manual_state();
        state.firmware_uefi_override = Some(false);
        state.bootloader_index = 1;
        esp_root_specs(&mut state);
        let msgs = messages(&state);
        assert!(
            msgs.iter()
                .any(|m| m.contains("needs a BIOS boot partition")),
            "{msgs:?}"
        );

        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BIOS_BOOT".into()),
                start: Some("1048576".into()),
                size: Some("1048576".into()),
                ..Default::default()
            });
        state.disks_partitions[0].start = Some("2097152".into());
        state.disks_partitions[1].start = Some("1075838976".into());
        assert_eq!(messages(&state), Vec::<String>::new());

        state.disks_label = Some("msdos".into());
        let msgs = messages(&state);
        assert!(
            msgs.iter().any(|m| m.contains("only works on a GPT disk")),
            "{msgs:?}"
        );
        assert_eq!(msgs.len(), 1, "reported once: {msgs:?}");
        // parted has no bios_grub flag on msdos, so this holds for every bootloader.
        state.bootloader_index = 3;
        let msgs = messages(&state);
        assert!(
            msgs.iter().any(|m| m.contains("only works on a GPT disk")),
            "{msgs:?}"
        );
    }

    #[test]
    fn msdos_layout_holds_at_most_four_partitions() {
        let mut state = make_manual_state();
        state.disks_label = Some("msdos".into());
        let gib = 1024 * 1024 * 1024_u64;
        let spec = |role: &str, fs: &str, i: u64, mp: &str| crate::core::types::DiskPartitionSpec {
            name: Some("/dev/sda".into()),
            role: Some(role.into()),
            fs: Some(fs.into()),
            start: Some((1024 * 1024 + i * gib).to_string()),
            size: Some(gib.to_string()),
            mountpoint: Some(mp.into()),
            ..Default::default()
        };
        state.disks_partitions = vec![
            spec("BOOT", "fat32", 0, "/boot"),
            spec("ROOT", "ext4", 1, "/"),
            spec("OTHER", "ext4", 2, "/srv"),
            spec("OTHER", "ext4", 3, "/opt"),
        ];
        assert_eq!(messages(&state), Vec::<String>::new());
        state
            .disks_partitions
            .push(spec("OTHER", "ext4", 4, "/data"));
        let msgs = messages(&state);
        assert!(
            msgs.iter()
                .any(|m| m.contains("at most 4 partitions") && m.contains("has 5")),
            "{msgs:?}"
        );
        state.disks_label = Some("gpt".into());
        assert_eq!(messages(&state), Vec::<String>::new());
    }

    #[test]
    fn manual_layout_rejects_a_zero_size_partition() {
        let mut state = make_manual_state();
        esp_root_specs(&mut state);
        state.disks_partitions[0].size = Some("0".into());
        let msgs = messages(&state);
        assert!(
            msgs.iter()
                .any(|m| m == "Partition 1: size must be greater than zero"),
            "{msgs:?}"
        );
    }

    #[test]
    fn manual_plan_erases_whole_disk_even_when_wipe_disabled() {
        let mut state = make_manual_state();
        state.disks_wipe = false;
        esp_root_specs(&mut state);
        let plan = StoragePlanner::compile(&state).expect("should compile");
        assert_whole_disk_erased(&plan);
    }

    #[test]
    fn auto_plan_erases_whole_disk_even_when_wipe_disabled() {
        let mut state = crate::core::state::AppState::new(true);
        state.disks_mode_index = 0;
        state.disks_selected_device = Some("/dev/sda".into());
        state.disks_wipe = false;
        let plan = StoragePlanner::compile(&state).expect("should compile");
        assert_whole_disk_erased(&plan);
    }

    #[test]
    fn test_manual_rejects_empty_partitions() {
        let state = make_manual_state();
        let err = StoragePlanner::compile(&state).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message.contains("No partitions defined"))
        );
    }

    #[test]
    fn test_manual_rejects_missing_role() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: None,
                fs: Some("ext4".into()),
                start: Some("1048576".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                ..Default::default()
            });

        let err = StoragePlanner::compile(&state).unwrap_err();
        assert!(err.iter().any(|e| e.message.contains("missing role")));
    }

    #[test]
    fn test_manual_rejects_overlapping_byte_ranges() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BOOT".into()),
                fs: Some("fat32".into()),
                start: Some("1048576".into()),
                size: Some("1073741824".into()),
                mountpoint: Some("/boot".into()),
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("ext4".into()),
                // Overlaps ESP (starts before ESP byte end 1074790400)
                start: Some("1073741824".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                ..Default::default()
            });

        let err = StoragePlanner::compile(&state).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message.contains("overlap") || e.message.contains("before byte")),
            "{err:?}"
        );
    }

    #[test]
    fn test_manual_rejects_partition_after_100pct() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("ext4".into()),
                start: Some("1048576".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("OTHER".into()),
                fs: Some("ext4".into()),
                start: Some("1073741824".into()),
                size: Some("1048576".into()),
                mountpoint: Some("/home".into()),
                ..Default::default()
            });

        let err = StoragePlanner::compile(&state).unwrap_err();
        assert!(err.iter().any(|e| e.message.contains("100%")), "{err:?}");
    }

    #[test]
    fn test_manual_absolute_mib_end_passthrough() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BOOT".into()),
                fs: Some("fat32".into()),
                start: Some("1048576".into()),
                size: Some("1073741824".into()),
                mountpoint: Some("/boot".into()),
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("ext4".into()),
                start: Some("1074790400".into()),
                size: Some("5120MiB".into()),
                mountpoint: Some("/".into()),
                ..Default::default()
            });

        let plan = StoragePlanner::compile(&state).expect("compile");
        let root = plan.devices[0]
            .partitions
            .iter()
            .find(|p| p.role == PartitionRole::Root)
            .expect("root");
        assert_eq!(root.end, "5120MiB");
    }

    #[test]
    fn test_manual_rejects_missing_start() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("ext4".into()),
                start: None,
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                ..Default::default()
            });

        let err = StoragePlanner::compile(&state).unwrap_err();
        assert!(err.iter().any(|e| e.message.contains("missing start")));
    }

    #[test]
    fn test_manual_rejects_missing_mountpoint() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("ext4".into()),
                start: Some("1048576".into()),
                size: Some("100%".into()),
                mountpoint: None,
                ..Default::default()
            });

        let err = StoragePlanner::compile(&state).unwrap_err();
        assert!(err.iter().any(|e| e.message.contains("missing mountpoint")));
    }

    #[test]
    fn test_manual_swap_no_mountpoint_ok() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BOOT".into()),
                fs: Some("fat32".into()),
                start: Some("1048576".into()),
                size: Some("1073741824".into()),
                mountpoint: Some("/boot".into()),
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("SWAP".into()),
                fs: Some("linux-swap".into()),
                start: Some("1074790400".into()),
                size: Some("4294967296".into()),
                mountpoint: None,
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("btrfs".into()),
                start: Some("5369757696".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                ..Default::default()
            });

        let plan = StoragePlanner::compile(&state).expect("swap without mountpoint should be fine");
        assert!(plan.mounts.iter().any(|m| m.is_swap));
    }

    // ── Btrfs subvolume tests ──

    #[test]
    fn test_btrfs_flat_unchanged() {
        let mut state = crate::core::state::AppState::new(true);
        state.disks_selected_device = Some("/dev/sda".into());
        state.btrfs_subvolume_preset = 0; // Flat
        state.swap_enabled = true;

        let plan = StoragePlanner::compile(&state).expect("flat should compile");
        let root_part = plan.devices[0]
            .partitions
            .iter()
            .find(|p| p.role == PartitionRole::Root)
            .unwrap();
        assert!(root_part.subvolumes.is_empty());

        let root_mount = plan.mounts.iter().find(|m| m.target == "/mnt").unwrap();
        assert!(root_mount.subvolume.is_none());
        assert!(root_mount.options.is_empty());

        let cmds = plan.partition_commands();
        let joined = partition_cmds_joined(&cmds);
        assert!(!joined.contains("btrfs subvolume create"), "{joined}");
    }

    #[test]
    fn test_btrfs_standard_subvolumes() {
        let mut state = crate::core::state::AppState::new(true);
        state.disks_selected_device = Some("/dev/sda".into());
        state.btrfs_subvolume_preset = 1; // Standard
        state.swap_enabled = true;

        let plan = StoragePlanner::compile(&state).expect("standard should compile");
        let root_part = plan.devices[0]
            .partitions
            .iter()
            .find(|p| p.role == PartitionRole::Root)
            .unwrap();
        assert_eq!(root_part.subvolumes.len(), 3);
        let names: Vec<&str> = root_part
            .subvolumes
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert!(names.contains(&"@"));
        assert!(names.contains(&"@home"));
        assert!(names.contains(&"@snapshots"));

        // Partition commands should contain subvolume creation
        let part_cmds = plan.partition_commands();
        let joined = partition_cmds_joined(&part_cmds);
        assert!(
            joined.contains("btrfs subvolume create /mnt/@\n"),
            "{joined}"
        );
        assert!(
            joined.contains("btrfs subvolume create /mnt/@home"),
            "{joined}"
        );
        assert!(
            joined.contains("btrfs subvolume create /mnt/@snapshots"),
            "{joined}"
        );
        assert!(joined.contains("umount /mnt"), "{joined}");

        // Mount commands should contain subvol= options
        let mount_cmds = plan.mount_commands();
        let mjoined = mount_cmds.join("\n");
        assert!(mjoined.contains("subvol=@"), "{mjoined}");
        assert!(mjoined.contains("subvol=@home"), "{mjoined}");
        assert!(mjoined.contains("subvol=@snapshots"), "{mjoined}");
        assert!(mjoined.contains("compress=zstd"), "{mjoined}");
        assert!(mjoined.contains("noatime"), "{mjoined}");

        // Mount order: root first, then /.snapshots, /home
        let non_swap_mounts: Vec<&PlannedMount> =
            plan.mounts.iter().filter(|m| !m.is_swap).collect();
        assert_eq!(non_swap_mounts[0].target, "/mnt");
        assert_eq!(non_swap_mounts[0].subvolume.as_deref(), Some("@"));
    }

    #[test]
    fn test_btrfs_extended_subvolumes() {
        let mut state = crate::core::state::AppState::new(true);
        state.disks_selected_device = Some("/dev/sda".into());
        state.btrfs_subvolume_preset = 2; // Extended
        state.swap_enabled = false;

        let plan = StoragePlanner::compile(&state).expect("extended should compile");
        let root_part = plan.devices[0]
            .partitions
            .iter()
            .find(|p| p.role == PartitionRole::Root)
            .unwrap();
        assert_eq!(root_part.subvolumes.len(), 4);
        let names: Vec<&str> = root_part
            .subvolumes
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert!(names.contains(&"@var_log"));

        let mount_cmds = plan.mount_commands();
        let mjoined = mount_cmds.join("\n");
        assert!(mjoined.contains("subvol=@var_log"), "{mjoined}");
        assert!(mjoined.contains("/mnt/var/log"), "{mjoined}");
    }

    #[test]
    fn test_btrfs_standard_with_luks() {
        let mut state = crate::core::state::AppState::new(true);
        state.disks_selected_device = Some("/dev/sda".into());
        state.btrfs_subvolume_preset = 1; // Standard
        state.swap_enabled = true;
        state.disk_encryption_type_index = 1; // LUKS
        state.disk_encryption_password = "test-pass".into();
        state.disk_encryption_password_confirm = "test-pass".into();

        let plan = StoragePlanner::compile(&state).expect("standard+luks should compile");
        assert!(plan.has_encryption());

        let part_cmds = plan.partition_commands();
        let joined = partition_cmds_joined(&part_cmds);
        // Should mount the mapper device for subvolume creation
        assert!(
            joined.contains("mount /dev/mapper/cryptroot /mnt"),
            "{joined}"
        );
        assert!(joined.contains("btrfs subvolume create /mnt/@"), "{joined}");

        let mount_cmds = plan.mount_commands();
        let mjoined = mount_cmds.join("\n");
        assert!(mjoined.contains("subvol=@"), "{mjoined}");
        // Root mount source is the mapper
        let root_mount = plan.mounts.iter().find(|m| m.target == "/mnt").unwrap();
        assert_eq!(root_mount.source, "/dev/mapper/cryptroot");
    }

    #[test]
    fn test_btrfs_fstab_checks_subvolume_mounts() {
        let mut state = crate::core::state::AppState::new(true);
        state.disks_selected_device = Some("/dev/sda".into());
        state.btrfs_subvolume_preset = 1; // Standard
        state.swap_enabled = false;

        let plan = StoragePlanner::compile(&state).expect("should compile");
        let fstab_cmds = plan.fstab_check_commands();
        let joined = fstab_cmds.join("\n");

        // Should check each subvolume mountpoint
        assert!(joined.contains("--mountpoint \'/mnt\' "), "{joined}");
        assert!(joined.contains("--mountpoint \'/mnt/home\' "), "{joined}");
        assert!(
            joined.contains("--mountpoint \'/mnt/.snapshots\' "),
            "{joined}"
        );
        assert!(joined.contains("genfstab"), "{joined}");
    }

    #[test]
    fn test_manual_mount_options_propagate() {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BOOT".into()),
                fs: Some("fat32".into()),
                start: Some("1048576".into()),
                size: Some("1073741824".into()),
                mountpoint: Some("/boot".into()),
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("btrfs".into()),
                start: Some("1074790400".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                mount_options: Some("compress=zstd,noatime".into()),
                ..Default::default()
            });

        let plan = StoragePlanner::compile(&state).expect("should compile");
        let root_mount = plan.mounts.iter().find(|m| m.target == "/mnt").unwrap();
        assert_eq!(root_mount.options, vec!["compress=zstd", "noatime"]);

        let mount_cmds = plan.mount_commands();
        let joined = mount_cmds.join("\n");
        assert!(joined.contains("compress=zstd,noatime"), "{joined}");
    }

    // ── Pre-mounted mode tests ──

    fn make_pre_mounted_plan(mounts: Vec<PlannedMount>) -> StoragePlan {
        StoragePlan {
            devices: vec![],
            mounts,
            mode: StorageMode::PreMounted,
            existing_luks: Vec::new(),
            stacks: vec![],
        }
    }

    fn btrfs_root_with_subvolume(subvol: Option<&str>) -> PlannedMount {
        PlannedMount {
            source: "/dev/sda2".into(),
            target: "/mnt".into(),
            fstype: "btrfs".into(),
            options: vec![],
            is_swap: false,
            subvolume: subvol.map(str::to_string),
        }
    }

    #[test]
    fn root_subvolume_from_automatic_presets() {
        for (preset, expected) in [(0, None), (1, Some("@")), (2, Some("@"))] {
            let mut state = AppState::new(true);
            state.disks_selected_device = Some("/dev/sda".into());
            state.btrfs_subvolume_preset = preset;
            let plan = StoragePlanner::compile(&state).expect("compile");
            assert_eq!(
                plan.root_subvolume(),
                Ok(expected.map(str::to_string)),
                "preset={preset}"
            );
        }
    }

    #[test]
    fn root_subvolume_normalises_findmnt_names() {
        let cases = [
            (Some("/@"), Some("@")),
            (Some("@"), Some("@")),
            (Some("/@root/sub"), Some("@root/sub")),
            (Some("/"), None),
            (None, None),
        ];
        for (raw, expected) in cases {
            let plan = make_pre_mounted_plan(vec![btrfs_root_with_subvolume(raw)]);
            assert_eq!(
                plan.root_subvolume(),
                Ok(expected.map(str::to_string)),
                "raw={raw:?}"
            );
            assert!(plan.validate().is_empty(), "raw={raw:?}");
        }
    }

    #[test]
    fn root_subvolume_rejects_shell_unsafe_names() {
        for raw in ["@ x", "@;reboot", "@$(id)", "@'", "@\"", "@`id`", "@\\"] {
            let plan = make_pre_mounted_plan(vec![btrfs_root_with_subvolume(Some(raw))]);
            assert!(plan.root_subvolume().is_err(), "raw={raw:?}");
            assert_eq!(plan.validate().len(), 1, "raw={raw:?}");
        }
    }

    #[test]
    fn test_pre_mounted_no_partition_commands() {
        let plan = make_pre_mounted_plan(vec![PlannedMount {
            source: "/dev/sda2".into(),
            target: "/mnt".into(),
            fstype: "btrfs".into(),
            options: vec![],
            is_swap: false,
            subvolume: None,
        }]);
        let cmds = plan.partition_commands();
        assert!(
            cmds.is_empty(),
            "pre-mounted should produce no partition commands"
        );
    }

    #[test]
    fn test_pre_mounted_no_mount_commands() {
        let plan = make_pre_mounted_plan(vec![PlannedMount {
            source: "/dev/sda2".into(),
            target: "/mnt".into(),
            fstype: "btrfs".into(),
            options: vec![],
            is_swap: false,
            subvolume: None,
        }]);
        let cmds = plan.mount_commands();
        assert!(
            cmds.is_empty(),
            "pre-mounted should produce no mount commands"
        );
    }

    #[test]
    fn test_pre_mounted_fstab_mountpoint_checks() {
        let plan = make_pre_mounted_plan(vec![
            PlannedMount {
                source: "/dev/sda2".into(),
                target: "/mnt".into(),
                fstype: "btrfs".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            },
            PlannedMount {
                source: "/dev/sda1".into(),
                target: "/mnt/boot".into(),
                fstype: "vfat".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            },
        ]);
        let cmds = plan.fstab_check_commands();
        let joined = cmds.join("\n");

        // Should check mountpoints
        assert!(joined.contains("--mountpoint \'/mnt\' "), "{joined}");
        assert!(joined.contains("--mountpoint \'/mnt/boot\' "), "{joined}");
        // Should NOT contain blkid checks (pre-mounted skips format verification)
        assert!(!joined.contains("blkid"), "{joined}");
        // Should still generate fstab
        assert!(joined.contains("genfstab -U /mnt"), "{joined}");
    }

    #[test]
    fn test_pre_mounted_fstab_with_swap() {
        let plan = make_pre_mounted_plan(vec![
            PlannedMount {
                source: "/dev/sda2".into(),
                target: "/mnt".into(),
                fstype: "ext4".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            },
            PlannedMount {
                source: "/dev/sda3".into(),
                target: String::new(),
                fstype: "swap".into(),
                options: vec![],
                is_swap: true,
                subvolume: None,
            },
        ]);
        let cmds = plan.fstab_check_commands();
        let joined = cmds.join("\n");

        assert!(joined.contains("--mountpoint \'/mnt\' "), "{joined}");
        assert!(
            joined.contains("swap on '/dev/sda3' is not active"),
            "{joined}"
        );
        assert!(joined.contains("genfstab"), "{joined}");
    }

    #[test]
    fn test_pre_mounted_validation_missing_root() {
        let plan = make_pre_mounted_plan(vec![PlannedMount {
            source: "/dev/sda1".into(),
            target: "/mnt/boot".into(),
            fstype: "vfat".into(),
            options: vec![],
            is_swap: false,
            subvolume: None,
        }]);
        let errors = plan.validate();
        assert!(!errors.is_empty());
        assert!(errors.iter().any(|e| e.message.contains("/mnt")));
    }

    #[test]
    fn test_pre_mounted_validation_root_ok() {
        let plan = make_pre_mounted_plan(vec![PlannedMount {
            source: "/dev/sda2".into(),
            target: "/mnt".into(),
            fstype: "ext4".into(),
            options: vec![],
            is_swap: false,
            subvolume: None,
        }]);
        let errors = plan.validate();
        assert!(
            errors.is_empty(),
            "plan with /mnt root should validate: {:?}",
            errors
        );
    }

    #[test]
    fn test_pre_mounted_with_subvolumes() {
        let plan = make_pre_mounted_plan(vec![
            PlannedMount {
                source: "/dev/sda2".into(),
                target: "/mnt".into(),
                fstype: "btrfs".into(),
                options: vec!["subvol=@".into(), "compress=zstd".into()],
                is_swap: false,
                subvolume: Some("@".into()),
            },
            PlannedMount {
                source: "/dev/sda2".into(),
                target: "/mnt/home".into(),
                fstype: "btrfs".into(),
                options: vec!["subvol=@home".into(), "compress=zstd".into()],
                is_swap: false,
                subvolume: Some("@home".into()),
            },
            PlannedMount {
                source: "/dev/sda1".into(),
                target: "/mnt/boot".into(),
                fstype: "vfat".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            },
        ]);
        let errors = plan.validate();
        assert!(
            errors.is_empty(),
            "subvolume plan should validate: {:?}",
            errors
        );

        let fstab_cmds = plan.fstab_check_commands();
        let joined = fstab_cmds.join("\n");
        assert!(joined.contains("--mountpoint \'/mnt\' "), "{joined}");
        assert!(joined.contains("--mountpoint \'/mnt/home\' "), "{joined}");
        assert!(joined.contains("--mountpoint \'/mnt/boot\' "), "{joined}");
        assert!(joined.contains("genfstab"), "{joined}");
    }

    #[test]
    fn test_pre_mounted_accessors() {
        let plan = make_pre_mounted_plan(vec![
            PlannedMount {
                source: "/dev/sda2".into(),
                target: "/mnt".into(),
                fstype: "btrfs".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            },
            PlannedMount {
                source: "/dev/sda1".into(),
                target: "/mnt/boot".into(),
                fstype: "vfat".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            },
        ]);

        assert_eq!(plan.root_device_path(), Some("/dev/sda2".into()));
        assert_eq!(plan.esp_device_path(), Some("/dev/sda1".into()));
        assert!(!plan.has_encryption());
        assert_eq!(plan.mode, StorageMode::PreMounted);
    }

    // ── Device stack / LVM / RAID extensibility tests (Phase 6) ──

    #[test]
    fn test_device_stack_luks_final_path() {
        let stack = DeviceStack {
            base: "/dev/sda3".into(),
            layers: vec![VolumeLayer::Luks(EncryptionSpec {
                method: EncryptionMethod::Luks2,
                mapper_name: "cryptroot".into(),
                passphrase: "test-pass".into(),
            })],
            filesystem: Some(FilesystemSpec {
                fstype: "btrfs".into(),
                mkfs_options: vec![],
            }),
        };
        assert_eq!(stack.final_device_path(), "/dev/mapper/cryptroot");
    }

    #[test]
    fn test_device_stack_lvm_final_path() {
        let stack = DeviceStack {
            base: "/dev/sda3".into(),
            layers: vec![VolumeLayer::Lvm(LvmSpec {
                vg_name: "vg0".into(),
                lv_name: "root".into(),
                size: "100%FREE".into(),
            })],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };
        assert_eq!(stack.final_device_path(), "/dev/vg0/root");
    }

    #[test]
    fn test_device_stack_raid_final_path() {
        let stack = DeviceStack {
            base: "/dev/sda1".into(),
            layers: vec![VolumeLayer::Raid(RaidSpec {
                level: "1".into(),
                members: vec!["/dev/sda1".into(), "/dev/sdb1".into()],
                name: "md0".into(),
            })],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };
        assert_eq!(stack.final_device_path(), "/dev/md/md0");
    }

    #[test]
    fn test_device_stack_luks_on_lvm() {
        // partition → LVM → LUKS → filesystem
        let stack = DeviceStack {
            base: "/dev/sda3".into(),
            layers: vec![
                VolumeLayer::Lvm(LvmSpec {
                    vg_name: "vg0".into(),
                    lv_name: "cryptlv".into(),
                    size: "100%FREE".into(),
                }),
                VolumeLayer::Luks(EncryptionSpec {
                    method: EncryptionMethod::Luks2,
                    mapper_name: "cryptroot".into(),
                    passphrase: "test-pass".into(),
                }),
            ],
            filesystem: Some(FilesystemSpec {
                fstype: "btrfs".into(),
                mkfs_options: vec![],
            }),
        };
        assert_eq!(stack.final_device_path(), "/dev/mapper/cryptroot");
    }

    #[test]
    fn test_device_stack_lvm_on_luks() {
        // partition → LUKS → LVM → filesystem (the canonical LVM-on-LUKS layout)
        let stack = DeviceStack {
            base: "/dev/nvme0n1p3".into(),
            layers: vec![
                VolumeLayer::Luks(EncryptionSpec {
                    method: EncryptionMethod::Luks2,
                    mapper_name: "cryptlvm".into(),
                    passphrase: "test-pass".into(),
                }),
                VolumeLayer::Lvm(LvmSpec {
                    vg_name: "vg_system".into(),
                    lv_name: "lv_root".into(),
                    size: "50GiB".into(),
                }),
            ],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };
        assert_eq!(stack.final_device_path(), "/dev/vg_system/lv_root");
    }

    #[test]
    fn test_lvm_on_luks_full_plan() {
        // Verify the model can represent a complete LVM-on-LUKS install layout:
        //   /dev/sda1 → ESP (fat32) → /boot
        //   /dev/sda2 → LUKS → LVM VG → lv_root (ext4) → /
        //   /dev/sda2 → LUKS → LVM VG → lv_home (ext4) → /home
        //   /dev/sda2 → LUKS → LVM VG → lv_swap (swap)
        let root_stack = DeviceStack {
            base: "/dev/sda2".into(),
            layers: vec![
                VolumeLayer::Luks(EncryptionSpec {
                    method: EncryptionMethod::Luks2,
                    mapper_name: "cryptlvm".into(),
                    passphrase: "test-pass".into(),
                }),
                VolumeLayer::Lvm(LvmSpec {
                    vg_name: "vg0".into(),
                    lv_name: "lv_root".into(),
                    size: "50GiB".into(),
                }),
            ],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };
        let home_stack = DeviceStack {
            base: "/dev/sda2".into(),
            layers: vec![
                VolumeLayer::Luks(EncryptionSpec {
                    method: EncryptionMethod::Luks2,
                    mapper_name: "cryptlvm".into(),
                    passphrase: "test-pass".into(),
                }),
                VolumeLayer::Lvm(LvmSpec {
                    vg_name: "vg0".into(),
                    lv_name: "lv_home".into(),
                    size: "100%FREE".into(),
                }),
            ],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };
        let swap_stack = DeviceStack {
            base: "/dev/sda2".into(),
            layers: vec![
                VolumeLayer::Luks(EncryptionSpec {
                    method: EncryptionMethod::Luks2,
                    mapper_name: "cryptlvm".into(),
                    passphrase: "test-pass".into(),
                }),
                VolumeLayer::Lvm(LvmSpec {
                    vg_name: "vg0".into(),
                    lv_name: "lv_swap".into(),
                    size: "8GiB".into(),
                }),
            ],
            filesystem: Some(FilesystemSpec {
                fstype: "linux-swap".into(),
                mkfs_options: vec![],
            }),
        };

        assert_eq!(root_stack.final_device_path(), "/dev/vg0/lv_root");
        assert_eq!(home_stack.final_device_path(), "/dev/vg0/lv_home");
        assert_eq!(swap_stack.final_device_path(), "/dev/vg0/lv_swap");

        // Build the full plan
        let plan = StoragePlan {
            devices: vec![PlannedDevice {
                path: "/dev/sda".into(),
                label: DiskLabel::Gpt,
                wipe: true,
                partitions: vec![
                    PlannedPartition {
                        number: 1,
                        role: PartitionRole::Esp,
                        start: "1MiB".into(),
                        end: "1025MiB".into(),
                        filesystem: FilesystemSpec {
                            fstype: "fat32".into(),
                            mkfs_options: vec![],
                        },
                        flags: vec![PartitionFlag::Esp],
                        encryption: None,
                        subvolumes: vec![],
                    },
                    PlannedPartition {
                        number: 2,
                        role: PartitionRole::Root,
                        start: "1025MiB".into(),
                        end: "100%".into(),
                        filesystem: FilesystemSpec {
                            fstype: "ext4".into(),
                            mkfs_options: vec![],
                        },
                        flags: vec![],
                        encryption: Some(EncryptionSpec {
                            method: EncryptionMethod::Luks2,
                            mapper_name: "cryptlvm".into(),
                            passphrase: "test-pass".into(),
                        }),
                        subvolumes: vec![],
                    },
                ],
            }],
            mounts: vec![
                PlannedMount {
                    source: "/dev/vg0/lv_root".into(),
                    target: "/mnt".into(),
                    fstype: "ext4".into(),
                    options: vec![],
                    is_swap: false,
                    subvolume: None,
                },
                PlannedMount {
                    source: "/dev/sda1".into(),
                    target: "/mnt/boot".into(),
                    fstype: "vfat".into(),
                    options: vec![],
                    is_swap: false,
                    subvolume: None,
                },
                PlannedMount {
                    source: "/dev/vg0/lv_home".into(),
                    target: "/mnt/home".into(),
                    fstype: "ext4".into(),
                    options: vec![],
                    is_swap: false,
                    subvolume: None,
                },
                PlannedMount {
                    source: "/dev/vg0/lv_swap".into(),
                    target: String::new(),
                    fstype: "swap".into(),
                    options: vec![],
                    is_swap: true,
                    subvolume: None,
                },
            ],
            mode: StorageMode::Manual,
            existing_luks: Vec::new(),
            stacks: vec![root_stack, home_stack, swap_stack],
        };

        // The plan should hold together without panics
        assert_eq!(plan.stacks.len(), 3);
        assert_eq!(plan.root_device_path(), Some("/dev/vg0/lv_root".into()));
        assert_eq!(plan.esp_device_path(), Some("/dev/sda1".into()));
        assert!(plan.has_encryption());

        // Stacks now generate real setup commands
        let root_cmds = plan.stacks[0].setup_commands();
        assert!(
            root_cmds
                .iter()
                .any(|c| c.for_log().contains("cryptsetup luksFormat"))
        );
        assert!(root_cmds.iter().any(|c| c.for_log().contains("pvcreate")));
        assert!(root_cmds.iter().any(|c| c.for_log().contains("vgcreate")));
        assert!(root_cmds.iter().any(|c| c.for_log().contains("lvcreate")));
        assert!(root_cmds.iter().any(|c| c.for_log().contains("mkfs.ext4")));

        // Existing partition_commands still work for the ESP + LUKS partition
        let cmds = plan.partition_commands();
        let joined = partition_cmds_joined(&cmds);
        assert!(joined.contains("mkfs.fat -F 32"), "{joined}");
        assert!(joined.contains("cryptsetup luksFormat"), "{joined}");
        assert!(joined.contains("cryptsetup open"), "{joined}");
    }

    #[test]
    fn test_raid1_plan_model() {
        // Verify the model can represent a RAID-1 mirror:
        //   /dev/sda1 + /dev/sdb1 → md0 (RAID1) → ext4 → /
        let raid_stack = DeviceStack {
            base: "/dev/sda1".into(),
            layers: vec![VolumeLayer::Raid(RaidSpec {
                level: "1".into(),
                members: vec!["/dev/sda1".into(), "/dev/sdb1".into()],
                name: "md0".into(),
            })],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };

        assert_eq!(raid_stack.final_device_path(), "/dev/md/md0");

        let plan = StoragePlan {
            devices: vec![
                PlannedDevice {
                    path: "/dev/sda".into(),
                    label: DiskLabel::Gpt,
                    wipe: true,
                    partitions: vec![PlannedPartition {
                        number: 1,
                        role: PartitionRole::Root,
                        start: "1MiB".into(),
                        end: "100%".into(),
                        filesystem: FilesystemSpec {
                            fstype: "ext4".into(),
                            mkfs_options: vec![],
                        },
                        flags: vec![],
                        encryption: None,
                        subvolumes: vec![],
                    }],
                },
                PlannedDevice {
                    path: "/dev/sdb".into(),
                    label: DiskLabel::Gpt,
                    wipe: true,
                    partitions: vec![PlannedPartition {
                        number: 1,
                        role: PartitionRole::Root,
                        start: "1MiB".into(),
                        end: "100%".into(),
                        filesystem: FilesystemSpec {
                            fstype: "ext4".into(),
                            mkfs_options: vec![],
                        },
                        flags: vec![],
                        encryption: None,
                        subvolumes: vec![],
                    }],
                },
            ],
            mounts: vec![PlannedMount {
                source: "/dev/md/md0".into(),
                target: "/mnt".into(),
                fstype: "ext4".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            }],
            mode: StorageMode::Manual,
            existing_luks: Vec::new(),
            stacks: vec![raid_stack],
        };

        assert_eq!(plan.stacks.len(), 1);
        assert_eq!(plan.root_device_path(), Some("/dev/md/md0".into()));

        let raid_cmds = plan.stacks[0].setup_commands();
        assert!(
            raid_cmds
                .iter()
                .any(|c| c.for_log().contains("mdadm --create"))
        );
        assert!(raid_cmds.iter().any(|c| c.for_log().contains("--level=1")));
        assert!(
            raid_cmds
                .iter()
                .any(|c| c.for_log().contains("--raid-devices=2"))
        );
        assert!(raid_cmds.iter().any(|c| c.for_log().contains("mkfs.ext4")));

        if let VolumeLayer::Raid(ref raid) = plan.stacks[0].layers[0] {
            assert_eq!(raid.level, "1");
            assert_eq!(raid.members.len(), 2);
        } else {
            panic!("expected Raid layer");
        }
    }

    #[test]
    fn test_device_stack_no_layers() {
        let stack = DeviceStack {
            base: "/dev/sda1".into(),
            layers: vec![],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };
        assert_eq!(stack.final_device_path(), "/dev/sda1");
    }

    #[test]
    fn test_existing_plans_have_empty_stacks() {
        let plan = compile_auto_uefi(true, false);
        assert!(plan.stacks.is_empty());

        let plan2 = compile_auto_bios(true, true);
        assert!(plan2.stacks.is_empty());

        let pre = make_pre_mounted_plan(vec![PlannedMount {
            source: "/dev/sda2".into(),
            target: "/mnt".into(),
            fstype: "ext4".into(),
            options: vec![],
            is_swap: false,
            subvolume: None,
        }]);
        assert!(pre.stacks.is_empty());
    }

    // ── setup_commands() tests ──

    #[test]
    fn test_setup_commands_luks_only() {
        let stack = DeviceStack {
            base: "/dev/sda3".into(),
            layers: vec![VolumeLayer::Luks(EncryptionSpec {
                method: EncryptionMethod::Luks2,
                mapper_name: "cryptroot".into(),
                passphrase: "test-pass".into(),
            })],
            filesystem: Some(FilesystemSpec {
                fstype: "btrfs".into(),
                mkfs_options: vec![],
            }),
        };
        let cmds = stack.setup_commands();
        assert_eq!(
            cmds[0].for_log(),
            "modprobe -q dm_crypt 2>/dev/null || modprobe -q dm-crypt 2>/dev/null || true"
        );
        assert_structured_luks_format(&cmds[1], "/dev/sda3");
        assert_eq!(cmds[2].for_log(), "udevadm settle");
        assert_structured_luks_open(&cmds[3], "/dev/sda3", "cryptroot");
        assert_eq!(cmds[4].for_log(), "mkfs.btrfs -f /dev/mapper/cryptroot");
        assert_eq!(cmds.len(), 5);
    }

    #[test]
    fn test_setup_commands_lvm_only() {
        let stack = DeviceStack {
            base: "/dev/sda2".into(),
            layers: vec![VolumeLayer::Lvm(LvmSpec {
                vg_name: "vg0".into(),
                lv_name: "lv_root".into(),
                size: "50GiB".into(),
            })],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };
        let cmds = stack.setup_commands();
        assert_eq!(cmds[0].for_log(), "pvcreate /dev/sda2");
        assert_eq!(cmds[1].for_log(), "vgcreate vg0 /dev/sda2");
        assert_eq!(cmds[2].for_log(), "lvcreate -L 50GiB vg0 -n lv_root");
        assert_eq!(cmds[3].for_log(), "mkfs.ext4 -F /dev/vg0/lv_root");
        assert_eq!(cmds.len(), 4);
    }

    #[test]
    fn test_setup_commands_lvm_percent_size() {
        let stack = DeviceStack {
            base: "/dev/sda2".into(),
            layers: vec![VolumeLayer::Lvm(LvmSpec {
                vg_name: "vg0".into(),
                lv_name: "lv_root".into(),
                size: "100%FREE".into(),
            })],
            filesystem: None,
        };
        let cmds = stack.setup_commands();
        assert!(
            cmds[2].for_log().contains("-l 100%FREE"),
            "{}",
            cmds[2].for_log()
        );
    }

    #[test]
    fn test_setup_commands_raid() {
        let stack = DeviceStack {
            base: "/dev/sda1".into(),
            layers: vec![VolumeLayer::Raid(RaidSpec {
                level: "1".into(),
                members: vec!["/dev/sda1".into(), "/dev/sdb1".into()],
                name: "md0".into(),
            })],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };
        let cmds = stack.setup_commands();
        assert_eq!(
            cmds[0].for_log(),
            "mdadm --create /dev/md/md0 --level=1 --raid-devices=2 /dev/sda1 /dev/sdb1"
        );
        assert_eq!(cmds[1].for_log(), "mkfs.ext4 -F /dev/md/md0");
        assert_eq!(cmds.len(), 2);
    }

    #[test]
    fn test_setup_commands_lvm_on_luks() {
        let stack = DeviceStack {
            base: "/dev/nvme0n1p3".into(),
            layers: vec![
                VolumeLayer::Luks(EncryptionSpec {
                    method: EncryptionMethod::Luks2,
                    mapper_name: "cryptlvm".into(),
                    passphrase: "test-pass".into(),
                }),
                VolumeLayer::Lvm(LvmSpec {
                    vg_name: "vg_system".into(),
                    lv_name: "lv_root".into(),
                    size: "50GiB".into(),
                }),
            ],
            filesystem: Some(FilesystemSpec {
                fstype: "ext4".into(),
                mkfs_options: vec![],
            }),
        };
        let cmds = stack.setup_commands();
        assert_eq!(
            cmds[0].for_log(),
            "modprobe -q dm_crypt 2>/dev/null || modprobe -q dm-crypt 2>/dev/null || true"
        );
        assert_structured_luks_format(&cmds[1], "/dev/nvme0n1p3");
        assert_eq!(cmds[2].for_log(), "udevadm settle");
        assert_structured_luks_open(&cmds[3], "/dev/nvme0n1p3", "cryptlvm");
        assert_eq!(cmds[4].for_log(), "pvcreate /dev/mapper/cryptlvm");
        assert_eq!(cmds[5].for_log(), "vgcreate vg_system /dev/mapper/cryptlvm");
        assert_eq!(cmds[6].for_log(), "lvcreate -L 50GiB vg_system -n lv_root");
        assert_eq!(cmds[7].for_log(), "mkfs.ext4 -F /dev/vg_system/lv_root");
        assert_eq!(cmds.len(), 8);
    }

    #[test]
    fn test_setup_commands_no_filesystem() {
        let stack = DeviceStack {
            base: "/dev/sda2".into(),
            layers: vec![VolumeLayer::Luks(EncryptionSpec {
                method: EncryptionMethod::Luks2,
                mapper_name: "crypt".into(),
                passphrase: "test-pass".into(),
            })],
            filesystem: None,
        };
        let cmds = stack.setup_commands();
        assert_eq!(cmds.len(), 4);
        assert!(!cmds.iter().any(|c| c.for_log().contains("mkfs")));
    }

    #[test]
    fn test_setup_commands_no_layers_with_fs() {
        let stack = DeviceStack {
            base: "/dev/sda1".into(),
            layers: vec![],
            filesystem: Some(FilesystemSpec {
                fstype: "xfs".into(),
                mkfs_options: vec![],
            }),
        };
        let cmds = stack.setup_commands();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].for_log(), "mkfs.xfs -f /dev/sda1");
    }

    #[test]
    fn test_stack_setup_commands_aggregates() {
        let plan = StoragePlan {
            devices: vec![],
            mounts: vec![PlannedMount {
                source: "/dev/vg0/lv_root".into(),
                target: "/mnt".into(),
                fstype: "ext4".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            }],
            mode: StorageMode::Manual,
            existing_luks: Vec::new(),
            stacks: vec![
                DeviceStack {
                    base: "/dev/sda2".into(),
                    layers: vec![VolumeLayer::Luks(EncryptionSpec {
                        method: EncryptionMethod::Luks2,
                        mapper_name: "crypt".into(),
                        passphrase: "test-pass".into(),
                    })],
                    filesystem: None,
                },
                DeviceStack {
                    base: "/dev/mapper/crypt".into(),
                    layers: vec![VolumeLayer::Lvm(LvmSpec {
                        vg_name: "vg0".into(),
                        lv_name: "lv_root".into(),
                        size: "100%FREE".into(),
                    })],
                    filesystem: Some(FilesystemSpec {
                        fstype: "ext4".into(),
                        mkfs_options: vec![],
                    }),
                },
            ],
        };
        let cmds = plan.stack_setup_commands();
        assert!(
            cmds.iter()
                .any(|c| c.for_log().contains("cryptsetup luksFormat"))
        );
        assert!(cmds.iter().any(|c| c.for_log().contains("pvcreate")));
        assert!(cmds.iter().any(|c| c.for_log().contains("lvcreate")));
        assert!(cmds.iter().any(|c| c.for_log().contains("mkfs.ext4")));
    }

    #[test]
    fn test_has_encryption_via_stacks() {
        let plan = StoragePlan {
            devices: vec![],
            mounts: vec![PlannedMount {
                source: "/dev/mapper/crypt".into(),
                target: "/mnt".into(),
                fstype: "ext4".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            }],
            mode: StorageMode::Manual,
            existing_luks: Vec::new(),
            stacks: vec![DeviceStack {
                base: "/dev/sda2".into(),
                layers: vec![VolumeLayer::Luks(EncryptionSpec {
                    method: EncryptionMethod::Luks2,
                    mapper_name: "crypt".into(),
                    passphrase: "test-pass".into(),
                })],
                filesystem: Some(FilesystemSpec {
                    fstype: "ext4".into(),
                    mkfs_options: vec![],
                }),
            }],
        };
        assert!(plan.has_encryption());
    }

    #[test]
    fn test_setup_commands_swap_via_lvm() {
        let stack = DeviceStack {
            base: "/dev/sda2".into(),
            layers: vec![VolumeLayer::Lvm(LvmSpec {
                vg_name: "vg0".into(),
                lv_name: "lv_swap".into(),
                size: "8GiB".into(),
            })],
            filesystem: Some(FilesystemSpec {
                fstype: "linux-swap".into(),
                mkfs_options: vec![],
            }),
        };
        let cmds = stack.setup_commands();
        assert!(cmds.last().unwrap().for_log().contains("mkswap"));
    }

    // ── F02: LUKS credentials must be present and confirmed ──

    fn luks_auto_state() -> crate::core::state::AppState {
        let mut state = crate::core::state::AppState::new(true);
        state.disks_selected_device = Some("/dev/sda".into());
        state.disk_encryption_type_index = 1;
        state
    }

    fn manual_luks_state() -> crate::core::state::AppState {
        let mut state = make_manual_state();
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("BOOT".into()),
                fs: Some("fat32".into()),
                start: Some("1048576".into()),
                size: Some("1073741824".into()),
                mountpoint: Some("/boot".into()),
                ..Default::default()
            });
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("btrfs".into()),
                start: Some("1074790400".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                encrypt: Some(true),
                ..Default::default()
            });
        state
    }

    fn assert_rejected_for_passphrase(state: &crate::core::state::AppState) {
        let errors = match StoragePlanner::compile(state) {
            Ok(_) => panic!("LUKS plan without a confirmed passphrase must not compile"),
            Err(e) => e,
        };
        assert!(
            errors
                .iter()
                .any(|e| e.message.to_lowercase().contains("passphrase")),
            "{errors:?}"
        );
    }

    /// Every cryptsetup step of every compiled plan must be a structured stdin variant;
    /// a `Shell` cryptsetup would run with null stdin after the disk was already wiped.
    fn assert_luks_steps_structured(plan: &StoragePlan, expected_pw: &str) {
        let mut cmds = plan.partition_commands();
        cmds.extend(plan.stack_setup_commands());
        let mut formats = 0;
        let mut opens = 0;
        for c in &cmds {
            match c {
                InstallCmd::Shell(s) => assert!(
                    !s.contains("cryptsetup luksFormat") && !s.contains("cryptsetup open"),
                    "interactive cryptsetup shell step: {s}"
                ),
                InstallCmd::CryptsetupLuksFormat { passphrase, .. } => {
                    assert_eq!(passphrase, expected_pw);
                    formats += 1;
                }
                InstallCmd::CryptsetupOpen { passphrase, .. } => {
                    assert_eq!(passphrase, expected_pw);
                    opens += 1;
                }
                InstallCmd::Chpasswd { .. } => panic!("storage plan must not set passwords"),
                InstallCmd::Labeled { label, .. } => panic!("unexpected labeled step {label}"),
            }
        }
        assert!(
            formats >= 1 && formats == opens,
            "{formats} formats, {opens} opens"
        );
    }

    #[test]
    fn luks_auto_without_passphrase_is_rejected() {
        let state = luks_auto_state();
        assert_rejected_for_passphrase(&state);
    }

    #[test]
    fn luks_auto_with_unconfirmed_passphrase_is_rejected() {
        let mut state = luks_auto_state();
        state.disk_encryption_password = "a".into();
        state.disk_encryption_password_confirm = "b".into();
        assert_rejected_for_passphrase(&state);

        state.disk_encryption_password_confirm.clear();
        assert_rejected_for_passphrase(&state);
    }

    #[test]
    fn encrypted_manual_partitions_below_early_mountpoints_are_refused() {
        let with_other_at = |mp: &str| {
            let mut state = manual_luks_state();
            state.disks_partitions[1].size = Some("21474836480".into());
            state
                .disks_partitions
                .push(crate::core::types::DiskPartitionSpec {
                    name: Some("/dev/sda".into()),
                    role: Some("OTHER".into()),
                    fs: Some("ext4".into()),
                    start: Some("22549626880".into()),
                    size: Some("1073741824".into()),
                    mountpoint: Some(mp.into()),
                    encrypt: Some(true),
                    ..Default::default()
                });
            state.disk_encryption_password = "pw".into();
            state.disk_encryption_password_confirm = "pw".into();
            state
        };
        for mp in ["/boot/grub", "/usr/lib"] {
            let errors = match StoragePlanner::compile(&with_other_at(mp)) {
                Ok(_) => panic!("an encrypted partition at {mp} must not compile"),
                Err(e) => e,
            };
            assert!(
                errors.iter().any(|e| e
                    .message
                    .contains(&format!("mounted at {mp} cannot be encrypted"))),
                "{mp}: {errors:?}"
            );
        }
        for mp in ["/bootstrap", "/usrdata"] {
            StoragePlanner::compile(&with_other_at(mp))
                .unwrap_or_else(|e| panic!("{mp} must stay encryptable: {e:?}"));
        }
    }

    #[test]
    fn luks_manual_without_passphrase_is_rejected() {
        let state = manual_luks_state();
        assert_rejected_for_passphrase(&state);
    }

    #[test]
    fn luks_rejection_still_reports_layout_errors() {
        let mut state = manual_luks_state();
        state
            .disks_partitions
            .retain(|p| p.role.as_deref() != Some("BOOT"));
        state.firmware_uefi_override = Some(true);
        let errors = StoragePlanner::compile(&state).unwrap_err();
        assert!(
            errors.iter().any(|e| e.message.contains("passphrase")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|e| !e.message.contains("passphrase")),
            "layout errors must not be hidden by the credential error: {errors:?}"
        );
    }

    #[test]
    fn non_encrypted_plan_ignores_empty_passphrase() {
        let mut state = crate::core::state::AppState::new(true);
        state.disks_selected_device = Some("/dev/sda".into());
        state.disk_encryption_password = "stale".into();
        StoragePlanner::compile(&state).expect("no LUKS selected, credentials irrelevant");
    }

    #[test]
    fn compiled_luks_plans_use_structured_stdin_commands() {
        for uefi in [true, false] {
            for swap in [true, false] {
                for preset in [0, 1, 2] {
                    let mut state = luks_auto_state();
                    state.firmware_uefi_override = Some(uefi);
                    state.swap_enabled = swap;
                    state.btrfs_subvolume_preset = preset;
                    state.disk_encryption_password = "pw with 'quote'".into();
                    state.disk_encryption_password_confirm = "pw with 'quote'".into();
                    let plan = StoragePlanner::compile(&state).unwrap_or_else(|e| {
                        panic!("uefi={uefi} swap={swap} preset={preset}: {e:?}")
                    });
                    assert_luks_steps_structured(&plan, "pw with 'quote'");
                }
            }
        }

        let mut state = manual_luks_state();
        state.firmware_uefi_override = Some(true);
        state.disk_encryption_password = "manual-pw".into();
        state.disk_encryption_password_confirm = "manual-pw".into();
        let plan = StoragePlanner::compile(&state).expect("manual luks should compile");
        assert_luks_steps_structured(&plan, "manual-pw");
    }

    // ── Best-effort layout: root filesystem choice ──

    fn auto_state(
        fs: AutoRootFilesystem,
        uefi: bool,
        swap: bool,
        luks: bool,
    ) -> crate::core::state::AppState {
        let mut state = crate::core::state::AppState::new(true);
        state.firmware_uefi_override = Some(uefi);
        // GRUB boots both firmware types, so the boot-layout check never gets in the way.
        state.bootloader_index = 1;
        state.disks_mode_index = 0;
        state.disks_selected_device = Some("/dev/vda".into());
        state.swap_enabled = swap;
        state.swap_size_mib = 4096;
        state.auto_root_filesystem = fs;
        if luks {
            state.disk_encryption_type_index = 1;
            state.disk_encryption_password = "pw".into();
            state.disk_encryption_password_confirm = "pw".into();
        }
        state
    }

    #[test]
    fn auto_layout_formats_and_mounts_the_chosen_root_filesystem() {
        for fs in AutoRootFilesystem::ALL {
            for uefi in [true, false] {
                for swap in [true, false] {
                    for luks in [true, false] {
                        let case = format!("{fs:?} uefi={uefi} swap={swap} luks={luks}");
                        let state = auto_state(fs, uefi, swap, luks);
                        let plan = StoragePlanner::compile(&state)
                            .unwrap_or_else(|e| panic!("{case}: {e:?}"));

                        // ESP or BIOS boot, then swap, then root at the rest of the disk.
                        let root_num = 2 + u32::from(swap);
                        let root_part = plan.devices[0]
                            .partitions
                            .iter()
                            .find(|p| p.role == PartitionRole::Root)
                            .expect("root partition");
                        assert_eq!(root_part.number, root_num, "{case}");
                        assert_eq!(root_part.filesystem.fstype, fs.name(), "{case}");
                        assert_eq!(root_part.end, "100%", "{case}");
                        let start = match (uefi, swap) {
                            (true, true) => "5121MiB",
                            (true, false) => "1025MiB",
                            (false, true) => "4098MiB",
                            (false, false) => "2MiB",
                        };
                        assert_eq!(root_part.start, start, "{case}");

                        let root_dev = if luks {
                            "/dev/mapper/cryptroot".to_string()
                        } else {
                            format!("/dev/vda{root_num}")
                        };
                        let cmds = partition_cmds_joined(&plan.partition_commands());
                        assert!(
                            cmds.contains(&format!(
                                "parted -s /dev/vda mkpart root {} {start} 100%",
                                fs.name()
                            )),
                            "{case}: {cmds}"
                        );
                        let mkfs = DeviceStack::mkfs_command(fs.name(), &root_dev).unwrap();
                        assert!(cmds.contains(&mkfs), "{case}: {cmds}");
                        let mkfs_lines = cmds.lines().filter(|l| l.starts_with("mkfs.")).count();
                        assert_eq!(mkfs_lines, 1 + usize::from(uefi), "{case}: {cmds}");

                        let root_mount = &plan.mounts[0];
                        assert_eq!(root_mount.target, "/mnt", "{case}");
                        assert_eq!(root_mount.source, root_dev, "{case}");
                        assert_eq!(root_mount.fstype, fs.name(), "{case}");
                        assert!(root_mount.options.is_empty(), "{case}");
                        assert_eq!(
                            plan.mounts.iter().filter(|m| m.is_swap).count(),
                            usize::from(swap),
                            "{case}"
                        );
                        assert_eq!(plan.has_encryption(), luks, "{case}");
                        assert!(
                            plan.fstab_check_commands()
                                .contains(&filesystem_type_check(&root_dev, fs.name())),
                            "{case}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn auto_layout_applies_btrfs_subvolumes_only_to_a_btrfs_root() {
        for preset in [1, 2] {
            for fs in [AutoRootFilesystem::Ext4, AutoRootFilesystem::Xfs] {
                let mut state = auto_state(fs, true, false, false);
                state.btrfs_subvolume_preset = preset;
                let plan = StoragePlanner::compile(&state).expect("compiles");
                let cmds = partition_cmds_joined(&plan.partition_commands());
                assert!(!cmds.contains("btrfs"), "{fs:?} preset={preset}: {cmds}");
                assert!(
                    plan.mounts.iter().all(|m| m.subvolume.is_none()),
                    "{fs:?} preset={preset}"
                );
                assert_eq!(plan.mounts.len(), 2, "root and ESP only");
                assert_eq!(plan.root_subvolume().unwrap(), None);
                for encrypted in [false, true] {
                    let script =
                        crate::core::services::bootloader::BootloaderService::boot_options_script(
                            encrypted,
                            &plan.root_subvolume(),
                        );
                    assert!(!script.contains("rootflags"), "{script}");
                }
            }

            // The same state with btrfs still gets the subvolume layout and rootflags.
            let mut state = auto_state(AutoRootFilesystem::Btrfs, true, false, false);
            state.btrfs_subvolume_preset = preset;
            let plan = StoragePlanner::compile(&state).expect("compiles");
            assert_eq!(plan.root_subvolume().unwrap().as_deref(), Some("@"));
            assert!(
                partition_cmds_joined(&plan.partition_commands())
                    .contains("btrfs subvolume create /mnt/@home")
            );
        }
    }

    #[test]
    fn auto_layout_defaults_to_btrfs() {
        let state = crate::core::state::AppState::new(true);
        assert_eq!(state.auto_root_filesystem, AutoRootFilesystem::Btrfs);
    }

    // ── Filesystem tools for the installed system ──

    #[test]
    fn filesystem_tools_cover_every_created_and_mounted_filesystem() {
        use std::collections::BTreeSet;
        let tools =
            |plan: &StoragePlan| -> BTreeSet<&'static str> { plan.filesystem_tools_packages() };

        // Manual: every partition type the editor offers, swap and BIOS boot add nothing.
        let mut state = make_manual_state();
        state.firmware_uefi_override = Some(true);
        let gib: u64 = 1 << 30;
        for (i, (role, fs, mp)) in [
            ("BOOT", "fat32", "/boot"),
            ("SWAP", "linux-swap", ""),
            ("ROOT", "ext4", "/"),
            ("OTHER", "xfs", "/srv/a"),
            ("OTHER", "f2fs", "/srv/b"),
            ("OTHER", "ext3", "/srv/c"),
        ]
        .into_iter()
        .enumerate()
        {
            let start = (1u64 << 20) + i as u64 * gib;
            state
                .disks_partitions
                .push(crate::core::types::DiskPartitionSpec {
                    name: Some("/dev/sda".into()),
                    role: Some(role.into()),
                    fs: Some(fs.into()),
                    start: Some(start.to_string()),
                    size: Some(gib.to_string()),
                    mountpoint: (!mp.is_empty()).then(|| mp.into()),
                    ..Default::default()
                });
        }
        let plan = StoragePlanner::compile(&state).expect("manual plan");
        assert_eq!(
            tools(&plan),
            BTreeSet::from(["dosfstools", "e2fsprogs", "f2fs-tools", "xfsprogs"])
        );

        // Manual with a btrfs root inside LUKS: the filesystem on the mapper still counts.
        let mut state = make_manual_state();
        esp_root_specs(&mut state);
        state.disks_partitions[1].encrypt = Some(true);
        state.disk_encryption_password = "pw".into();
        state.disk_encryption_password_confirm = "pw".into();
        let plan = StoragePlanner::compile(&state).expect("manual luks plan");
        assert_eq!(tools(&plan), BTreeSet::from(["btrfs-progs", "dosfstools"]));

        // Pre-mounted: findmnt names (vfat, ext4) map like the planner's own names.
        let plan = StoragePlanner::pre_mounted_plan_from(
            &uefi_state(),
            Some(findmnt_json("xfs").as_bytes()),
            "/dev/vda4 partition 2G 0B -2\n",
            &PlainDisks,
        )
        .expect("pre-mounted plan");
        assert_eq!(
            tools(&plan),
            BTreeSet::from(["dosfstools", "e2fsprogs", "xfsprogs"])
        );

        // Automatic: the chosen root plus the ESP on UEFI, the root alone on BIOS.
        for (uefi, expected) in [
            (true, BTreeSet::from(["dosfstools", "xfsprogs"])),
            (false, BTreeSet::from(["xfsprogs"])),
        ] {
            let state = auto_state(AutoRootFilesystem::Xfs, uefi, true, true);
            let plan = StoragePlanner::compile(&state).expect("auto plan");
            assert_eq!(tools(&plan), expected, "uefi={uefi}");
        }
    }

    // ── Limine on BIOS needs a FAT /boot ──

    fn limine_bios_error(state: &crate::core::state::AppState) -> Option<String> {
        match StoragePlanner::compile(state) {
            Ok(_) => None,
            Err(errors) => Some(
                errors
                    .iter()
                    .map(|e| e.message.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        }
    }

    #[test]
    fn limine_on_bios_auto_layout_has_a_fat_boot_for_every_root_filesystem() {
        for fs in AutoRootFilesystem::ALL {
            for luks in [false, true] {
                let mut state = auto_state(fs, false, false, luks);
                state.bootloader_index = 3;
                assert_eq!(limine_bios_error(&state), None, "{fs:?} luks={luks}");
                let plan = StoragePlanner::compile(&state).expect("Limine BIOS auto plan");
                assert!(
                    plan.mounts
                        .iter()
                        .any(|m| m.target == "/mnt/boot" && m.fstype == "vfat"),
                    "{fs:?} luks={luks}: {:?}",
                    plan.mounts
                );
                let root = plan
                    .mounts
                    .iter()
                    .find(|m| m.target == "/mnt")
                    .expect("root mount");
                assert_eq!(root.fstype, fs.name(), "{fs:?} luks={luks}");
            }
        }
    }

    #[test]
    fn limine_on_bios_accepts_only_a_fat_partition_at_boot() {
        let mib: u64 = 1 << 20;
        let manual = |boot_fs: &str| {
            let mut state = make_manual_state();
            state.firmware_uefi_override = Some(false);
            state.bootloader_index = 3;
            for (role, fs, start, size, mp) in [
                ("BIOS_BOOT", "", mib, mib, ""),
                ("OTHER", boot_fs, 2 * mib, 1024 * mib, "/boot"),
                ("ROOT", "ext4", 1026 * mib, 8192 * mib, "/"),
            ] {
                state
                    .disks_partitions
                    .push(crate::core::types::DiskPartitionSpec {
                        name: Some("/dev/sda".into()),
                        role: Some(role.into()),
                        fs: Some(fs.into()),
                        start: Some(start.to_string()),
                        size: Some(size.to_string()),
                        mountpoint: Some(mp.into()),
                        ..Default::default()
                    });
            }
            state
        };
        assert_eq!(limine_bios_error(&manual("fat32")), None);
        let err = limine_bios_error(&manual("ext4")).expect("ext4 /boot must be refused");
        assert!(err.contains("/boot is ext4"), "{err}");

        let premounted = |boot_fs: &str| {
            let json = format!(
                r#"{{"filesystems": [{{"target": "/mnt", "source": "/dev/vda2",
                    "fstype": "ext4", "options": "rw", "children": [{{"target": "/mnt/boot",
                    "source": "/dev/vda1", "fstype": "{boot_fs}", "options": "rw"}}]}}]}}"#
            );
            let mut state = crate::core::state::AppState::new(true);
            state.firmware_uefi_override = Some(false);
            state.bootloader_index = 3;
            state.swap_enabled = false;
            let plan = StoragePlanner::pre_mounted_plan_from(
                &state,
                Some(json.as_bytes()),
                "",
                &PlainDisks,
            )
            .expect("pre-mounted plan");
            boot_layout_error(&state, &plan).map(|e| e.message)
        };
        assert_eq!(premounted("vfat"), None);
        let err = premounted("xfs").expect("xfs /boot must be refused");
        assert!(err.contains("/boot is xfs"), "{err}");
    }
}
