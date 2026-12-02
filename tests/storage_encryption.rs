//! Manual-mode LUKS (F09): mapper names, refusals, the passphrase gate, root-only unlock
//! hooks and the generated `/etc/crypttab`.

use ai::core::storage::planner::StoragePlanner;
use ai::core::types::DiskPartitionSpec;
use archinstall_rs as ai;

mod support;

const MIB: u64 = 1 << 20;

fn spec(
    role: &str,
    fs: &str,
    start_mib: u64,
    size: &str,
    mp: &str,
    encrypt: bool,
) -> DiskPartitionSpec {
    DiskPartitionSpec {
        name: Some("/dev/vda".into()),
        role: Some(role.into()),
        fs: Some(fs.into()),
        start: Some((start_mib * MIB).to_string()),
        size: Some(size.into()),
        mountpoint: (!mp.is_empty()).then(|| mp.into()),
        encrypt: Some(encrypt),
        ..Default::default()
    }
}

/// UEFI systemd-boot, FAT ESP at /boot, ext4 root (encrypted or not) and an encrypted /home.
fn manual_state(root_encrypted: bool) -> ai::app::AppState {
    let mut state = ai::app::AppState::new(true);
    state.firmware_uefi_override = Some(true);
    state.disks_mode_index = 1;
    state.disks_selected_device = Some("/dev/vda".into());
    state.bootloader_index = 0;
    state.swap_enabled = false;
    state.disks_partitions = vec![
        spec(
            "BOOT",
            "fat32",
            1,
            &(1024 * MIB).to_string(),
            "/boot",
            false,
        ),
        spec(
            "ROOT",
            "ext4",
            1025,
            &(8192 * MIB).to_string(),
            "/",
            root_encrypted,
        ),
        spec("OTHER", "ext4", 9217, "100%", "/home", true),
    ];
    state.disk_encryption_password = "pass".into();
    state.disk_encryption_password_confirm = "pass".into();
    state
}

fn errors(state: &ai::app::AppState) -> String {
    StoragePlanner::compile(state)
        .expect_err("layout must be refused")
        .iter()
        .map(|e| e.message.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn mapper_names_follow_the_mountpoint() {
    use ai::core::storage::luks_mapper_name_for as mapper;
    assert_eq!(mapper("/").unwrap(), "cryptroot");
    assert_eq!(mapper("/home").unwrap(), "crypt-home");
    assert_eq!(mapper("/srv/data").unwrap(), "crypt-srv-data");
    // Mountpoints end up unquoted in mount commands and fstab: no whitespace or shell
    // metacharacters, in the mapper rule as in the planner.
    assert!(mapper("/my disk").is_err());
    assert_eq!(mapper("/srv/a.b@c+d").unwrap(), "crypt-srv-a_b_c_d");
    assert!(mapper(&format!("/{}", "a".repeat(127))).is_err());
    assert_eq!(
        ai::core::storage::normalize_mountpoint("home//x/./").as_deref(),
        Some("/home/x")
    );
    assert_eq!(ai::core::storage::normalize_mountpoint("/x/../boot"), None);
}

#[test]
fn manual_plan_opens_each_marked_partition_under_its_mapper() {
    let plan = StoragePlanner::compile(&manual_state(true)).expect("plan");
    assert_eq!(plan.luks_mapper_names(), ["cryptroot", "crypt-home"]);
    assert!(plan.root_encrypted());
    // Only /home needs a crypttab line; the root is unlocked by the kernel options.
    let crypttab = plan.crypttab_commands().join("\n");
    assert!(crypttab.contains("'crypt-home'"), "{crypttab}");
    assert!(!crypttab.contains("cryptroot"), "{crypttab}");
}

#[test]
fn manual_mapper_collisions_and_unsafe_targets_are_refused() {
    let mut state = manual_state(false);
    state.disks_partitions[2].mountpoint = Some("/a-b".into());
    state.disks_partitions[2].size = Some((1024 * MIB).to_string());
    state
        .disks_partitions
        .push(spec("OTHER", "ext4", 10241, "100%", "/a/b", true));
    let msg = errors(&state);
    assert!(msg.contains("would both use the LUKS mapper name"), "{msg}");

    for (role, fs, mp, expected) in [
        (
            "BOOT",
            "fat32",
            "/boot",
            "cannot be encrypted: the firmware",
        ),
        ("SWAP", "", "", "encrypted swap is not supported"),
        (
            "OTHER",
            "ext4",
            "/usr",
            "mounted at /usr cannot be encrypted",
        ),
        (
            "OTHER",
            "ext4",
            "/etc",
            "mounted at /etc cannot be encrypted",
        ),
        (
            "OTHER",
            "ext4",
            "/efi",
            "mounted at /efi cannot be encrypted",
        ),
    ] {
        let mut state = manual_state(false);
        state.disks_partitions[2] = spec(role, fs, 9217, "100%", mp, true);
        let msg = errors(&state);
        assert!(msg.contains(expected), "{role} {mp}: {msg}");
    }

    let mut state = manual_state(false);
    state.disks_partitions[2].mountpoint = Some("/x/../boot".into());
    let msg = errors(&state);
    assert!(msg.contains(".."), "{msg}");
}

#[test]
fn manual_mountpoints_with_whitespace_or_shell_syntax_are_refused() {
    for (mp, bad) in [
        ("/my disk", "' '"),
        ("/data;reboot", "';'"),
        ("/x$(id)", "'$'"),
        ("/tab\there", "'\\t'"),
        ("/a#b", "'#'"),
        ("/back\\slash", "'\\\\'"),
    ] {
        for encrypt in [false, true] {
            let mut state = manual_state(false);
            state.disks_partitions[2] = spec("OTHER", "ext4", 9217, "100%", mp, encrypt);
            let msg = errors(&state);
            assert!(
                msg.contains(&format!("contains {bad}")),
                "{mp:?} encrypt={encrypt}: {msg}"
            );
            assert_eq!(
                msg.matches("contains").count(),
                1,
                "{mp:?} encrypt={encrypt}: {msg}"
            );
        }
    }
    let mut state = manual_state(false);
    state.disks_partitions[2].mountpoint = Some("/srv/a.b@c+d-e_f".into());
    StoragePlanner::compile(&state).expect("allowed characters");
}

#[test]
fn disks_continue_checks_the_layout_and_the_install_gate_the_passphrase() {
    let mut state = manual_state(false);
    state.disk_encryption_password.clear();
    state.disk_encryption_password_confirm.clear();
    StoragePlanner::compile_layout_with_boot_notice(&state)
        .expect("Disks Continue must not demand the passphrase of the next screen");
    let msg = errors(&state);
    assert!(msg.contains("need a LUKS passphrase"), "{msg}");
}

#[test]
fn unlock_hooks_and_kernel_options_follow_the_root_only() {
    for root_encrypted in [false, true] {
        let state = manual_state(root_encrypted);
        let plan = StoragePlanner::compile(&state).expect("plan");
        assert!(plan.has_encryption());
        let sys = ai::core::services::sysconfig::SysConfigService::build_plan(&state, &plan)
            .commands
            .iter()
            .map(|c| c.for_log())
            .collect::<Vec<_>>()
            .join("\n");
        let boot = ai::core::services::bootloader::BootloaderService::build_plan(
            &state, "/dev/vda", &plan,
        )
        .commands
        .join("\n");
        assert_eq!(sys.contains("sd-encrypt"), root_encrypted, "{sys}");
        assert_eq!(boot.contains("rd.luks.name="), root_encrypted, "{boot}");
        assert_eq!(
            boot.contains("root=UUID=$rootuuid"),
            !root_encrypted,
            "{boot}"
        );
    }
}

/// Runs the crypttab script with `/mnt` moved into a temp dir and `cryptsetup luksUUID`
/// stubbed: `/dev/vda3` has a UUID, nothing else does.
fn run_crypttab(script: &str, dir: &std::path::Path) -> std::process::Output {
    let root = dir.join("mnt");
    std::fs::create_dir_all(root.join("etc")).expect("mkdir");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    support::write_exec(
        &bin.join("cryptsetup"),
        "#!/bin/sh\n[ \"$1\" = luksUUID ] || exit 2\n\
         case \"$2\" in /dev/vda3) echo 1111-home ;; *) exit 1 ;; esac\n",
    );
    let script = script.replace("/mnt/", &format!("{}/", root.display()));
    std::process::Command::new("bash")
        .args(["--norc", "--noprofile", "-c", &script])
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("run bash")
}

#[test]
fn crypttab_script_writes_one_private_line_per_non_root_volume() {
    use std::os::unix::fs::PermissionsExt;
    // /home is the third partition of /dev/vda, which the stub knows.
    let plan = StoragePlanner::compile(&manual_state(true)).expect("plan");
    let script = plan.crypttab_commands();
    assert_eq!(script.len(), 1);
    let tmp = tempfile::tempdir().expect("tempdir");
    // Twice in the same root: a retried install replaces the file instead of appending.
    for _ in 0..2 {
        let out = run_crypttab(&script[0], tmp.path());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let path = tmp.path().join("mnt/etc/crypttab");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "crypt-home UUID=1111-home none luks\n"
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!tmp.path().join("mnt/etc/crypttab.archinstall-rs").exists());
    }
}

#[test]
fn crypttab_script_fails_without_a_luks_uuid() {
    // The stub has no UUID for /dev/vdb3.
    let mut state = manual_state(false);
    state.disks_selected_device = Some("/dev/vdb".into());
    for part in &mut state.disks_partitions {
        part.name = Some("/dev/vdb".into());
    }
    let plan = StoragePlanner::compile(&state).expect("plan");
    let tmp = tempfile::tempdir().expect("tempdir");
    let out = run_crypttab(&plan.crypttab_commands()[0], tmp.path());
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no LUKS UUID for '/dev/vdb3'"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!tmp.path().join("mnt/etc/crypttab").exists());
}

#[test]
fn crypttab_entries_of_an_earlier_attempt_go_when_nothing_is_encrypted() {
    let mut state = manual_state(false);
    state.disks_partitions[2].encrypt = Some(false);
    let plan = StoragePlanner::compile(&state).expect("plan");
    assert!(!plan.has_encryption());
    let script = plan.crypttab_commands();
    assert_eq!(script.len(), 1);
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("mnt/etc/crypttab");

    // No file: nothing is created.
    let out = run_crypttab(&script[0], tmp.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!path.exists());

    // The packaged file (comments only) is left exactly as it is.
    let packaged = "# Configuration for encrypted block devices.\n#\n# <name> <device> <password> <options>\n\n";
    std::fs::write(&path, packaged).unwrap();
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let out = run_crypttab(&script[0], tmp.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), packaged);
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );

    // A retry after an attempt that had an encrypted /home: its entry goes, comments stay.
    std::fs::write(
        &path,
        format!("{packaged}crypt-home UUID=1111-home none luks\n  oldluks UUID=x none\n"),
    )
    .unwrap();
    let out = run_crypttab(&script[0], tmp.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), packaged);
}
