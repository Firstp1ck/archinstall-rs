use archinstall_rs as ai;

#[path = "support/pacman.rs"]
mod pacman_support;
mod support;

fn make_state() -> ai::app::AppState {
    let mut state = ai::app::AppState::new(true);
    state.pacman_host_override = Some(pacman_support::fake_pacman_host());
    state
}

/// A storage plan without filesystems, for pacstrap tests that are not about storage.
fn no_storage() -> ai::core::storage::StoragePlan {
    ai::core::storage::StoragePlan {
        devices: vec![],
        mounts: vec![],
        mode: ai::core::storage::StorageMode::Automatic,
        existing_luks: Vec::new(),
        stacks: vec![],
    }
}

/// Each step as the install log prints it, one per line.
fn logged(cmds: &[ai::common::install_cmd::InstallCmd]) -> String {
    cmds.iter()
        .map(|c| c.for_log())
        .collect::<Vec<_>>()
        .join("\n")
}

fn set_luks_passphrase(state: &mut ai::app::AppState) {
    state.disk_encryption_password = "test-pass".into();
    state.disk_encryption_password_confirm = "test-pass".into();
}

#[test]
fn utils_redact_chpasswd_and_cryptsetup() {
    // chpasswd preserves username, redacts password
    let cmd = "echo \"alice:s3cr3t\" | chpasswd";
    let red = ai::common::utils::redact_command_for_logging(cmd);
    assert!(red.contains("alice:<REDACTED>"), "{red}");
    assert!(!red.contains("s3cr3t"), "{red}");

    // single quotes variant
    let cmd2 = "echo 'bob:pw' | chpasswd";
    let red2 = ai::common::utils::redact_command_for_logging(cmd2);
    assert!(red2.contains("bob:<REDACTED>"), "{red2}");
    assert!(!red2.contains("pw"), "{red2}");

    // cryptsetup pipeline redacts whole echo payload
    let cmd3 = "echo \"topsecret\" | cryptsetup luksFormat /dev/sda3";
    let red3 = ai::common::utils::redact_command_for_logging(cmd3);
    assert!(red3.contains("echo \"<REDACTED>\" | cryptsetup"), "{red3}");
    assert!(!red3.contains("topsecret"), "{red3}");

    // printf '%s' pipeline (legacy shell strings)
    let cmd4 =
        "printf '%s' 'hunter2' | cryptsetup open --type luks --key-file=- /dev/sda3 cryptroot";
    let red4 = ai::common::utils::redact_command_for_logging(cmd4);
    assert!(red4.contains("printf '%s' '<REDACTED>'"), "{red4}");
    assert!(!red4.contains("hunter2"), "{red4}");
}

#[test]
fn utils_redact_masks_url_credentials() {
    let red = |s: &str| ai::common::utils::redact_command_for_logging(s);
    assert_eq!(
        red("Server = https://alice:s3cret@mirror.example.org/$repo/os/$arch"),
        "Server = https://***@mirror.example.org/$repo/os/$arch"
    );
    assert_eq!(
        red("curl ftp://token@files.example.org:21?x=1 http://a:b@c"),
        "curl ftp://***@files.example.org:21?x=1 http://***@c"
    );
    // An unencoded '@' in the password is masked with the rest of the userinfo.
    assert_eq!(red("https://u:p@ss@host/x"), "https://***@host/x");
    // '@' after the authority is not userinfo.
    for plain in [
        "Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch",
        "https://host/~user@example/path",
        "git clone https://example.org/a.git && echo done",
    ] {
        assert_eq!(red(plain), plain);
    }
}

#[test]
fn utils_sanitize_terminal_output_line() {
    let raw = "Downloading...\rDownloading...\x1b[31mERR\x1b[0m\tDone\x07";
    let clean = ai::common::utils::sanitize_terminal_output_line(raw);
    assert!(clean.contains("Downloading...\nDownloading..."), "{clean}");
    assert!(!clean.contains("\x1b"), "{clean}");
    assert!(!clean.contains("\x07"), "{clean}");
    assert!(!clean.contains("\t"), "{clean}");
}

#[test]
fn network_manual_plan_contains_expected_config() {
    let mut state = make_state();
    state.network_mode_index = 1; // Manual
    state
        .network_configs
        .push(ai::core::types::NetworkInterfaceConfig {
            interface: "eth0".into(),
            mode: ai::core::types::NetworkConfigMode::Static,
            ip_cidr: Some("192.0.2.10/24".into()),
            gateway: Some("192.0.2.1".into()),
            dns: Some("1.1.1.1,8.8.8.8".into()),
        });

    let plan = ai::core::services::network::NetworkService::build_plan(&state);
    let joined = plan.commands.join("\n");

    // Should enable services and create config file lines
    assert!(
        joined.contains("systemctl --root=/mnt enable systemd-networkd"),
        "{joined}"
    );
    assert!(
        joined.contains("systemctl --root=/mnt enable systemd-resolved"),
        "{joined}"
    );
    assert!(joined.contains("/mnt/etc/systemd/network"), "{joined}");
    assert!(joined.contains("Name=eth0"), "{joined}");
    assert!(joined.contains("Address=192.0.2.10/24"), "{joined}");
    assert!(joined.contains("Gateway=192.0.2.1"), "{joined}");
    assert!(joined.contains("DNS=1.1.1.1"), "{joined}");
    assert!(joined.contains("DNS=8.8.8.8"), "{joined}");
    // arch-chroot bind-mounts the host's resolv.conf over the target's, so the link must be
    // made from the host; removing it inside the chroot fails with EBUSY.
    assert!(
        plan.commands
            .iter()
            .any(|c| c == "ln -sfn ../run/systemd/resolve/stub-resolv.conf /mnt/etc/resolv.conf"),
        "{joined}"
    );
    assert!(
        !plan
            .commands
            .iter()
            .any(|c| c.starts_with("arch-chroot") && c.contains("rm -f /etc/resolv.conf")),
        "{joined}"
    );
}

#[test]
fn network_file_is_written_byte_for_byte_by_the_shell() {
    let mut state = make_state();
    state.network_mode_index = 1;
    state
        .network_configs
        .push(ai::core::types::NetworkInterfaceConfig {
            interface: "eth0".into(),
            mode: ai::core::types::NetworkConfigMode::Static,
            ip_cidr: Some("10.0.0.2/8".into()),
            gateway: Some("10.0.0.1".into()),
            dns: Some("1.1.1.1,2606:4700:4700::1111".into()),
        });
    let plan = ai::core::services::network::NetworkService::build_plan(&state);
    let write = plan
        .commands
        .iter()
        .find(|c| c.contains("20-eth0.network"))
        .expect("a command writes the eth0 file");
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().display().to_string();
    std::fs::create_dir_all(dir.path().join("etc/systemd/network")).expect("dirs");
    let status = std::process::Command::new("bash")
        .arg("-c")
        .arg(write.replace("/mnt/", &format!("{root}/")))
        .status()
        .expect("bash");
    assert!(status.success(), "{write}");
    let text = std::fs::read_to_string(dir.path().join("etc/systemd/network/20-eth0.network"))
        .expect("read");
    assert_eq!(
        text,
        "[Match]\nName=eth0\n\n[Network]\nAddress=10.0.0.2/8\nGateway=10.0.0.1\n\
         DNS=1.1.1.1\nDNS=2606:4700:4700::1111\n"
    );
}

/// Runs the Copy ISO step that copies networkd files, with the live `/etc/systemd/network`
/// at `live` and the target root at `target`.
fn run_networkd_copy(live: &std::path::Path, target: &std::path::Path) {
    let mut state = make_state();
    state.network_mode_index = 0;
    let plan = ai::core::services::network::NetworkService::build_plan(&state);
    let copy = plan
        .commands
        .iter()
        .find(|c| c.contains("cp -a /etc/systemd/network/."))
        .expect("a step copies the live networkd files");
    let script = copy
        .replace("/mnt/", "@TARGET@/")
        .replace("/etc/systemd/network", &live.display().to_string())
        .replace("@TARGET@", &target.display().to_string());
    let target_dir = target.join(live.strip_prefix("/").unwrap_or(live));
    std::fs::create_dir_all(&target_dir).expect("target dir");
    // `script` runs each step in the live user's shell, which is zsh on the ISO.
    let shells: Vec<&str> = ["bash", "zsh"]
        .into_iter()
        .filter(|sh| {
            std::process::Command::new(sh)
                .args(["-c", "true"])
                .status()
                .is_ok_and(|s| s.success())
        })
        .collect();
    assert!(shells.contains(&"bash"), "bash is needed for this test");
    for sh in shells {
        let _ = std::fs::remove_dir_all(target);
        std::fs::create_dir_all(&target_dir).expect("target dir");
        let status = std::process::Command::new(sh)
            .arg("-c")
            .arg(&script)
            .status()
            .expect("shell");
        assert!(status.success(), "{sh}: {script}");
    }
}

#[test]
fn copy_iso_network_keeps_the_live_files_and_falls_back_to_dhcp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let live = dir.path().join("live/etc/systemd/network");
    std::fs::create_dir_all(&live).expect("live dir");
    let ethernet = "[Match]\nName=en*\nName=eth*\n\n[Network]\nDHCP=yes\n";
    std::fs::write(live.join("20-ethernet.network"), ethernet).expect("seed");
    let target = dir.path().join("target");
    run_networkd_copy(&live, &target);
    let copied = target
        .join(live.strip_prefix("/").unwrap())
        .join("20-ethernet.network");
    assert_eq!(std::fs::read_to_string(copied).expect("copied"), ethernet);

    let empty_live = dir.path().join("empty/etc/systemd/network");
    std::fs::create_dir_all(&empty_live).expect("empty dir");
    let target = dir.path().join("target2");
    run_networkd_copy(&empty_live, &target);
    let fallback = target
        .join(empty_live.strip_prefix("/").unwrap())
        .join("20-wired.network");
    assert_eq!(
        std::fs::read_to_string(fallback).expect("fallback"),
        "[Match]\nName=en*\nName=eth*\n\n[Network]\nDHCP=yes\n"
    );
}

#[test]
fn copy_iso_network_reads_no_live_addresses() {
    let mut state = make_state();
    state.network_mode_index = 0;
    let plan = ai::core::services::network::NetworkService::build_plan(&state);
    let joined = plan.commands.join("\n");
    assert!(!joined.contains("Address="), "{joined}");
    assert!(!joined.contains("Gateway="), "{joined}");
}

#[test]
fn usersetup_redacts_passwords_in_dry_run() {
    let mut state = make_state();
    state.users.push(ai::core::types::UserAccount {
        username: "eve".into(),
        password: "verysecret".into(),
        password_hash: None,
        is_sudo: true,
    });

    let plan = ai::core::services::usersetup::UserSetupService::build_plan(&state);
    let joined = logged(&plan.commands);
    assert!(
        joined.contains("useradd -m -s /bin/bash -G wheel eve"),
        "{joined}"
    );
    assert!(
        joined.contains("arch-chroot '/mnt' chpasswd (stdin: eve:<REDACTED>)"),
        "{joined}"
    );
    assert!(!joined.contains("verysecret"), "{joined}");
}

#[test]
fn sysconfig_enables_networkmanager_when_selected() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.network_mode_index = 2; // NetworkManager
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::sysconfig::SysConfigService::build_plan(&state, &storage_plan);
    let joined = logged(&plan.commands);
    assert!(
        joined.contains("systemctl --root=/mnt enable NetworkManager"),
        "{joined}"
    );
}

/// The AUR helper step's script, as `arch-chroot /mnt bash -lc` would receive it.
fn aur_script(helper_index: Option<usize>) -> String {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state
        .optional_repos
        .insert(ai::core::repos::OptionalRepo::Aur);
    state.aur_helper_index = helper_index;
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::sysconfig::SysConfigService::build_plan(&state, &storage_plan);
    let steps: Vec<&str> = plan
        .commands
        .iter()
        .filter_map(|c| c.as_shell())
        .filter(|c| c.contains("aurbuild"))
        .collect();
    assert_eq!(
        steps.len(),
        1,
        "one step holds the whole AUR build: {steps:#?}"
    );
    steps[0]
        .strip_prefix("arch-chroot /mnt bash -lc '")
        .and_then(|s| s.strip_suffix('\''))
        .expect("a chroot step")
        .replace("'\\''", "'")
}

#[test]
fn a_failed_aur_build_still_removes_the_build_user_and_its_sudo_rule() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    let calls = root.join("calls.log");
    // Stubs for the commands that would change the system; `sudo` fails like a clone of
    // an unreachable AUR would.
    for (name, body) in [
        ("id", "exit 1"),
        ("useradd", "echo useradd >> \"$CALLS\""),
        ("userdel", "echo userdel >> \"$CALLS\""),
        ("pacman", "echo pacman >> \"$CALLS\""),
        ("sudo", "echo sudo >> \"$CALLS\"; exit 1"),
        ("yay", "echo yay >> \"$CALLS\""),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/bash\n{body}\n")).expect("stub");
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod");
    }
    let sudoers = root.join("sudoers.d");
    let script = aur_script(None)
        .replace("/etc/sudoers.d", &sudoers.display().to_string())
        .replace("/tmp/", &format!("{}/", root.display()));
    let status = std::process::Command::new("bash")
        .arg("-c")
        .arg(&script)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("CALLS", &calls)
        .status()
        .expect("bash");
    assert!(
        !status.success(),
        "a failed build must fail the step:\n{script}"
    );
    assert!(
        !sudoers.join("aurbuild").exists(),
        "the passwordless pacman rule survived:\n{script}"
    );
    assert_eq!(
        std::fs::read_to_string(&calls).expect("calls"),
        "useradd\npacman\nsudo\nuserdel\n"
    );
}

#[test]
fn the_aur_step_builds_the_selected_helper() {
    let yay = aur_script(None);
    assert!(yay.contains("aur.archlinux.org/yay.git"), "{yay}");
    assert!(yay.contains("--needed base-devel git go\n"), "{yay}");
    let paru = aur_script(Some(1));
    assert!(paru.contains("aur.archlinux.org/paru.git"), "{paru}");
    assert!(paru.contains("--needed base-devel git rust\n"), "{paru}");
    assert!(paru.ends_with("paru --version"), "{paru}");
}

#[test]
fn dry_run_previews_the_same_pacstrap_command_as_a_live_install() {
    let mut state = make_state();
    // With multilib selected the stock live system has no database for it, and unknown
    // names are only "not verifiable" (tests/repos.rs covers that note).
    state.optional_repos.clear();
    state.additional_packages.push(ai::app::AdditionalPackage {
        name: "archinstall-rs-no-such-package".into(),
        repo: String::new(),
        version: String::new(),
        description: String::new(),
    });
    let dry = ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage())
        .commands;
    state.dry_run = false;
    let live =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage())
            .commands;
    let pacstrap = |cmds: &[String]| {
        cmds.iter()
            .find(|c| c.contains(" pacstrap -C /run/archinstall-rs/pacman.conf -K /mnt "))
            .cloned()
            .expect("a pacstrap step")
    };
    assert_eq!(pacstrap(&dry), pacstrap(&live));
    assert!(
        pacstrap(&dry).contains(" archinstall-rs-no-such-package "),
        "{dry:#?}"
    );
    assert!(
        dry.iter().any(|c| c
            .starts_with("echo 'Not found in the repositories of the effective pacman.conf")
            && c.contains("archinstall-rs-no-such-package")),
        "{dry:#?}"
    );
}

#[test]
fn sysconfig_enables_sshd_when_selected() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.experience_mode_index = 2; // Server: sshd only applies here
    state.selected_server_types.insert("sshd".into());
    state.selected_server_packages.insert(
        "sshd".into(),
        std::collections::BTreeSet::from(["openssh".to_string()]),
    );

    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::sysconfig::SysConfigService::build_plan(&state, &storage_plan);
    let joined = logged(&plan.commands);

    assert!(
        joined.contains("systemctl --root=/mnt enable sshd"),
        "{joined}"
    );
}

#[test]
fn sysconfig_does_not_enable_sshd_if_openssh_not_planned() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.experience_mode_index = 2; // Server: sshd only applies here
    state.selected_server_types.insert("sshd".into());
    // Intentionally omit "openssh" from planned server packages.
    state.selected_server_packages.insert(
        "sshd".into(),
        std::collections::BTreeSet::from(["rsync".to_string()]),
    );

    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::sysconfig::SysConfigService::build_plan(&state, &storage_plan);
    let joined = logged(&plan.commands);

    assert!(
        !joined.contains("systemctl --root=/mnt enable sshd"),
        "should not enable sshd unless openssh is planned: {joined}"
    );
}

#[test]
fn sysconfig_luks_uses_mkinitcpio_warning_guard() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.disk_encryption_type_index = 1; // LUKS
    set_luks_passphrase(&mut state);
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("luks auto plan should compile");
    let plan = ai::core::services::sysconfig::SysConfigService::build_plan(&state, &storage_plan);
    let joined = logged(&plan.commands);
    assert!(
        joined.contains("block sd-encrypt") || joined.contains("block encrypt"),
        "should inject sd-encrypt or encrypt hook: {joined}"
    );
    assert!(
        joined.contains("grep -qP") && joined.contains("systemd"),
        "should detect systemd vs udev hooks: {joined}"
    );
    assert!(
        joined.contains("out=$(mkinitcpio -P 2>&1); rc=$?;"),
        "{joined}"
    );
    assert!(
        joined.contains("WARNING: errors were encountered during the build"),
        "{joined}"
    );
}

#[test]
fn partitioning_auto_includes_root_and_format() {
    let state = make_state();
    let device = "/dev/sda";
    let plan = ai::core::services::partitioning::PartitioningService::build_plan(&state, device);
    let joined = plan.commands.join("\n");
    assert!(
        joined.contains(&format!("parted -s {device} mklabel")),
        "{joined}"
    );
    assert!(
        joined.contains(&format!("parted -s {device} mkpart root btrfs")),
        "{joined}"
    );
    // No encryption by default -> mkfs.btrfs on {device}3
    assert!(
        joined.contains(&format!("mkfs.btrfs -f {device}3")),
        "{joined}"
    );
}

#[test]
fn partitioning_auto_uses_partition_path_helper_for_nvme_devices() {
    let mut state = make_state();
    state.swap_enabled = true;
    state.swap_size_mib = 512;
    state.disk_encryption_type_index = 0; // no luks
    state.firmware_uefi_override = Some(true);

    let device = "/dev/nvme0n1";
    let plan = ai::core::services::partitioning::PartitioningService::build_plan(&state, device);
    let joined = plan.commands.join("\n");

    assert!(joined.contains("mkfs.fat -F 32 /dev/nvme0n1p1"), "{joined}");
    assert!(joined.contains("mkswap /dev/nvme0n1p2"), "{joined}");
    assert!(joined.contains("mkfs.btrfs -f /dev/nvme0n1p3"), "{joined}");
}

#[test]
fn partitioning_auto_formats_the_chosen_root_filesystem() {
    use ai::core::storage::AutoRootFilesystem;
    for (fs, mkfs) in [
        (AutoRootFilesystem::Ext4, "mkfs.ext4 -F"),
        (AutoRootFilesystem::Xfs, "mkfs.xfs -f"),
    ] {
        for luks in [false, true] {
            let mut state = make_state();
            state.firmware_uefi_override = Some(true);
            state.swap_enabled = true;
            state.auto_root_filesystem = fs;
            state.disk_encryption_type_index = usize::from(luks);
            let device = "/dev/sda";
            let plan =
                ai::core::services::partitioning::PartitioningService::build_plan(&state, device);
            let joined = plan.commands.join("\n");
            assert!(
                joined.contains(&format!("parted -s {device} mkpart root {} ", fs.name())),
                "{joined}"
            );
            let target = if luks {
                "/dev/mapper/cryptroot".to_string()
            } else {
                format!("{device}3")
            };
            assert!(joined.contains(&format!("{mkfs} {target}")), "{joined}");
            assert!(!joined.contains("btrfs"), "{joined}");
        }
    }
}

#[test]
fn partitioning_manual_converts_bytes_to_mib() {
    let mut state = make_state();
    state.disks_mode_index = 1; // manual
    state
        .disks_partitions
        .push(ai::core::types::DiskPartitionSpec {
            name: Some("/dev/sda".into()),
            role: Some("OTHER".into()),
            fs: Some("ext4".into()),
            start: Some("1048576".into()), // 1 MiB
            size: Some("2097152".into()),  // 2 MiB
            flags: vec![],
            mountpoint: None,
            mount_options: None,
            encrypt: None,
        });
    let device = "/dev/sda";
    let plan = ai::core::services::partitioning::PartitioningService::build_plan(&state, device);
    let joined = plan.commands.join("\n");
    assert!(joined.contains("1MiB"), "{joined}");
    // Size is a byte length: 1 MiB start + 2 MiB size → end at 3 MiB (not 2 MiB as absolute end).
    assert!(joined.contains("3MiB"), "{joined}");
}

#[test]
fn mounting_mounts_root_partition_when_not_encrypted() {
    let mut state = make_state();
    state.disk_encryption_type_index = 0; // None
    let device = "/dev/nvme0n1";
    let plan = ai::core::services::mounting::MountingService::build_plan(&state, device);
    let joined = plan.commands.join("\n");
    // nvme gets p-suffix on partition numbers
    assert!(joined.contains("mkdir -p /mnt"), "{joined}");
    assert!(joined.contains("mount /dev/nvme0n1p3 /mnt"), "{joined}");
}

#[test]
fn fstab_generates_and_checks_mountpoints() {
    let state = make_state();
    let device = "/dev/sda";
    let plan = ai::core::services::fstab::FstabService::build_checks_and_fstab(&state, device);
    let joined = plan.commands.join("\n");
    assert!(joined.contains("mountpoint -q /mnt"), "{joined}");
    assert!(
        joined.contains("genfstab -U /mnt >> /mnt/etc/fstab"),
        "{joined}"
    );
}

#[test]
fn system_pacstrap_plan_includes_pacstrap_when_not_dry_run() {
    let state = ai::app::AppState::new(false); // non-dry-run branch
    // Ensure at least one kernel is present (AppState::new adds 'linux' by default)
    let plan =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage());
    let joined = plan.commands.join("\n");
    assert!(
        joined.contains("pacman --config /run/archinstall-rs/pacman.conf -Syy"),
        "{joined}"
    );
    assert!(
        joined.contains(" pacstrap -C /run/archinstall-rs/pacman.conf -K /mnt "),
        "{joined}"
    );
}

#[test]
fn system_pacstrap_plan_skips_desktop_packages_when_mode_is_server() {
    let mut state = make_state();
    state.experience_mode_index = 2; // Server

    let plan =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage());
    let joined = plan.commands.join("\n");

    // Sanity: we still build a pacstrap command.
    assert!(
        joined.contains(" pacstrap -C /run/archinstall-rs/pacman.conf -K /mnt "),
        "{joined}"
    );

    // Desktop-only packages should not be pulled in just because they're selected.
    assert!(!joined.contains("sddm"), "{joined}");
    assert!(!joined.contains("plasma-meta"), "{joined}");
    assert!(!joined.contains("plasma-workspace"), "{joined}");
}

#[test]
fn system_pacstrap_plan_skips_login_manager_and_polkit_outside_desktop_mode() {
    let mut state = make_state();
    state.experience_mode_index = 3; // Xorg

    // Force a desktop env that triggers polkit, and keep a non-none login manager selected.
    state.selected_desktop_envs.clear();
    state.selected_desktop_envs.insert("Sway".into());
    state.selected_login_manager = Some("sddm".into());

    let plan =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage());
    let joined = plan.commands.join("\n");

    assert!(
        joined.contains(" pacstrap -C /run/archinstall-rs/pacman.conf -K /mnt "),
        "{joined}"
    );
    assert!(!joined.contains("sddm"), "{joined}");
    assert!(!joined.contains("polkit"), "{joined}");
}

#[test]
fn start_install_does_not_persist_legacy_bootloader_autocorrect_on_early_return() {
    // Ensure we don't rely on host firmware (tests run on whatever CI/host).
    // Use the explicit override instead.
    let mut state = ai::app::AppState::new(true);
    state.pacman_host_override = Some(pacman_support::fake_pacman_host());
    state.firmware_uefi_override = Some(false);

    state.bootloader_index = 0; // systemd-boot (invalid on legacy)
    state.start_install();
    assert_eq!(
        state.bootloader_index, 0,
        "auto-correction should not persist if start_install returns early"
    );

    state.bootloader_index = 2; // efistub (invalid on legacy)
    state.start_install();
    assert_eq!(
        state.bootloader_index, 2,
        "auto-correction should not persist if start_install returns early"
    );
}

#[test]
fn start_install_does_not_persist_legacy_bootloader_autocorrect_when_nm_confirm_popup_opens() {
    let mut state = ai::app::AppState::new(true);
    state.pacman_host_override = Some(pacman_support::fake_pacman_host());
    state.firmware_uefi_override = Some(false);
    state.bootloader_index = 0; // systemd-boot (invalid on legacy)

    // Trigger the NetworkManager confirmation guard:
    // Desktop + KDE/GNOME requires NetworkManager, but anything other than index 2 is non-NM.
    state.experience_mode_index = 0; // Desktop
    state.selected_desktop_envs.insert("KDE Plasma".into());
    state.network_mode_index = 0; // not NetworkManager

    state.start_install();
    assert_eq!(
        state.bootloader_index, 0,
        "auto-correction should not persist if a confirmation popup interrupts the install"
    );
}

#[test]
fn bootloader_systemd_boot_writes_loader_and_entries() {
    let mut state = make_state(); // default bootloader_index = 0 (systemd-boot)
    state.disks_selected_device = Some("/dev/sda".into());
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(joined.contains("bootctl"), "{joined}");
    assert!(joined.contains("loader.conf"), "{joined}");
    assert!(joined.contains("arch.conf"), "{joined}");
    assert!(joined.contains("arch-fallback.conf"), "{joined}");
    // A literal backslash-n before the initramfs line breaks the entry at boot
    // (only reachable on hosts with Intel/AMD microcode detected).
    assert!(!joined.contains("\\ninitrd"), "{joined}");
    // Non-encrypted: should use simple root=UUID= options
    assert!(!joined.contains("rd.luks.name"), "{joined}");
    assert!(
        joined.contains("rootdev=\"${rootdev%%"),
        "should strip btrfs subvolume suffix from findmnt: {joined}"
    );
    // No double bash -lc nesting
    assert!(
        !joined.contains("bash -lc 'bash -lc"),
        "loader.conf should not have double bash -lc nesting: {joined}"
    );
}

#[test]
fn bootloader_systemd_boot_luks_adds_rd_luks_name() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.disk_encryption_type_index = 1; // LUKS
    set_luks_passphrase(&mut state);
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("luks plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(joined.contains("bootctl"), "{joined}");
    assert!(
        joined.contains("rd.luks.name=") || joined.contains("cryptdevice=UUID="),
        "should have LUKS kernel params (systemd or udev style): {joined}"
    );
    assert!(joined.contains("arch.conf"), "{joined}");
    assert!(
        joined.contains("rootdev=\"${rootdev%%"),
        "should strip btrfs subvolume suffix from findmnt: {joined}"
    );
}

#[test]
fn bootloader_grub_luks_injects_cmdline() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.disk_encryption_type_index = 1; // LUKS
    set_luks_passphrase(&mut state);
    state.bootloader_index = 1; // GRUB
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("luks plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(joined.contains("grub-install"), "{joined}");
    assert!(joined.contains("GRUB_CMDLINE_LINUX"), "{joined}");
    assert!(joined.contains("grub-mkconfig"), "{joined}");
}

#[test]
fn bootloader_efistub_creates_efibootmgr_entry() {
    let mut state = make_state(); // UEFI
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 2; // EFISTUB
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(joined.contains("efibootmgr --create"), "{joined}");
    assert!(joined.contains("vmlinuz-linux"), "{joined}");
    assert!(joined.contains("initramfs-linux.img"), "{joined}");
    assert!(joined.contains("initramfs-linux-fallback.img"), "{joined}");
    assert!(joined.contains("efibootmgr --verbose"), "{joined}");
    assert!(
        joined.contains("rootdev=\"${rootdev%%"),
        "shared cmdline script should strip btrfs suffix: {joined}"
    );
    assert!(
        joined.contains("startup.nsh"),
        "non-UKI EFISTUB should write startup.nsh for firmware without persistent NVRAM: {joined}"
    );
    assert!(
        joined.contains("/etc/initcpio/post/archinstall-efistub"),
        "non-UKI EFISTUB should install a mkinitcpio post hook to refresh the ESP: {joined}"
    );
    assert!(
        joined.contains("efibootmgr -b"),
        "should clean duplicate NVRAM entries before creating: {joined}"
    );
    assert!(
        joined.contains("efibootmgr -o"),
        "EFISTUB should move Arch entry to front of BootOrder: {joined}"
    );
    assert!(
        joined.contains("efibootmgr -n"),
        "EFISTUB should set BootNext for immediate reboot reliability: {joined}"
    );
    assert!(
        joined.contains("EFISTUB-DIAG:"),
        "EFISTUB plan should emit diagnostics for NVRAM/path debugging: {joined}"
    );
}

#[test]
fn bootloader_efistub_luks_uses_shared_cmdline() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.disk_encryption_type_index = 1; // LUKS
    set_luks_passphrase(&mut state);
    state.bootloader_index = 2; // EFISTUB
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("luks plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(joined.contains("efibootmgr --create"), "{joined}");
    assert!(
        joined.contains("rd.luks.name=") || joined.contains("cryptdevice=UUID="),
        "encrypted EFISTUB should use same LUKS cmdline as systemd-boot: {joined}"
    );
    assert!(
        joined.contains("startup.nsh"),
        "encrypted non-UKI EFISTUB should still write startup.nsh: {joined}"
    );
}

#[test]
fn secure_boot_override_wins_over_an_earlier_detection() {
    use ai::core::types::SecureBootState;
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.secure_boot_detected = SecureBootState::SetupMode;
    state.secure_boot_override = Some(SecureBootState::Disabled);
    state.detect_secure_boot_state();
    assert_eq!(state.secure_boot_detected, SecureBootState::Disabled);
    assert_eq!(
        state.secure_boot_status_text(),
        "Disabled",
        "status text should follow override, not stale Setup Mode"
    );
}

#[test]
fn efistub_without_the_uki_flag_is_not_forced_to_uki_by_secure_boot() {
    // The removed policy turned UKI on for EFISTUB under Secure Boot; enforced Secure Boot is
    // now refused at the install gate instead, so the plan follows the flag alone.
    use ai::core::types::SecureBootState;
    for sb in [
        SecureBootState::Enforced,
        SecureBootState::SetupMode,
        SecureBootState::Unknown,
    ] {
        let mut state = make_state();
        state.firmware_uefi_override = Some(true);
        state.disks_selected_device = Some("/dev/sda".into());
        state.bootloader_index = 2; // EFISTUB
        state.uki_enabled = false;
        state.secure_boot_override = Some(sb);
        let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
            .expect("auto plan should compile");
        let plan = ai::core::services::bootloader::BootloaderService::build_plan(
            &state,
            "/dev/sda",
            &storage_plan,
        );
        let joined = plan.commands.join("\n");
        assert!(
            !joined.contains("EFI/Linux/arch-linux.efi"),
            "{sb:?}: EFISTUB without the flag must not register a UKI: {joined}"
        );
        assert!(
            joined.contains("startup.nsh"),
            "{sb:?}: EFISTUB without the flag uses the plain kernel path: {joined}"
        );
    }
}

#[test]
fn bootloader_limine_uefi_creates_conf_and_efibootmgr() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 3; // Limine
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(joined.contains("/boot/limine.conf"), "{joined}");
    assert!(joined.contains("protocol: linux"), "{joined}");
    assert!(joined.contains("BOOTX64.EFI"), "{joined}");
    assert!(joined.contains("99-limine.hook"), "{joined}");
    assert!(joined.contains("efibootmgr --create"), "{joined}");
    assert!(joined.contains("Arch Linux Limine"), "{joined}");
    assert!(
        joined.contains("efibootmgr -o"),
        "Limine UEFI should move new entry to front of BootOrder: {joined}"
    );
    assert!(
        joined.contains("efibootmgr -n"),
        "Limine UEFI should set BootNext for immediate reboot reliability: {joined}"
    );
    assert!(
        joined.contains("EFI/BOOT/BOOTX64.EFI"),
        "should install to UEFI fallback path: {joined}"
    );
}

#[test]
fn bootloader_limine_bios_installs_and_creates_conf() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(false);
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 3;
    // Limine's BIOS stage reads only FAT, so the layout needs a FAT partition at /boot.
    state.disks_mode_index = 1;
    let mib: u64 = 1 << 20;
    // On GPT, `limine bios-install` also needs a BIOS boot partition.
    state
        .disks_partitions
        .push(ai::core::types::DiskPartitionSpec {
            name: Some("/dev/sda".into()),
            role: Some("BIOS_BOOT".into()),
            start: Some(mib.to_string()),
            size: Some(mib.to_string()),
            ..Default::default()
        });
    for (role, fs, start, size, mountpoint) in [
        ("OTHER", "fat32", 2 * mib, 1024 * mib, "/boot"),
        ("ROOT", "ext4", 1026 * mib, 8192 * mib, "/"),
    ] {
        state
            .disks_partitions
            .push(ai::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some(role.into()),
                fs: Some(fs.into()),
                start: Some(start.to_string()),
                size: Some(size.to_string()),
                mountpoint: Some(mountpoint.into()),
                ..Default::default()
            });
    }
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("manual plan with a FAT /boot should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(joined.contains("/boot/limine.conf"), "{joined}");
    assert!(joined.contains("limine-bios.sys"), "{joined}");
    assert!(joined.contains("limine bios-install"), "{joined}");
    assert!(
        !joined.contains("99-limine.hook"),
        "BIOS path should not install EFI pacman hook: {joined}"
    );
}

#[test]
fn bootloader_limine_luks_cmdline() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.disk_encryption_type_index = 1; // LUKS
    set_luks_passphrase(&mut state);
    state.bootloader_index = 3;
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("luks plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(joined.contains("limine.conf"), "{joined}");
    assert!(
        joined.contains("rd.luks.name=") || joined.contains("cryptdevice=UUID="),
        "encrypted Limine should reuse LUKS cmdline script: {joined}"
    );
}

#[test]
fn uki_pacstrap_includes_systemd_ukify_when_enabled() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.firmware_uefi_override = Some(true); // UKI applies to UEFI only
    state.uki_enabled = true;
    state.bootloader_index = 0; // systemd-boot
    let plan =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage());
    let joined = plan.commands.join("\n");
    assert!(
        joined.contains("systemd-ukify"),
        "UKI requires systemd-ukify in pacstrap: {joined}"
    );
}

#[test]
fn uki_pacstrap_omits_systemd_ukify_for_grub() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.firmware_uefi_override = Some(true); // UKI applies to UEFI only
    state.uki_enabled = true;
    state.bootloader_index = 1; // GRUB — UKI not integrated
    let plan =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage());
    let joined = plan.commands.join("\n");
    assert!(
        !joined.contains("systemd-ukify"),
        "GRUB path should not pull in systemd-ukify: {joined}"
    );
}

#[test]
fn uki_sysconfig_writes_cmdline_and_preset() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.firmware_uefi_override = Some(true); // UKI applies to UEFI only
    state.uki_enabled = true;
    state.bootloader_index = 0;
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::sysconfig::SysConfigService::build_plan(&state, &storage_plan);
    let joined = logged(&plan.commands);
    assert!(
        joined.contains("/etc/kernel/cmdline"),
        "UKI needs /etc/kernel/cmdline before mkinitcpio: {joined}"
    );
    assert!(
        joined.contains("mkinitcpio.d/linux.preset"),
        "UKI should patch linux.preset: {joined}"
    );
    assert!(
        joined.contains("default_uki=") && joined.contains("/boot/EFI/Linux/arch-linux.efi"),
        "{joined}"
    );
    assert!(
        joined.contains("out=$(mkinitcpio -P 2>&1); rc=$?;"),
        "{joined}"
    );
}

#[test]
fn uki_sysconfig_runs_mkinitcpio_without_encryption() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.firmware_uefi_override = Some(true); // UKI applies to UEFI only
    state.uki_enabled = true;
    state.bootloader_index = 2; // EFISTUB
    state.disk_encryption_type_index = 0; // none
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::sysconfig::SysConfigService::build_plan(&state, &storage_plan);
    let joined = logged(&plan.commands);
    assert!(
        joined.contains("out=$(mkinitcpio -P 2>&1); rc=$?;"),
        "UKI must run mkinitcpio even without LUKS: {joined}"
    );
    assert!(
        !joined.contains("block sd-encrypt") && !joined.contains("block encrypt"),
        "non-encrypted UKI must not inject encrypt hooks: {joined}"
    );
}

#[test]
fn uki_systemd_boot_uses_efi_path() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.uki_enabled = true;
    state.bootloader_index = 0;
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(
        joined.contains("efi     /EFI/Linux/arch-linux.efi"),
        "systemd-boot UKI entries use efi path: {joined}"
    );
    assert!(
        !joined.contains("linux   /vmlinuz-linux"),
        "UKI entries should not use a separate linux line: {joined}"
    );
}

#[test]
fn uki_efistub_points_to_uki_loader() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.uki_enabled = true;
    state.bootloader_index = 2;
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(
        joined.contains("arch-linux.efi") && joined.contains("EFI"),
        "EFISTUB UKI should register the combined UKI path: {joined}"
    );
    assert!(
        !joined.contains("vmlinuz-linux"),
        "EFISTUB UKI should not register raw vmlinuz: {joined}"
    );
    assert!(
        joined.contains("EFI/BOOT/BOOTX64.EFI"),
        "EFISTUB UKI should install UEFI fallback copy: {joined}"
    );
    assert!(
        joined.contains("/etc/initcpio/post/archinstall-uki-fallback"),
        "EFISTUB UKI should install a mkinitcpio post hook to refresh the fallback: {joined}"
    );
}

#[test]
fn uki_limine_uses_efi_protocol() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.uki_enabled = true;
    state.bootloader_index = 3;
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(joined.contains("protocol: efi"), "{joined}");
    assert!(joined.contains("/EFI/Linux/arch-linux.efi"), "{joined}");
}

/// Pre-mounted install flow passes an empty partition target; EFISTUB still resolves ESP via `findmnt /boot`.
#[test]
fn pre_mounted_efistub_empty_target_still_generates_efibootmgr() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 2;
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan =
        ai::core::services::bootloader::BootloaderService::build_plan(&state, "", &storage_plan);
    let joined = plan.commands.join("\n");
    assert!(
        joined.contains("efibootmgr --create"),
        "EFISTUB must not depend on a whole-disk target string: {joined}"
    );
    assert!(joined.contains("vmlinuz-linux"), "{joined}");
    assert!(
        joined.contains("startup.nsh"),
        "pre-mounted non-UKI EFISTUB should still write startup.nsh: {joined}"
    );
}

/// Same as pre-mounted: Limine UEFI uses `findmnt` + `efibootmgr`, not the partition-target disk string.
#[test]
fn pre_mounted_limine_uefi_empty_target_still_installs() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 3;
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan =
        ai::core::services::bootloader::BootloaderService::build_plan(&state, "", &storage_plan);
    let joined = plan.commands.join("\n");
    assert!(joined.contains("/boot/limine.conf"), "{joined}");
    assert!(joined.contains("efibootmgr --create"), "{joined}");
    assert!(
        joined.contains("EFI/BOOT/BOOTX64.EFI"),
        "should install to UEFI fallback path: {joined}"
    );
}

// ── Multi-kernel tests ──

#[test]
fn multi_kernel_efistub_creates_entries_for_each_kernel() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 2; // EFISTUB
    state.selected_kernels.insert("linux-lts".into());
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(
        joined.contains("vmlinuz-linux-lts"),
        "EFISTUB should create entry for linux-lts: {joined}"
    );
    assert!(
        joined.contains("vmlinuz-linux'") || joined.contains("vmlinuz-linux\\"),
        "EFISTUB should also have entry for linux: {joined}"
    );
    assert!(
        joined.contains("initramfs-linux-lts.img"),
        "EFISTUB should reference linux-lts initramfs: {joined}"
    );
}

#[test]
fn multi_kernel_systemd_boot_creates_entries_for_each_kernel() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 0; // systemd-boot
    state.selected_kernels.insert("linux-lts".into());
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(
        joined.contains("arch-linux-lts.conf"),
        "systemd-boot should create conf for linux-lts: {joined}"
    );
    assert!(
        joined.contains("arch.conf") || joined.contains("arch-fallback.conf"),
        "systemd-boot should still have linux entries: {joined}"
    );
    assert!(
        joined.contains("vmlinuz-linux-lts"),
        "systemd-boot should reference linux-lts kernel: {joined}"
    );
}

#[test]
fn multi_kernel_limine_creates_entries_for_each_kernel() {
    let mut state = make_state();
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 3; // Limine
    state.selected_kernels.insert("linux-lts".into());
    let device = "/dev/sda";
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        device,
        &storage_plan,
    );
    let joined = plan.commands.join("\n");
    assert!(
        joined.contains("vmlinuz-linux-lts"),
        "Limine should have entry for linux-lts: {joined}"
    );
    assert!(
        joined.contains("vmlinuz-linux"),
        "Limine should also have entry for linux: {joined}"
    );
}

#[test]
fn multi_kernel_sysconfig_uki_patches_all_presets() {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.firmware_uefi_override = Some(true); // UKI applies to UEFI only
    state.uki_enabled = true;
    state.bootloader_index = 0;
    state.selected_kernels.insert("linux-lts".into());
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state)
        .expect("auto plan should compile");
    let plan = ai::core::services::sysconfig::SysConfigService::build_plan(&state, &storage_plan);
    let joined = logged(&plan.commands);
    assert!(
        joined.contains("linux.preset"),
        "UKI should patch linux.preset: {joined}"
    );
    assert!(
        joined.contains("linux-lts.preset"),
        "UKI should patch linux-lts.preset: {joined}"
    );
    assert!(
        joined.contains("arch-linux-lts.efi"),
        "UKI should reference linux-lts UKI filename: {joined}"
    );
}

#[test]
fn kernel_artifacts_returns_correct_names() {
    let ka = ai::core::services::bootloader::kernel_artifacts("linux");
    assert_eq!(ka.vmlinuz, "vmlinuz-linux");
    assert_eq!(ka.initramfs, "initramfs-linux.img");
    assert_eq!(ka.initramfs_fallback, "initramfs-linux-fallback.img");
    assert_eq!(ka.uki_default, "arch-linux.efi");
    assert_eq!(ka.uki_fallback, "arch-linux-fallback.efi");
    assert_eq!(ka.preset, "linux.preset");

    let ka_lts = ai::core::services::bootloader::kernel_artifacts("linux-lts");
    assert_eq!(ka_lts.vmlinuz, "vmlinuz-linux-lts");
    assert_eq!(ka_lts.initramfs, "initramfs-linux-lts.img");
    assert_eq!(ka_lts.uki_default, "arch-linux-lts.efi");
    assert_eq!(ka_lts.preset, "linux-lts.preset");
}

#[test]
fn compute_swap_size_mib_formula() {
    use ai::common::utils::compute_swap_size_mib;

    // Tiny RAM (< 1 GiB) -> clamp to 1 GiB swap
    assert_eq!(compute_swap_size_mib(256), 1024);

    // 1 GiB RAM -> 1 GiB swap
    assert_eq!(compute_swap_size_mib(1024), 1024);

    // 4 GiB RAM -> 4 GiB swap
    assert_eq!(compute_swap_size_mib(4096), 4096);

    // 8 GiB RAM -> 8 GiB swap (boundary)
    assert_eq!(compute_swap_size_mib(8192), 8192);

    // 8.5 GiB RAM -> 8 GiB + half(0.5 GiB) = 8.25 GiB
    assert_eq!(compute_swap_size_mib(8704), 8448);

    // 10 GiB RAM -> 8 GiB + half(2 GiB) = 9 GiB
    assert_eq!(compute_swap_size_mib(10240), 9216);

    // 16 GiB RAM -> 8 + (16-8)/2 = 12 GiB swap
    assert_eq!(compute_swap_size_mib(16384), 12288);

    // 32 GiB RAM -> 8 + (32-8)/2 = 20 -> capped at 16 GiB
    assert_eq!(compute_swap_size_mib(32768), 16384);

    // 64 GiB RAM -> capped at 16 GiB
    assert_eq!(compute_swap_size_mib(65536), 16384);
}

// --- F06: the active experience mode alone decides packages and services ---

/// Non-dry-run state so pacstrap receives the planned list verbatim instead of
/// a list filtered by host `pacman -Si` lookups.
fn make_live_plan_state() -> ai::app::AppState {
    let mut state = ai::app::AppState::new(false);
    state.disks_selected_device = Some("/dev/sda".into());
    state
}

fn pacstrap_packages(state: &ai::app::AppState) -> std::collections::BTreeSet<String> {
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(state)
        .expect("storage plan should compile");
    let plan = ai::core::services::system::SystemService::build_pacstrap_plan(state, &storage_plan);
    let line = plan
        .commands
        .iter()
        .find(|c| c.contains(" -K /mnt "))
        .expect("pacstrap command present");
    let after = line.split(" -K /mnt ").nth(1).unwrap();
    let list = after.split(" ||").next().unwrap();
    list.split_whitespace().map(str::to_string).collect()
}

fn enabled_services(state: &ai::app::AppState) -> Vec<String> {
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(state)
        .expect("auto plan should compile");
    let sys = ai::core::services::sysconfig::SysConfigService::build_plan(state, &storage_plan);
    let users = ai::core::services::usersetup::UserSetupService::build_plan(state);
    sys.commands
        .iter()
        .chain(users.commands.iter())
        .filter_map(|c| c.as_shell()?.strip_prefix("systemctl --root=/mnt enable "))
        .map(str::to_string)
        .collect()
}

fn select_sshd_server(state: &mut ai::app::AppState) {
    state.selected_server_types.insert("sshd".into());
    state.selected_server_packages.insert(
        "sshd".into(),
        std::collections::BTreeSet::from(["openssh".to_string()]),
    );
}

/// Mirrors the desktop state that choosing Minimal clears. Graphics drivers are
/// deliberately kept (the real switch clears them too), so tests prove the active
/// profile itself drops drivers in Minimal rather than relying on empty state.
fn switch_to_minimal(state: &mut ai::app::AppState) {
    state.experience_mode_index = 1;
    state.selected_desktop_envs.clear();
    state.selected_env_packages.clear();
    state.selected_login_manager = None;
    state.login_manager_user_set = false;
}

#[test]
fn auto_layout_installs_the_tools_of_its_root_filesystem() {
    use ai::core::storage::AutoRootFilesystem;
    for (fs, tools, others) in [
        (
            AutoRootFilesystem::Btrfs,
            "btrfs-progs",
            ["xfsprogs", "e2fsprogs"],
        ),
        (
            AutoRootFilesystem::Ext4,
            "e2fsprogs",
            ["btrfs-progs", "xfsprogs"],
        ),
        (
            AutoRootFilesystem::Xfs,
            "xfsprogs",
            ["btrfs-progs", "e2fsprogs"],
        ),
    ] {
        let mut state = make_live_plan_state();
        state.auto_root_filesystem = fs;
        let pkgs = pacstrap_packages(&state);
        assert!(pkgs.contains(tools), "{fs:?}: {pkgs:?}");
        for other in others {
            assert!(!pkgs.contains(other), "{fs:?}: {pkgs:?}");
        }
    }
}

#[test]
fn profile_desktop_default_to_server_drops_login_manager_service() {
    let mut state = make_live_plan_state();
    state.experience_mode_index = 2;
    select_sshd_server(&mut state);

    let pkgs = pacstrap_packages(&state);
    let services = enabled_services(&state);

    assert!(pkgs.contains("openssh"), "{pkgs:?}");
    assert!(!pkgs.contains("sddm"), "{pkgs:?}");
    assert!(!pkgs.contains("plasma-meta"), "{pkgs:?}");
    assert!(services.contains(&"sshd".to_string()), "{services:?}");
    assert!(
        !services.contains(&"sddm".to_string()),
        "sddm is not installed in Server mode, so it must not be enabled: {services:?}"
    );
}

#[test]
fn profile_desktop_gnome_to_xorg_drops_gdm_service() {
    let mut state = make_live_plan_state();
    state.selected_desktop_envs = std::collections::BTreeSet::from(["GNOME".to_string()]);
    state.selected_env_packages.clear();
    state.selected_env_packages.insert(
        "GNOME".into(),
        std::collections::BTreeSet::from(["gnome".to_string(), "gnome-tweaks".to_string()]),
    );
    state.selected_login_manager = Some("gdm".into());
    state.experience_mode_index = 3;
    state.selected_xorg_types.insert("Xorg".into());
    state.selected_xorg_packages.insert(
        "Xorg".into(),
        std::collections::BTreeSet::from(["xorg-server".to_string()]),
    );

    let pkgs = pacstrap_packages(&state);
    let services = enabled_services(&state);

    assert!(pkgs.contains("xorg-server"), "{pkgs:?}");
    assert!(!pkgs.contains("gdm"), "{pkgs:?}");
    assert!(!pkgs.contains("gnome"), "{pkgs:?}");
    assert!(
        !services.contains(&"gdm".to_string()),
        "gdm is not installed in Xorg mode, so it must not be enabled: {services:?}"
    );
}

#[test]
fn profile_server_sshd_to_desktop_kde_drops_server_packages_and_sshd() {
    let mut state = make_live_plan_state();
    select_sshd_server(&mut state);
    state
        .selected_server_packages
        .get_mut("sshd")
        .unwrap()
        .insert("rsync".into());
    // The seeded KDE set ships openssh itself; drop it so the assertion isolates
    // the inactive server selection.
    state
        .selected_env_packages
        .get_mut("KDE Plasma")
        .unwrap()
        .remove("openssh");
    state.experience_mode_index = 0;

    let pkgs = pacstrap_packages(&state);
    let services = enabled_services(&state);

    assert!(pkgs.contains("plasma-meta"), "{pkgs:?}");
    assert!(pkgs.contains("sddm"), "{pkgs:?}");
    assert!(!pkgs.contains("openssh"), "{pkgs:?}");
    assert!(!pkgs.contains("rsync"), "{pkgs:?}");
    assert!(services.contains(&"sddm".to_string()), "{services:?}");
    assert!(
        !services.contains(&"sshd".to_string()),
        "server selections must not apply in Desktop mode: {services:?}"
    );
}

#[test]
fn profile_server_sshd_to_minimal_drops_openssh_and_sshd() {
    let mut state = make_live_plan_state();
    state.experience_mode_index = 2;
    select_sshd_server(&mut state);
    switch_to_minimal(&mut state);

    let pkgs = pacstrap_packages(&state);
    let services = enabled_services(&state);

    assert!(pkgs.contains("base"), "{pkgs:?}");
    assert!(
        services.contains(&"NetworkManager".to_string()),
        "service list must still be parsed: {services:?}"
    );
    assert!(!pkgs.contains("openssh"), "{pkgs:?}");
    assert!(
        !pkgs.contains("mesa"),
        "Minimal installs no drivers: {pkgs:?}"
    );
    assert!(!services.contains(&"sshd".to_string()), "{services:?}");
}

#[test]
fn profile_xorg_to_server_drops_xorg_packages() {
    let mut state = make_live_plan_state();
    state.experience_mode_index = 3;
    state.selected_xorg_types.insert("Xorg".into());
    state.selected_xorg_packages.insert(
        "Xorg".into(),
        std::collections::BTreeSet::from(["xorg-server".to_string(), "xorg-apps".to_string()]),
    );
    // The default driver set also contains xorg-server and drivers stay active
    // in Server mode; clear them so only the Xorg type selection is measured.
    state.selected_graphic_drivers.clear();
    state.experience_mode_index = 2;
    select_sshd_server(&mut state);

    let pkgs = pacstrap_packages(&state);
    let services = enabled_services(&state);

    assert!(pkgs.contains("openssh"), "{pkgs:?}");
    assert!(!pkgs.contains("xorg-server"), "{pkgs:?}");
    assert!(!pkgs.contains("xorg-apps"), "{pkgs:?}");
    assert!(services.contains(&"sshd".to_string()), "{services:?}");
    assert!(!services.contains(&"sddm".to_string()), "{services:?}");
}

#[test]
fn profile_inactive_selections_are_retained_and_restored() {
    let mut state = make_live_plan_state();
    let desktop_pkgs = pacstrap_packages(&state);
    let desktop_services = enabled_services(&state);
    assert!(desktop_pkgs.contains("sddm"), "{desktop_pkgs:?}");
    assert!(desktop_pkgs.contains("plasma-meta"), "{desktop_pkgs:?}");
    assert!(desktop_pkgs.contains("mesa"), "{desktop_pkgs:?}");
    assert!(desktop_services.contains(&"sddm".to_string()));

    state.experience_mode_index = 2;
    select_sshd_server(&mut state);
    let server_services = enabled_services(&state);
    assert!(server_services.contains(&"sshd".to_string()));
    assert!(!server_services.contains(&"sddm".to_string()));

    // Desktop selections survive the Server detour untouched in state.
    assert!(state.selected_desktop_envs.contains("KDE Plasma"));
    assert_eq!(state.selected_login_manager.as_deref(), Some("sddm"));

    state.experience_mode_index = 0;
    assert_eq!(pacstrap_packages(&state), desktop_pkgs);
    assert_eq!(enabled_services(&state), desktop_services);
    assert!(state.selected_server_types.contains("sshd"));

    state.experience_mode_index = 2;
    assert_eq!(enabled_services(&state), server_services);
}

#[test]
fn profile_additional_package_conflicts_ignore_inactive_selections() {
    let mut state = make_live_plan_state();
    assert!(
        state
            .check_additional_pkg_conflicts("plasma-meta")
            .is_some()
    );

    state.experience_mode_index = 2;
    select_sshd_server(&mut state);
    assert!(
        state
            .check_additional_pkg_conflicts("plasma-meta")
            .is_none(),
        "retained KDE packages are not installed in Server mode, so they cover nothing"
    );
    assert!(state.check_additional_pkg_conflicts("openssh").is_some());

    switch_to_minimal(&mut state);
    assert!(state.check_additional_pkg_conflicts("openssh").is_none());
}

#[test]
fn minimal_confirm_popup_shows_every_cleared_item() {
    use ratatui::{Terminal, backend::TestBackend};
    for (w, h) in [(80u16, 24u16), (60, 20)] {
        let mut state = ai::app::AppState::new(true);
        state.popup_kind = Some(ai::core::types::PopupKind::MinimalClearConfirm);
        state.popup_open = true;
        state.popup_items = vec!["Yes".into(), "No".into()];
        state.popup_visible_indices = vec![0, 1];
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| ai::render::draw(f, &mut state)).unwrap();
        let buf = terminal.backend().buffer();
        let screen: String = (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        for line in [
            "Clear Desktop/WM, packages, and Login Manager",
            "Clear the graphics driver selection",
        ] {
            assert!(screen.contains(line), "{w}x{h} missing {line:?}:\n{screen}");
        }
    }
}

// F05: passwords reach chpasswd only through the stdin of a structured step.

/// Every character a shell would interpret inside `bash -lc '…'` or `echo "…"`.
const SHELL_HOSTILE_PW: &str = "a$HOME b`id`c$(touch /tmp/pwned)d\\e\"f'g:h i";

fn credential_state(dry_run: bool) -> ai::app::AppState {
    let mut state = ai::app::AppState::new(dry_run);
    state.disks_selected_device = Some("/dev/sda".into());
    state.root_password = SHELL_HOSTILE_PW.into();
    state.root_password_confirm = SHELL_HOSTILE_PW.into();
    state.users.push(ai::core::types::UserAccount {
        username: "eve".into(),
        password: format!("user-{SHELL_HOSTILE_PW}"),
        password_hash: None,
        is_sudo: true,
    });
    state
}

fn credential_plan(state: &ai::app::AppState) -> Vec<ai::common::install_cmd::InstallCmd> {
    let storage_plan =
        ai::core::storage::planner::StoragePlanner::compile(state).expect("auto plan compiles");
    let mut cmds =
        ai::core::services::sysconfig::SysConfigService::build_plan(state, &storage_plan).commands;
    cmds.extend(ai::core::services::usersetup::UserSetupService::build_plan(state).commands);
    cmds
}

fn chpasswd_entries(cmds: &[ai::common::install_cmd::InstallCmd]) -> Vec<(String, String, String)> {
    cmds.iter()
        .filter_map(|c| match c {
            ai::common::install_cmd::InstallCmd::Chpasswd {
                target_root,
                entries,
            } => Some(
                entries
                    .iter()
                    .map(|(u, p)| (target_root.clone(), u.clone(), p.clone()))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn passwords_are_carried_verbatim_by_structured_chpasswd_steps() {
    let state = credential_state(false);
    let cmds = credential_plan(&state);
    assert_eq!(
        chpasswd_entries(&cmds),
        vec![
            ("/mnt".into(), "root".into(), SHELL_HOSTILE_PW.to_string()),
            (
                "/mnt".into(),
                "eve".into(),
                format!("user-{SHELL_HOSTILE_PW}")
            ),
        ]
    );
}

#[test]
fn no_shell_step_contains_a_password_or_an_echo_to_chpasswd() {
    for dry_run in [false, true] {
        let state = credential_state(dry_run);
        for cmd in credential_plan(&state) {
            let Some(shell) = cmd.as_shell() else {
                continue;
            };
            assert!(!shell.contains("chpasswd"), "{shell}");
            assert!(!shell.contains("pwned"), "{shell}");
            assert!(!shell.contains("$HOME b"), "{shell}");
        }
    }
}

#[test]
fn credential_steps_log_without_secrets() {
    let joined = logged(&credential_plan(&credential_state(false)));
    assert!(
        joined.contains("arch-chroot '/mnt' chpasswd (stdin: root:<REDACTED>)"),
        "{joined}"
    );
    assert!(
        joined.contains("arch-chroot '/mnt' chpasswd (stdin: eve:<REDACTED>)"),
        "{joined}"
    );
    for fragment in ["pwned", "$HOME b", "`id`", "user-a"] {
        assert!(!joined.contains(fragment), "{fragment} leaked: {joined}");
    }
}

#[test]
fn dry_run_and_live_plan_the_same_credential_steps() {
    let live = credential_plan(&credential_state(false));
    let dry = credential_plan(&credential_state(true));
    assert_eq!(logged(&live), logged(&dry));
    assert_eq!(chpasswd_entries(&live), chpasswd_entries(&dry));
}

// ── F03: btrfs root subvolume reaches non-GRUB kernel cmdlines ──

const PRESET_FLAT: usize = 0;
const PRESET_STANDARD: usize = 1;
const PRESET_EXTENDED: usize = 2;

fn btrfs_state(preset: usize, bootloader: usize, uki: bool, luks: bool) -> ai::app::AppState {
    let mut state = make_state();
    state.disks_selected_device = Some("/dev/sda".into());
    state.firmware_uefi_override = Some(true);
    state.btrfs_subvolume_preset = preset;
    state.bootloader_index = bootloader;
    state.uki_enabled = uki;
    if luks {
        state.disk_encryption_type_index = 1;
        set_luks_passphrase(&mut state);
    }
    state
}

fn bootloader_cmds(state: &ai::app::AppState) -> String {
    let storage_plan =
        ai::core::storage::planner::StoragePlanner::compile(state).expect("plan should compile");
    ai::core::services::bootloader::BootloaderService::build_plan(state, "/dev/sda", &storage_plan)
        .commands
        .join("\n")
}

fn sysconfig_cmds(state: &ai::app::AppState) -> String {
    let storage_plan =
        ai::core::storage::planner::StoragePlanner::compile(state).expect("plan should compile");
    logged(
        &ai::core::services::sysconfig::SysConfigService::build_plan(state, &storage_plan).commands,
    )
}

/// Every kernel-options `echo` ends in `rw rootflags=subvol=@` and none is left without it.
fn assert_rootflags_on_every_cmdline(joined: &str, ctx: &str) {
    assert!(
        joined.contains(" rw rootflags=subvol=@\""),
        "{ctx}: missing rootflags=subvol=@: {joined}"
    );
    assert!(
        !joined.contains(" rw\""),
        "{ctx}: a cmdline variant lacks rootflags: {joined}"
    );
    assert!(
        !joined.contains("rootflags=subvol=@ rootflags"),
        "{ctx}: rootflags duplicated: {joined}"
    );
    assert!(
        !joined.contains("rootflags=subvol=@home") && !joined.contains("rootflags=subvol=@var_log"),
        "{ctx}: wrong subvolume chosen as root: {joined}"
    );
}

#[test]
fn btrfs_subvol_systemd_boot_entries_carry_rootflags() {
    for preset in [PRESET_STANDARD, PRESET_EXTENDED] {
        for luks in [false, true] {
            let joined = bootloader_cmds(&btrfs_state(preset, 0, false, luks));
            let ctx = format!("systemd-boot preset={preset} luks={luks}");
            assert!(
                joined.contains("loader/entries/arch.conf"),
                "{ctx}: {joined}"
            );
            assert_rootflags_on_every_cmdline(&joined, &ctx);
            if luks {
                assert!(
                    joined.contains(
                        "rd.luks.name=$luksuuid=$mapper root=$rootdev rw rootflags=subvol=@\""
                    ) && joined.contains(
                        "cryptdevice=UUID=$luksuuid:$mapper root=$rootdev rw rootflags=subvol=@\""
                    ),
                    "{ctx}: both LUKS variants need rootflags: {joined}"
                );
            }
            assert!(joined.contains("rootdev=\"${rootdev%%"), "{ctx}: {joined}");
        }
    }
}

#[test]
fn btrfs_subvol_limine_non_uki_cmdline_carries_rootflags() {
    for preset in [PRESET_STANDARD, PRESET_EXTENDED] {
        for luks in [false, true] {
            let joined = bootloader_cmds(&btrfs_state(preset, 3, false, luks));
            let ctx = format!("limine preset={preset} luks={luks}");
            assert!(joined.contains("cmdline: $OPTS"), "{ctx}: {joined}");
            assert_rootflags_on_every_cmdline(&joined, &ctx);
        }
    }
}

#[test]
fn btrfs_subvol_efistub_non_uki_nvram_cmdline_carries_rootflags() {
    for preset in [PRESET_STANDARD, PRESET_EXTENDED] {
        for luks in [false, true] {
            let joined = bootloader_cmds(&btrfs_state(preset, 2, false, luks));
            let ctx = format!("efistub preset={preset} luks={luks}");
            assert!(joined.contains("efibootmgr --create"), "{ctx}: {joined}");
            assert_rootflags_on_every_cmdline(&joined, &ctx);
        }
    }
}

/// Runs generated bootloader commands on the host against stub tools. `/boot` and `/etc` are
/// rewritten into a temp dir; `findmnt` reports a btrfs root on `@` (nothing for `/` when
/// `fail_root` is set), `efibootmgr` appends its arguments to `efibootmgr.log`.
#[cfg(unix)]
struct BootSandbox {
    tmp: tempfile::TempDir,
}

#[cfg(unix)]
impl BootSandbox {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        for dir in [
            "bin",
            "boot/loader/entries",
            "boot/EFI/Linux",
            "etc/default",
        ] {
            std::fs::create_dir_all(tmp.path().join(dir)).expect("mkdir");
        }
        let bin = tmp.path().join("bin");
        let stub = |name: &str, body: &str| {
            support::write_exec(&bin.join(name), &format!("#!/bin/bash\n{body}\n"));
        };
        stub("arch-chroot", "exec bash --norc --noprofile -c \"$4\"");
        stub(
            "findmnt",
            "if [ \"${!#}\" != / ]; then echo /dev/sda1; exit 0; fi; \
             [ \"$FAIL_ROOT\" = 1 ] && exit 1; \
             if [ \"$ENC\" = 1 ]; then echo '/dev/mapper/cryptroot[/@]'; else echo '/dev/sda2[/@]'; fi",
        );
        stub(
            "blkid",
            "if [ \"$ENC\" = 1 ] && [ \"${!#}\" = /dev/sda2 ]; then echo LUKS-UUID; else echo FS-UUID; fi",
        );
        stub(
            "cryptsetup",
            "[ \"$ENC\" = 1 ] || exit 1; echo '  device:  /dev/sda2'",
        );
        // The encrypted options script resolves the root to its dm node and reads the mapper
        // name from sysfs.
        stub(
            "realpath",
            "if [ \"${!#}\" = /dev/mapper/cryptroot ]; then echo /dev/dm-0; else echo \"${!#}\"; fi",
        );
        stub(
            "cat",
            "if [ \"$1\" = /sys/class/block/dm-0/dm/name ]; then echo cryptroot; \
             else exec /usr/bin/cat \"$@\"; fi",
        );
        stub(
            "lsblk",
            "case \"$2\" in pkname) echo sda;; PARTN) echo 1;; PARTUUID) echo part-uuid;; esac",
        );
        stub("mountpoint", "exit 0");
        stub(
            "efibootmgr",
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'",
                tmp.path().join("efibootmgr.log").display()
            ),
        );
        std::fs::write(
            tmp.path().join("etc/mkinitcpio.conf"),
            "HOOKS=(base systemd autodetect modconf block sd-encrypt filesystems fsck)\n",
        )
        .expect("mkinitcpio.conf");
        std::fs::write(
            tmp.path().join("etc/default/grub"),
            "GRUB_CMDLINE_LINUX=\"\"\n",
        )
        .expect("default/grub");
        Self { tmp }
    }

    fn file(&self, rel: &str) -> std::path::PathBuf {
        self.tmp.path().join(rel)
    }

    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.file(rel)).ok()
    }

    /// Runs one `arch-chroot /mnt bash -lc '…'` command; returns whether it succeeded.
    fn run(&self, cmd: &str, luks: bool, fail_root: bool) -> bool {
        let root = self.tmp.path().display().to_string();
        let cmd = cmd
            .replace("/etc/", &format!("{root}/etc/"))
            .replace("/boot", &format!("{root}/boot"));
        let path = format!("{root}/bin:{}", std::env::var("PATH").unwrap_or_default());
        std::process::Command::new("bash")
            .args(["--norc", "--noprofile", "-c", &cmd])
            .env("PATH", path)
            .env("ENC", if luks { "1" } else { "0" })
            .env("FAIL_ROOT", if fail_root { "1" } else { "0" })
            .output()
            .expect("run bash")
            .status
            .success()
    }
}

/// The bootloader commands that compute kernel options and write them somewhere.
fn option_writers(state: &ai::app::AppState, marker: &str) -> Vec<String> {
    let storage_plan =
        ai::core::storage::planner::StoragePlanner::compile(state).expect("plan should compile");
    let cmds = ai::core::services::bootloader::BootloaderService::build_plan(
        state,
        "/dev/sda",
        &storage_plan,
    )
    .commands;
    let writers: Vec<String> = cmds
        .into_iter()
        .filter(|c| c.contains("OPTS=$(") && c.contains(marker))
        .collect();
    assert!(!writers.is_empty(), "no command writes {marker}");
    writers
}

/// Executes the systemd-boot, Limine, EFISTUB-NVRAM and GRUB (LUKS) option writers: what they
/// write carries the btrfs root's `rootflags`, and when the root cannot be resolved each one
/// fails before writing anything (the `OPTS=$(…) || exit 1` guards).
#[cfg(unix)]
#[test]
fn executed_option_writers_carry_rootflags_and_stop_without_a_root() {
    // (bootloader, marker in the writer command, where the options end up)
    let cases: [(usize, &str, &[&str]); 3] = [
        (
            0,
            "loader/entries/",
            &[
                "boot/loader/entries/arch.conf",
                "boot/loader/entries/arch-fallback.conf",
            ],
        ),
        (3, "limine.conf", &["boot/limine.conf"]),
        (2, "efibootmgr --create", &["efibootmgr.log"]),
    ];
    for luks in [false, true] {
        for (bootloader, marker, outputs) in cases {
            let ctx = format!("bootloader={bootloader} luks={luks}");
            let writers = option_writers(
                &btrfs_state(PRESET_STANDARD, bootloader, false, luks),
                marker,
            );

            let ok = BootSandbox::new();
            for cmd in &writers {
                assert!(ok.run(cmd, luks, false), "{ctx}: {cmd}");
            }
            for out in outputs {
                let text = ok
                    .read(out)
                    .unwrap_or_else(|| panic!("{ctx}: {out} not written"));
                assert!(
                    text.contains("rw rootflags=subvol=@"),
                    "{ctx}: {out}: {text}"
                );
                if bootloader == 2 {
                    assert_eq!(text.matches("--create").count(), 2, "{ctx}: {text}");
                }
            }

            let failing = BootSandbox::new();
            for cmd in &writers {
                assert!(
                    !failing.run(cmd, luks, true),
                    "{ctx}: ran without a root: {cmd}"
                );
            }
            for out in outputs {
                // The NVRAM script lists entries (a bare `efibootmgr`) before computing options.
                let text = failing.read(out).unwrap_or_default();
                let written = if bootloader == 2 {
                    text.contains("--create")
                } else {
                    !text.is_empty()
                };
                assert!(!written, "{ctx}: {out}: {text}");
            }
        }
    }

    let writers = option_writers(
        &btrfs_state(PRESET_FLAT, 1, false, true),
        "GRUB_CMDLINE_LINUX",
    );
    let ok = BootSandbox::new();
    assert!(writers.iter().all(|c| ok.run(c, true, false)));
    let grub = ok.read("etc/default/grub").unwrap();
    assert!(grub.contains("rd.luks.name=LUKS-UUID=cryptroot"), "{grub}");
    let failing = BootSandbox::new();
    assert!(writers.iter().all(|c| !failing.run(c, true, true)));
    assert_eq!(
        failing.read("etc/default/grub").unwrap(),
        "GRUB_CMDLINE_LINUX=\"\"\n"
    );
}

/// Best-effort on BIOS has no ESP, so with LUKS `/boot` lies inside the encrypted root and
/// grub-install refuses to run unless GRUB_ENABLE_CRYPTODISK=y is set first. On UEFI the
/// FAT ESP at /boot holds GRUB's files and nothing needs unlocking.
#[cfg(unix)]
#[test]
fn grub_enables_cryptodisk_only_when_boot_is_inside_luks() {
    let plan_for = |uefi: bool, luks: bool| {
        let mut state = btrfs_state(PRESET_STANDARD, 1, false, luks);
        state.firmware_uefi_override = Some(uefi);
        let storage =
            ai::core::storage::planner::StoragePlanner::compile(&state).expect("plan compiles");
        let cmds = ai::core::services::bootloader::BootloaderService::build_plan(
            &state, "/dev/sda", &storage,
        )
        .commands;
        (storage.boot_dir_encrypted(), cmds)
    };
    for (uefi, luks, expected) in [
        (false, true, true),
        (false, false, false),
        (true, true, false),
    ] {
        let ctx = format!("uefi={uefi} luks={luks}");
        let (encrypted_boot, cmds) = plan_for(uefi, luks);
        assert_eq!(encrypted_boot, expected, "{ctx}");
        let enable = cmds
            .iter()
            .position(|c| c.contains("GRUB_ENABLE_CRYPTODISK"));
        let install = cmds.iter().position(|c| c.contains("grub-install"));
        assert!(install.is_some(), "{ctx}: {cmds:?}");
        if expected {
            assert!(
                matches!((enable, install), (Some(e), Some(i)) if e < i),
                "{ctx}: {cmds:?}"
            );
        } else {
            assert_eq!(enable, None, "{ctx}: {cmds:?}");
        }
    }

    // Executed against Arch's default line (commented out) and against a file without it.
    let (_, cmds) = plan_for(false, true);
    let enable = cmds
        .iter()
        .find(|c| c.contains("GRUB_ENABLE_CRYPTODISK"))
        .expect("cryptodisk step");
    for before in [
        "GRUB_CMDLINE_LINUX=\"\"\n#GRUB_ENABLE_CRYPTODISK=y\nGRUB_TIMEOUT=5\n",
        "GRUB_CMDLINE_LINUX=\"\"\n",
    ] {
        let sandbox = BootSandbox::new();
        std::fs::write(sandbox.file("etc/default/grub"), before).expect("write default/grub");
        assert!(sandbox.run(enable, true, false), "{enable}");
        let after = sandbox.read("etc/default/grub").expect("default/grub");
        assert_eq!(
            after
                .lines()
                .filter(|l| l.contains("GRUB_ENABLE_CRYPTODISK"))
                .collect::<Vec<_>>(),
            ["GRUB_ENABLE_CRYPTODISK=y"],
            "{after}"
        );
        assert!(after.starts_with("GRUB_CMDLINE_LINUX=\"\"\n"), "{after}");
    }
}

/// Runs the generated EFISTUB startup.nsh writer and post hook writer in a sandbox:
/// `arch-chroot`, `findmnt`, `blkid` and `cryptsetup` are stubs on a private PATH, and
/// `/boot`, `/etc` and `/usr/local/sbin` are rewritten into a temp dir, so nothing on the
/// host is read or written. Returns (startup.nsh kernel line, post hook path, helper path,
/// sandbox).
#[cfg(unix)]
fn run_efistub_writers(preset: usize, luks: bool) -> (String, String, String, tempfile::TempDir) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().to_str().expect("utf-8 temp path").to_string();
    let bin = tmp.path().join("bin");
    for dir in ["bin", "boot", "etc", "sbin"] {
        std::fs::create_dir_all(tmp.path().join(dir)).expect("mkdir");
    }
    let stub = |name: &str, body: &str| {
        let path = bin.join(name);
        support::write_exec(&path, &format!("#!/bin/bash\n{body}\n"));
    };
    // arch-chroot /mnt bash -lc '<script>': run the script without login profiles.
    stub("arch-chroot", "exec bash --norc --noprofile -c \"$4\"");
    stub(
        "findmnt",
        "if [ \"$ENC\" = 1 ]; then echo '/dev/mapper/cryptroot[/@]'; else echo '/dev/sda2[/@]'; fi",
    );
    stub(
        "blkid",
        "if [ \"$ENC\" = 1 ] && [ \"${!#}\" = /dev/sda2 ]; then echo LUKS-UUID; else echo FS-UUID; fi",
    );
    stub(
        "cryptsetup",
        "[ \"$ENC\" = 1 ] || exit 1; echo '  device:  /dev/sda2'",
    );
    // The encrypted options script resolves the root to its dm node and reads the mapper
    // name from sysfs.
    stub(
        "realpath",
        "if [ \"${!#}\" = /dev/mapper/cryptroot ]; then echo /dev/dm-0; else echo \"${!#}\"; fi",
    );
    stub(
        "cat",
        "if [ \"$1\" = /sys/class/block/dm-0/dm/name ]; then echo cryptroot; \
         else exec /usr/bin/cat \"$@\"; fi",
    );
    std::fs::write(
        tmp.path().join("etc/mkinitcpio.conf"),
        "HOOKS=(base systemd autodetect modconf block sd-encrypt filesystems fsck)\n",
    )
    .expect("mkinitcpio.conf");
    for f in ["vmlinuz-linux", "initramfs-linux.img"] {
        std::fs::write(tmp.path().join("boot").join(f), f).expect("kernel artifact");
    }

    let helper = ai::core::services::bootloader::EFISTUB_REFRESH_HELPER;
    let sandboxed = |cmd: &str| {
        cmd.replace(helper, &format!("{root}/sbin/archinstall-efistub-refresh"))
            .replace("/usr/local/sbin", &format!("{root}/sbin"))
            .replace("/etc/", &format!("{root}/etc/"))
            .replace("/boot", &format!("{root}/boot"))
    };
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run = |cmd: &str| {
        let out = std::process::Command::new("bash")
            .args(["--norc", "--noprofile", "-c", cmd])
            .env("PATH", &path)
            .env("ENC", if luks { "1" } else { "0" })
            .output()
            .expect("run bash");
        assert!(
            out.status.success(),
            "{cmd}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    };

    let state = btrfs_state(preset, 2, false, luks);
    let storage_plan =
        ai::core::storage::planner::StoragePlanner::compile(&state).expect("plan should compile");
    let cmds = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        "/dev/sda",
        &storage_plan,
    )
    .commands;
    let writers: Vec<&String> = cmds.iter().filter(|c| c.contains(helper)).collect();
    assert_eq!(writers.len(), 2, "helper writer and hook writer: {cmds:#?}");
    for cmd in writers {
        run(&sandboxed(cmd));
    }

    let nsh = std::fs::read_to_string(tmp.path().join("boot/startup.nsh")).expect("startup.nsh");
    let kernel_line = nsh
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("%d:"))
        .unwrap_or_else(|| panic!("no kernel line in startup.nsh:\n{nsh}"))
        .to_string();
    let hook = tmp.path().join("etc/initcpio/post/archinstall-efistub");
    let helper_path = format!("{root}/sbin/archinstall-efistub-refresh");
    (kernel_line, hook.display().to_string(), helper_path, tmp)
}

#[cfg(unix)]
#[test]
fn btrfs_subvol_efistub_startup_nsh_and_hook_carry_rootflags() {
    for luks in [false, true] {
        let (line, hook, helper, tmp) = run_efistub_writers(PRESET_STANDARD, luks);
        let ctx = format!("luks={luks}: {line}");
        assert!(!line.contains('$'), "{ctx}");
        assert_eq!(line.matches("rootflags=subvol=@").count(), 1, "{ctx}");
        let root = if luks {
            " rd.luks.name=LUKS-UUID=cryptroot root=/dev/mapper/cryptroot rw rootflags=subvol=@ "
        } else {
            " root=UUID=FS-UUID rw rootflags=subvol=@ "
        };
        assert!(line.contains(root), "{ctx}");
        assert!(
            line.contains("initrd=%d:\\EFI\\Linux\\initramfs-linux.img"),
            "{ctx}"
        );

        // mkinitcpio runs the post hook after each rebuild, whatever package caused it, with the
        // kernel and image paths as arguments and none of the install-time state.
        let hook_text = std::fs::read_to_string(&hook).expect("post hook");
        assert!(
            hook_text.contains(&format!("exec {helper}\n")),
            "{hook_text}"
        );
        let nsh = tmp.path().join("boot/startup.nsh");
        let before = std::fs::read_to_string(&nsh).expect("startup.nsh");
        std::fs::remove_file(&nsh).expect("rm startup.nsh");
        let out = std::process::Command::new(&hook)
            .args(["/boot/vmlinuz-linux", "/boot/initramfs-linux.img"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .expect("run post hook");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(std::fs::read_to_string(&nsh).expect("refreshed"), before);
    }
}

#[cfg(unix)]
#[test]
fn flat_efistub_startup_nsh_has_root_but_no_rootflags() {
    let (line, _, _, _tmp) = run_efistub_writers(PRESET_FLAT, false);
    assert!(line.contains(" root=UUID=FS-UUID rw "), "{line}");
    assert!(!line.contains("rootflags"), "{line}");
    assert!(!line.contains('$'), "{line}");
}

#[test]
fn btrfs_subvol_uki_kernel_cmdline_carries_rootflags_before_mkinitcpio() {
    for bootloader in [0, 2, 3] {
        for preset in [PRESET_STANDARD, PRESET_EXTENDED] {
            for luks in [false, true] {
                let joined = sysconfig_cmds(&btrfs_state(preset, bootloader, true, luks));
                let ctx = format!("uki bootloader={bootloader} preset={preset} luks={luks}");
                let cmdline_at = joined
                    .find("> /etc/kernel/cmdline")
                    .unwrap_or_else(|| panic!("{ctx}: no /etc/kernel/cmdline: {joined}"));
                let mkinitcpio_at = joined
                    .find("mkinitcpio -P")
                    .unwrap_or_else(|| panic!("{ctx}: no mkinitcpio -P: {joined}"));
                assert!(
                    cmdline_at < mkinitcpio_at,
                    "{ctx}: cmdline must be written before mkinitcpio builds the UKI"
                );
                assert_rootflags_on_every_cmdline(&joined, &ctx);
            }
        }
    }
}

#[test]
fn btrfs_flat_cmdlines_have_no_rootflags() {
    for luks in [false, true] {
        for bootloader in [0, 2, 3] {
            let joined = bootloader_cmds(&btrfs_state(PRESET_FLAT, bootloader, false, luks));
            assert!(
                !joined.contains("rootflags"),
                "flat bootloader={bootloader} luks={luks}: {joined}"
            );
            assert!(
                joined.contains(" rw\""),
                "flat should keep plain options: {joined}"
            );
        }
        let joined = sysconfig_cmds(&btrfs_state(PRESET_FLAT, 0, true, luks));
        assert!(joined.contains("/etc/kernel/cmdline"), "{joined}");
        assert!(
            !joined.contains("rootflags"),
            "flat uki luks={luks}: {joined}"
        );
    }
}

#[test]
fn btrfs_subvol_grub_plan_is_unchanged() {
    // grub-mkconfig adds rootflags=subvol= itself, so GRUB output must not depend on the preset.
    for luks in [false, true] {
        let flat = bootloader_cmds(&btrfs_state(PRESET_FLAT, 1, false, luks));
        for preset in [PRESET_STANDARD, PRESET_EXTENDED] {
            let subvol = bootloader_cmds(&btrfs_state(preset, 1, false, luks));
            assert!(
                !subvol.contains("rootflags"),
                "grub preset={preset}: {subvol}"
            );
            assert_eq!(
                flat, subvol,
                "grub plan changed for preset={preset} luks={luks}"
            );
        }
        if luks {
            assert!(flat.contains("GRUB_CMDLINE_LINUX"), "{flat}");
        }
    }
}

fn pre_mounted_plan(root_subvol: Option<&str>) -> ai::core::storage::StoragePlan {
    use ai::core::storage::{PlannedMount, StorageMode, StoragePlan};
    StoragePlan {
        devices: vec![],
        mounts: vec![
            PlannedMount {
                source: "/dev/sda2".into(),
                target: "/mnt".into(),
                fstype: "btrfs".into(),
                options: root_subvol
                    .map(|s| vec![format!("subvol={s}")])
                    .unwrap_or_default(),
                is_swap: false,
                subvolume: root_subvol.map(str::to_string),
            },
            PlannedMount {
                source: "/dev/sda1".into(),
                target: "/mnt/boot".into(),
                fstype: "vfat".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            },
        ],
        mode: StorageMode::PreMounted,
        existing_luks: Vec::new(),
        stacks: vec![],
    }
}

#[test]
fn btrfs_pre_mounted_findmnt_subvol_is_normalised() {
    let plan = pre_mounted_plan(Some("/@"));
    assert_eq!(plan.root_subvolume(), Ok(Some("@".to_string())));
    let state = btrfs_state(PRESET_FLAT, 0, false, false);
    let joined = ai::core::services::bootloader::BootloaderService::build_plan(&state, "", &plan)
        .commands
        .join("\n");
    assert_rootflags_on_every_cmdline(&joined, "pre-mounted subvol=/@");
    assert!(!joined.contains("subvol=/@"), "{joined}");
}

#[test]
fn btrfs_unsafe_root_subvolume_is_rejected_loudly() {
    let plan = pre_mounted_plan(Some("/@$(reboot)"));
    assert!(plan.root_subvolume().is_err());
    assert!(
        plan.validate()
            .iter()
            .any(|e| e.message.contains("Root btrfs subvolume name")),
        "validation must block the install: {:?}",
        plan.validate()
    );
    let state = btrfs_state(PRESET_FLAT, 0, false, false);
    let joined = ai::core::services::bootloader::BootloaderService::build_plan(&state, "", &plan)
        .commands
        .join("\n");
    assert!(
        !joined.contains("reboot"),
        "unsafe name leaked into script: {joined}"
    );
    assert!(joined.contains("OPTS=$("), "{joined}");
    assert!(joined.contains(") || exit 1;"), "{joined}");
}

fn grub_cmds_with_esp_at(esp_target: &str, uefi: bool) -> String {
    let mut plan = pre_mounted_plan(None);
    plan.mounts[1].target = esp_target.into();
    let mut state = make_state();
    state.firmware_uefi_override = Some(uefi);
    state.bootloader_index = 1;
    ai::core::services::bootloader::BootloaderService::build_plan(&state, "/dev/sda", &plan)
        .commands
        .join("\n")
}

#[test]
fn grub_uefi_reads_its_config_from_boot_for_any_esp_mountpoint() {
    for (target, esp) in [("/mnt/boot", "/boot"), ("/mnt/efi", "/efi")] {
        let joined = grub_cmds_with_esp_at(target, true);
        assert!(
            joined.contains(&format!(
                "grub-install --target=x86_64-efi --efi-directory={esp} --boot-directory=/boot"
            )),
            "{target}: {joined}"
        );
        assert!(
            joined.contains("grub-mkconfig -o /boot/grub/grub.cfg"),
            "{target}: {joined}"
        );
        assert!(!joined.contains("/efi/grub/grub.cfg"), "{target}: {joined}");
    }
}

#[test]
fn grub_bios_reads_its_config_from_boot_even_with_an_efi_mount() {
    for target in ["/mnt/boot", "/mnt/efi"] {
        let joined = grub_cmds_with_esp_at(target, false);
        assert!(
            joined.contains("grub-install --target=i386-pc --boot-directory=/boot /dev/sda"),
            "{target}: {joined}"
        );
        assert!(
            joined.contains("grub-mkconfig -o /boot/grub/grub.cfg"),
            "{target}: {joined}"
        );
        assert!(!joined.contains("/efi/grub"), "{target}: {joined}");
    }
}

/// Runs the `arch-chroot /mnt bash -lc '<inner>'` command `cmd` on the host with `/etc` moved
/// under `root`.
fn run_chroot_cmd_under(cmd: &str, root: &std::path::Path) {
    let inner = cmd
        .strip_prefix("arch-chroot /mnt bash -lc '")
        .and_then(|c| c.strip_suffix('\''))
        .expect("chroot command")
        .replace("'\\''", "'")
        .replace("/etc/", &format!("{}/etc/", root.display()));
    let status = std::process::Command::new("bash")
        .args(["-c", &inner])
        .status()
        .expect("bash");
    assert!(status.success(), "{inner}");
}

#[test]
fn efistub_uki_post_hook_copies_the_rebuilt_uki_to_the_removable_media_path() {
    // Earlier releases wrote the fallback hook through an unquoted heredoc, so `$f` was
    // expanded (to nothing) while installing and the hook never copied anything. The hook was
    // also a pacman hook on kernel packages only; mkinitcpio now runs it after every rebuild.
    let mut state = make_state(); // UEFI
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 2;
    state.firmware_uefi_override = Some(true); // UKI applies to UEFI only
    state.uki_enabled = true;
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state).unwrap();
    let esp = storage_plan.esp_chroot_mountpoint().to_string();
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        "/dev/sda",
        &storage_plan,
    );
    let hook_name = ai::core::services::bootloader::UKI_FALLBACK_POST_HOOK;
    let cmd = plan
        .commands
        .iter()
        .find(|c| c.contains(hook_name))
        .expect("UKI post hook command");

    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let esp_dir = root.join(format!(".{esp}"));
    std::fs::create_dir_all(esp_dir.join("EFI/Linux")).unwrap();
    // The hook names the ESP by its chroot path; map it under the temporary root.
    run_chroot_cmd_under(
        &cmd.replace(&format!(" {esp}/"), &format!(" {}/", esp_dir.display())),
        root,
    );
    let hook = root.join(format!("etc/initcpio/post/{hook_name}"));
    let text = std::fs::read_to_string(&hook).unwrap();
    assert!(text.contains("\"$f\""), "{text}");

    let run_hook = || {
        std::process::Command::new(&hook)
            .args(["/boot/vmlinuz-linux", "/boot/initramfs-linux.img", "uki"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap()
    };
    // Without a UKI there is nothing to boot: the hook fails so mkinitcpio reports it.
    let out = run_hook();
    assert!(!out.status.success(), "{text}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no UKI"),
        "{out:?}"
    );

    std::fs::write(esp_dir.join("EFI/Linux/arch-linux.efi"), b"uki").unwrap();
    let out = run_hook();
    assert!(out.status.success(), "{out:?}");
    let copied = std::fs::read(esp_dir.join("EFI/BOOT/BOOTX64.EFI")).unwrap();
    assert_eq!(copied, b"uki");
}

/// A directory of stub commands (`name` → shell body) to put first on PATH.
fn stub_bin(dir: &std::path::Path, stubs: &[(&str, &str)]) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    for (name, body) in stubs {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Runs the inner script of an `arch-chroot /mnt bash -lc '…'` command with `bin` first on PATH.
fn run_chroot_inner(cmd: &str, bin: &std::path::Path) -> (bool, String) {
    let inner = cmd
        .strip_prefix("arch-chroot /mnt bash -lc '")
        .and_then(|c| c.strip_suffix('\''))
        .expect("chroot command")
        .replace("'\\''", "'");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = std::process::Command::new("bash")
        .args(["-c", &inner])
        .env("PATH", path)
        .output()
        .expect("bash");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr),
    )
}

#[test]
fn efistub_without_uki_fails_when_no_firmware_entry_is_created() {
    // Earlier releases warned and completed; the only remaining path, startup.nsh, needs a
    // UEFI shell, so the installed system did not boot.
    let mut state = make_state(); // UEFI
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 2;
    let storage_plan = ai::core::storage::planner::StoragePlanner::compile(&state).unwrap();
    let plan = ai::core::services::bootloader::BootloaderService::build_plan(
        &state,
        "/dev/sda",
        &storage_plan,
    );
    let register = plan
        .commands
        .iter()
        .find(|c| c.contains("efibootmgr --create") && c.contains("registered="))
        .expect("registration command");

    let base = std::env::temp_dir().join(format!("ai-efistub-reg-{}", std::process::id()));
    let common: [(&str, &str); 4] = [
        ("mountpoint", "exit 0"),
        ("findmnt", "echo /dev/vda2"),
        (
            "lsblk",
            "case \"$*\" in *pkname*) echo vda;; *PARTN*) echo 1;; *) echo x;; esac",
        ),
        ("blkid", "echo 1234-abcd"),
    ];
    let failing = base.join("failing");
    stub_bin(&failing, &common);
    stub_bin(
        &failing,
        &[(
            "efibootmgr",
            "case \"$*\" in *--create*) exit 5;; esac; exit 0",
        )],
    );
    let (ok, out) = run_chroot_inner(register, &failing);
    assert!(
        !ok && out.contains("no firmware boot entry was created"),
        "{out}"
    );

    let working = base.join("working");
    stub_bin(&working, &common);
    stub_bin(&working, &[("efibootmgr", "exit 0")]);
    let (ok, out) = run_chroot_inner(register, &working);
    assert!(ok, "{out}");
    std::fs::remove_dir_all(&base).ok();
}

/// Best-effort state for `bootloader` on an `label` disk at `device`, with swap.
fn auto_label_state(uefi: bool, bootloader: usize, label: &str, device: &str) -> ai::app::AppState {
    let mut state = make_state();
    state.disks_selected_device = Some(device.into());
    state.firmware_uefi_override = Some(uefi);
    state.bootloader_index = bootloader;
    state.disks_label = Some(label.into());
    state.swap_enabled = true;
    state.swap_size_mib = 512;
    state
}

/// (uefi, bootloader) pairs whose Best-effort layouts differ: GRUB on BIOS, Limine on BIOS
/// (FAT /boot) and UEFI (ESP).
const AUTO_LAYOUT_CASES: [(bool, usize); 3] = [(false, 1), (false, 3), (true, 0)];

/// parted's msdos `mkpart` takes a partition type where GPT takes a name, and msdos has no
/// BIOS boot partition type; GRUB and Limine use the gap after the MBR instead.
#[test]
fn auto_layout_on_msdos_uses_primary_partitions_without_a_bios_boot_partition() {
    use ai::core::storage::{PartitionFlag, PartitionRole};
    for (uefi, bootloader) in AUTO_LAYOUT_CASES {
        let ctx = format!("uefi={uefi} bootloader={bootloader}");
        let state = auto_label_state(uefi, bootloader, "msdos", "/dev/sda");
        let plan =
            ai::core::storage::planner::StoragePlanner::compile(&state).unwrap_or_else(|e| {
                panic!(
                    "{ctx}: {:?}",
                    e.iter().map(|e| &e.message).collect::<Vec<_>>()
                )
            });
        let parts = &plan.devices[0].partitions;
        let roles: Vec<&PartitionRole> = parts.iter().map(|p| &p.role).collect();
        let expected: &[PartitionRole] = if uefi || bootloader == 3 {
            &[PartitionRole::Esp, PartitionRole::Swap, PartitionRole::Root]
        } else {
            &[PartitionRole::Swap, PartitionRole::Root]
        };
        assert_eq!(roles, expected.iter().collect::<Vec<_>>(), "{ctx}");
        assert_eq!(
            parts[0].start, "1MiB",
            "{ctx}: the first partition starts after the MBR gap"
        );
        if parts[0].role == PartitionRole::Esp {
            assert_eq!(parts[0].end, "1025MiB", "{ctx}");
            assert_eq!(parts[0].flags == [PartitionFlag::Esp], uefi, "{ctx}");
        }
        let log = logged(&plan.partition_commands());
        let mkparts: Vec<&str> = log.lines().filter(|l| l.contains(" mkpart ")).collect();
        assert_eq!(mkparts.len(), parts.len(), "{ctx}: {log}");
        assert!(
            mkparts.iter().all(|l| l.contains(" mkpart primary ")),
            "{ctx}: {log}"
        );
        assert!(!log.contains("bios_grub"), "{ctx}: {log}");
    }
}

/// Runs the generated parted commands of each Best-effort layout against a sparse disk image
/// with the real parted (no root needed for a file), on both labels, and reads the table back.
#[cfg(unix)]
#[test]
fn auto_layout_parted_commands_run_on_both_labels() {
    let have_parted = std::process::Command::new("parted")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(
        have_parted,
        "parted is required for this test (the installer runs it)"
    );
    for label in ["gpt", "msdos"] {
        for (uefi, bootloader) in AUTO_LAYOUT_CASES {
            let ctx = format!("label={label} uefi={uefi} bootloader={bootloader}");
            let tmp = tempfile::tempdir().expect("tempdir");
            let img = tmp.path().join("disk.img");
            std::fs::File::create(&img)
                .and_then(|f| f.set_len(8 << 30))
                .expect("sparse image");
            let img = img.to_str().expect("utf-8 path").to_string();
            let state = auto_label_state(uefi, bootloader, label, &img);
            let plan =
                ai::core::storage::planner::StoragePlanner::compile(&state).unwrap_or_else(|e| {
                    panic!(
                        "{ctx}: {:?}",
                        e.iter().map(|e| &e.message).collect::<Vec<_>>()
                    )
                });
            let mut ran = 0;
            for cmd in plan.partition_commands() {
                let line = cmd.for_log();
                let Some(args) = line.strip_prefix("parted -s ") else {
                    continue;
                };
                let out = std::process::Command::new("parted")
                    .arg("-s")
                    .args(args.split_whitespace())
                    .output()
                    .expect("run parted");
                assert!(
                    out.status.success(),
                    "{ctx}: `{line}` failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                ran += 1;
            }
            assert!(ran > 1, "{ctx}: no parted commands");
            let print = std::process::Command::new("parted")
                .args(["-s", "-m", &img, "unit", "MiB", "print"])
                .output()
                .expect("parted print");
            let table = String::from_utf8_lossy(&print.stdout).into_owned();
            let rows: Vec<&str> = table
                .lines()
                .filter(|l| l.starts_with(|c: char| c.is_ascii_digit()) && l.contains(':'))
                .collect();
            assert!(table.contains(&format!(":{label}:")), "{ctx}: {table}");
            assert_eq!(
                rows.len(),
                plan.devices[0].partitions.len(),
                "{ctx}: {table}"
            );
            let bios_grub = rows.iter().any(|r| r.contains("bios_grub"));
            assert_eq!(bios_grub, label == "gpt" && !uefi, "{ctx}: {table}");
        }
    }
}
