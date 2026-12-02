//! Pre-mounted LUKS detection (F10) through a scripted [`BlockProbe`].

use super::{BlockProbe, StoragePlanner, boot_layout_error, whole_disk_behind};
use crate::core::state::AppState;
use crate::core::storage::{ExistingLuksVolume, StoragePlan, ValidationError};
use std::collections::HashMap;

/// Answers lsblk, cryptsetup and the device-mapper UUID from fixed tables; anything else is a
/// probe failure.
#[derive(Default)]
struct Probe {
    ancestry: HashMap<String, String>,
    status: HashMap<String, String>,
    dm_uuid: HashMap<String, String>,
    luks_uuid: HashMap<String, String>,
}

/// A LUKS UUID derived from the backing device, so every volume of a test has its own.
fn uuid_for(backing: &str) -> String {
    let n: u64 = backing.bytes().map(u64::from).sum();
    format!("3f6c1a52-8e0d-4b7a-9c21-{n:012x}")
}

/// `/sys/block/dm-N/dm/uuid` of a LUKS2 mapping opened from a header with `uuid`.
fn dm_uuid(version: &str, uuid: &str, mapper: &str) -> String {
    format!("CRYPT-{version}-{}-{mapper}", uuid.replace('-', ""))
}

impl Probe {
    fn part(mut self, path: &str, fstype: &str) -> Self {
        let disk = path.trim_end_matches(|c: char| c.is_ascii_digit());
        self.ancestry
            .insert(path.into(), wrap(&part_node(path, disk, fstype)));
        self
    }

    /// `/dev/mapper/<mapper>` open from `backing` (a partition of a plain disk).
    fn luks(mut self, mapper: &str, backing: &str, version: &str) -> Self {
        let disk = backing.trim_end_matches(|c: char| c.is_ascii_digit());
        let node = crypt_node(mapper, &part_node(backing, disk, "crypto_LUKS"));
        self.ancestry
            .insert(format!("/dev/mapper/{mapper}"), wrap(&node));
        self.status.insert(mapper.into(), status(version, backing));
        let uuid = uuid_for(backing);
        self.dm_uuid
            .insert(mapper.into(), dm_uuid(version, &uuid, mapper));
        self.luks_uuid.insert(backing.into(), uuid);
        self
    }

    fn raw(mut self, device: &str, tree: &str) -> Self {
        self.ancestry.insert(device.into(), wrap(tree));
        self
    }

    fn status(mut self, mapper: &str, text: &str) -> Self {
        self.status.insert(mapper.into(), text.into());
        self
    }
}

impl BlockProbe for Probe {
    fn ancestry(&self, device: &str) -> Result<Vec<u8>, String> {
        self.ancestry
            .get(device)
            .map(|j| j.clone().into_bytes())
            .ok_or_else(|| format!("lsblk: {device}: not a block device"))
    }

    fn crypt_status(&self, mapper: &str) -> Result<String, String> {
        self.status
            .get(mapper)
            .cloned()
            .ok_or_else(|| format!("{mapper} is inactive"))
    }

    fn dm_uuid(&self, mapper: &str) -> Result<String, String> {
        self.dm_uuid
            .get(mapper)
            .cloned()
            .ok_or_else(|| format!("/dev/mapper/{mapper}: No such file or directory"))
    }

    fn luks_uuid(&self, device: &str) -> Result<String, String> {
        self.luks_uuid.get(device).cloned().ok_or_else(|| {
            format!("cryptsetup luksUUID -- {device} failed: Device {device} is not a valid LUKS device.")
        })
    }
}

fn wrap(node: &str) -> String {
    format!(r#"{{"blockdevices": [{node}]}}"#)
}

fn part_node(path: &str, disk: &str, fstype: &str) -> String {
    format!(
        r#"{{"name": "p", "path": "{path}", "type": "part", "fstype": "{fstype}",
            "children": [{{"name": "d", "path": "{disk}", "type": "disk", "fstype": null}}]}}"#
    )
}

fn crypt_node(mapper: &str, parent: &str) -> String {
    format!(
        r#"{{"name": "{mapper}", "path": "/dev/mapper/{mapper}", "type": "crypt",
            "fstype": "ext4", "children": [{parent}]}}"#
    )
}

/// `cryptsetup status` of an open LUKS volume, as cryptsetup 2.7 prints it with `LC_ALL=C`.
fn status(version: &str, device: &str) -> String {
    format!(
        "/dev/mapper/x is active and is in use.\n  type:    {version}\n  \
         cipher:  aes-xts-plain64\n  keysize: 512 bits\n  key location: keyring\n  \
         device:  {device}\n  sector size:  512\n  offset:  32768 sectors\n  \
         size:    41908224 sectors\n  mode:    read/write\n"
    )
}

/// findmnt JSON with `/mnt` from `root` and the given children `(target, source, fstype)`.
fn findmnt(root: (&str, &str, &str), children: &[(&str, &str, &str)]) -> String {
    let (source, fstype, options) = root;
    let kids: Vec<String> = children
        .iter()
        .map(|(t, s, f)| {
            format!(r#"{{"target": "{t}", "source": "{s}", "fstype": "{f}", "options": "rw"}}"#)
        })
        .collect();
    format!(
        r#"{{"filesystems": [{{"target": "/mnt", "source": "{source}", "fstype": "{fstype}",
            "options": "{options}", "children": [{}]}}]}}"#,
        kids.join(",")
    )
}

fn uefi() -> AppState {
    let mut state = AppState::new(true);
    state.firmware_uefi_override = Some(true);
    state.disks_mode_index = 2;
    state.swap_enabled = false;
    state
}

fn plan(
    state: &AppState,
    json: &str,
    swapon: &str,
    probe: &Probe,
) -> Result<StoragePlan, Vec<ValidationError>> {
    StoragePlanner::pre_mounted_plan_from(state, Some(json.as_bytes()), swapon, probe)
}

fn refusal(result: Result<StoragePlan, Vec<ValidationError>>) -> String {
    result
        .expect_err("pre-mounted layout must be refused")
        .iter()
        .map(|e| e.message.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

const ESP: (&str, &str, &str) = ("/mnt/boot", "/dev/vda1", "vfat");

#[test]
fn btrfs_subvolume_on_luks2_root_is_an_encrypted_root_without_crypttab() {
    let probe = Probe::default()
        .part("/dev/vda1", "vfat")
        .luks("cryptroot", "/dev/vda2", "LUKS2");
    let json = findmnt(
        (
            "/dev/mapper/cryptroot[/@]",
            "btrfs",
            "rw,relatime,subvol=/@",
        ),
        &[ESP],
    );
    let plan = plan(&uefi(), &json, "", &probe).expect("LUKS2 root is supported");
    assert_eq!(
        plan.existing_luks,
        [ExistingLuksVolume {
            mapper_name: "cryptroot".into(),
            backing_device: "/dev/vda2".into(),
            mount_source: "/dev/mapper/cryptroot".into(),
        }]
    );
    assert!(plan.root_encrypted());
    // No entry is written, not even the root's; the step only clears stale entries.
    let crypttab = plan.crypttab_commands().join("\n");
    assert!(!crypttab.contains("cryptroot"), "{crypttab}");
    assert!(!crypttab.contains("luksUUID"), "{crypttab}");
    // Pre-cleanup never closes the user's own volumes.
    assert!(plan.luks_mapper_names().is_empty());
}

#[test]
fn luks1_home_under_a_plain_root_gets_crypttab_but_not_root_unlock() {
    let probe = Probe::default()
        .part("/dev/vda1", "vfat")
        .part("/dev/vda2", "ext4")
        .luks("homecrypt", "/dev/vda3", "LUKS1");
    let json = findmnt(
        ("/dev/vda2", "ext4", "rw"),
        &[ESP, ("/mnt/home", "/dev/mapper/homecrypt", "ext4")],
    );
    let plan = plan(&uefi(), &json, "", &probe).expect("LUKS1 /home is supported");
    assert!(!plan.root_encrypted());
    assert!(plan.has_encryption());
    let crypttab = plan.crypttab_commands().join("\n");
    assert!(crypttab.contains("luksUUID '/dev/vda3'"), "{crypttab}");
    assert!(crypttab.contains("'homecrypt'"), "{crypttab}");
}

#[test]
fn unsupported_stacks_under_the_root_are_refused_by_name() {
    let lvm = r#"{"name": "vg-root", "path": "/dev/mapper/vg-root", "type": "lvm",
        "fstype": "ext4", "children": [{"name": "p", "path": "/dev/vda2", "type": "part",
        "fstype": "LVM2_member", "children": [{"name": "d", "path": "/dev/vda", "type": "disk"}]}]}"#;
    let raid = r#"{"name": "md0", "path": "/dev/md0", "type": "raid1", "fstype": "ext4",
        "children": [
          {"name": "a", "path": "/dev/vda2", "type": "part", "children": [{"name": "d", "path": "/dev/vda", "type": "disk"}]},
          {"name": "b", "path": "/dev/vdb2", "type": "part", "children": [{"name": "e", "path": "/dev/vdb", "type": "disk"}]}]}"#;
    let mpath = r#"{"name": "mpatha", "path": "/dev/mapper/mpatha", "type": "mpath",
        "fstype": "ext4", "children": [{"name": "d", "path": "/dev/sda", "type": "disk"}]}"#;
    let inner = part_node("/dev/vda2", "/dev/vda", "crypto_LUKS");
    let nested = crypt_node("outer", &crypt_node("inner", &inner));
    for (source, tree, expected) in [
        ("/dev/mapper/vg-root", lvm.to_string(), "LVM"),
        ("/dev/md0", raid.to_string(), "software RAID"),
        ("/dev/mapper/mpatha", mpath.to_string(), "multipath"),
        ("/dev/mapper/outer", nested, "nested encryption"),
    ] {
        let probe = Probe::default()
            .part("/dev/vda1", "vfat")
            .raw(source, &tree);
        let msg = refusal(plan(
            &uefi(),
            &findmnt((source, "ext4", "rw"), &[ESP]),
            "",
            &probe,
        ));
        assert!(
            msg.contains(&format!("is on {expected}")),
            "{source}: {msg}"
        );
    }
}

#[test]
fn luks_volumes_the_boot_cannot_unlock_are_refused() {
    let root = ("/dev/mapper/cryptroot", "ext4", "rw");
    let base = || {
        Probe::default()
            .part("/dev/vda1", "vfat")
            .luks("cryptroot", "/dev/vda2", "LUKS2")
    };
    let mut no_header = base();
    no_header.luks_uuid.clear();
    let mut old_header = base();
    old_header.luks_uuid.insert(
        "/dev/vda2".into(),
        "0b9e6d2a-1111-4c3d-8e5f-6a7b8c9d0e1f".into(),
    );
    let mut not_luks_dm = base();
    not_luks_dm
        .dm_uuid
        .insert("cryptroot".into(), "CRYPT-PLAIN-cryptroot".into());
    let cases: [(&str, Probe, &str); 7] = [
        (
            "detached header, no header on the backing device",
            no_header,
            "may use a detached header (/dev/vda2 has no LUKS header",
        ),
        (
            "detached header, an old header with another UUID on the backing device",
            old_header,
            "may use a detached header (it was opened with LUKS UUID",
        ),
        (
            "active mapping without a LUKS device-mapper UUID",
            not_luks_dm,
            "is not a LUKS one",
        ),
        (
            "plain dm-crypt",
            base().status("cryptroot", &status("PLAIN", "/dev/vda2")),
            "of type \"PLAIN\"",
        ),
        (
            "device mismatch",
            base().status("cryptroot", &status("LUKS2", "/dev/vdb2")),
            "cryptsetup names /dev/vdb2",
        ),
        (
            "inactive",
            Probe {
                status: HashMap::new(),
                ..base()
            },
            "could not inspect the encrypted volume cryptroot",
        ),
        (
            "the backing device is gone",
            base().raw(
                "/dev/mapper/cryptroot",
                r#"{"name": "cryptroot", "path": "/dev/mapper/cryptroot", "type": "crypt",
                    "fstype": "ext4"}"#,
            ),
            "the device it was opened from is missing",
        ),
    ];
    for (name, probe, expected) in cases {
        let msg = refusal(plan(&uefi(), &findmnt(root, &[ESP]), "", &probe));
        assert!(msg.contains(expected), "{name}: {msg}");
    }
}

#[test]
fn a_luks_root_is_accepted_when_udev_has_not_recorded_the_backing_fstype() {
    // The header check reads the device itself, not udev's cached FSTYPE, so an empty FSTYPE
    // on the backing partition is no reason to refuse.
    let probe = Probe::default()
        .part("/dev/vda1", "vfat")
        .luks("cryptroot", "/dev/vda2", "LUKS2")
        .raw(
            "/dev/mapper/cryptroot",
            &crypt_node("cryptroot", &part_node("/dev/vda2", "/dev/vda", "")),
        );
    let root = ("/dev/mapper/cryptroot", "ext4", "rw");
    let p = plan(&uefi(), &findmnt(root, &[ESP]), "", &probe).expect("the header matches");
    assert!(p.root_encrypted());
}

#[test]
fn several_listed_devices_are_reported_as_such() {
    let probe = Probe::default().part("/dev/vda1", "vfat").raw(
        "/dev/vda2",
        &format!(
            "{}, {}",
            part_node("/dev/vda2", "/dev/vda", "ext4"),
            part_node("/dev/vdb2", "/dev/vdb", "ext4")
        ),
    );
    let msg = refusal(plan(
        &uefi(),
        &findmnt(("/dev/vda2", "ext4", "rw"), &[ESP]),
        "",
        &probe,
    ));
    assert!(msg.contains("lsblk listed 2 devices for it"), "{msg}");
    assert!(!msg.contains("listed no device"), "{msg}");
}

#[test]
fn probes_run_in_the_c_locale() {
    let cmd = super::probe_command("cryptsetup", &["status", "--", "cryptroot"]);
    let envs: Vec<_> = cmd.get_envs().collect();
    assert!(
        envs.contains(&(
            std::ffi::OsStr::new("LC_ALL"),
            Some(std::ffi::OsStr::new("C"))
        )),
        "{envs:?}"
    );
}

#[test]
fn mapper_names_unusable_in_kernel_options_are_refused() {
    let node = crypt_node(
        "bad name",
        &part_node("/dev/vda2", "/dev/vda", "crypto_LUKS"),
    );
    let probe = Probe::default()
        .part("/dev/vda1", "vfat")
        .raw("/dev/mapper/bad name", &node)
        .status("bad name", &status("LUKS2", "/dev/vda2"));
    let msg = refusal(plan(
        &uefi(),
        &findmnt(("/dev/mapper/bad name", "ext4", "rw"), &[ESP]),
        "",
        &probe,
    ));
    assert!(msg.contains("whose name is not usable"), "{msg}");
}

#[test]
fn a_failed_probe_refuses_instead_of_treating_the_root_as_plain() {
    let probe = Probe::default().part("/dev/vda1", "vfat");
    let msg = refusal(plan(
        &uefi(),
        &findmnt(("/dev/vda2", "ext4", "rw"), &[ESP]),
        "",
        &probe,
    ));
    assert!(
        msg.contains("/: could not read how /dev/vda2 is built"),
        "{msg}"
    );
}

#[test]
fn swap_on_luks_is_refused_and_swap_files_are_not_probed() {
    let probe = Probe::default()
        .part("/dev/vda1", "vfat")
        .part("/dev/vda2", "ext4")
        .luks("cryptswap", "/dev/vda3", "LUKS2");
    let json = findmnt(("/dev/vda2", "ext4", "rw"), &[ESP]);
    let msg = refusal(plan(
        &uefi(),
        &json,
        "/dev/mapper/cryptswap partition 2G 0B -2\n",
        &probe,
    ));
    assert!(msg.contains("encrypted swap is not supported"), "{msg}");

    let lvm_swap = r#"{"name": "vg-swap", "path": "/dev/mapper/vg-swap", "type": "lvm",
        "fstype": "swap", "children": [{"name": "p", "path": "/dev/vda4", "type": "part",
        "fstype": "LVM2_member", "children": [{"name": "d", "path": "/dev/vda", "type": "disk"}]}]}"#;
    let probe = probe.raw("/dev/mapper/vg-swap", lvm_swap);
    let msg = refusal(plan(
        &uefi(),
        &json,
        "/dev/mapper/vg-swap partition 2G 0B -2\n",
        &probe,
    ));
    assert!(
        msg.contains("swap: /dev/mapper/vg-swap is on LVM")
            && msg.ends_with("; turn that swap off (swapoff) before installing"),
        "{msg}"
    );

    // The probe knows nothing about /swapfile; probing it would refuse.
    plan(&uefi(), &json, "/swapfile file 2G 0B -2\n", &probe).expect("swap file is fine");
}

#[test]
fn esp_and_early_mountpoints_on_their_own_luks_volume_are_refused() {
    let probe = Probe::default()
        .part("/dev/vda1", "vfat")
        .luks("cryptroot", "/dev/vda2", "LUKS2")
        .luks("cryptesp", "/dev/vda3", "LUKS2")
        .luks("cryptusr", "/dev/vda4", "LUKS2");
    let root = ("/dev/mapper/cryptroot", "ext4", "rw");
    let msg = refusal(plan(
        &uefi(),
        &findmnt(root, &[ESP, ("/mnt/efi", "/dev/mapper/cryptesp", "vfat")]),
        "",
        &probe,
    ));
    assert!(
        msg.contains("/efi lies on the LUKS volume cryptesp"),
        "{msg}"
    );

    let msg = refusal(plan(
        &uefi(),
        &findmnt(root, &[ESP, ("/mnt/usr", "/dev/mapper/cryptusr", "ext4")]),
        "",
        &probe,
    ));
    assert!(
        msg.contains("/usr lies on its own LUKS volume cryptusr"),
        "{msg}"
    );

    for at in ["/boot/grub", "/usr/lib"] {
        let msg = refusal(plan(
            &uefi(),
            &findmnt(
                root,
                &[ESP, (&format!("/mnt{at}"), "/dev/mapper/cryptusr", "ext4")],
            ),
            "",
            &probe,
        ));
        assert!(
            msg.contains(&format!("{at} lies on its own LUKS volume cryptusr")),
            "{at}: {msg}"
        );
    }
}

#[test]
fn boot_inside_the_luks_root_needs_grub_or_a_uki() {
    let probe = Probe::default()
        .part("/dev/vda1", "vfat")
        .luks("cryptroot", "/dev/vda2", "LUKS2");
    // UEFI, ESP at /efi: /boot is a directory of the encrypted root.
    let json = findmnt(
        ("/dev/mapper/cryptroot", "ext4", "rw"),
        &[("/mnt/efi", "/dev/vda1", "vfat")],
    );
    let mut state = uefi();
    state.bootloader_index = 0;
    let p = plan(&state, &json, "", &probe).expect("layout itself is valid");
    assert!(p.boot_dir_encrypted());
    // Without a UKI, systemd-boot, EFISTUB and Limine read the kernel from /boot.
    for loader in [0, 2, 3] {
        state.bootloader_index = loader;
        state.uki_enabled = false;
        assert!(
            boot_layout_error(&state, &p).is_some(),
            "loader {loader} without UKI"
        );
        // With a UKI they read only the ESP at /efi, which is not encrypted.
        state.uki_enabled = true;
        assert_eq!(
            boot_layout_error(&state, &p),
            None,
            "loader {loader} with UKI"
        );
    }

    state.uki_enabled = false;
    state.bootloader_index = 1;
    assert!(boot_layout_error(&state, &p).is_none());
    let grub =
        crate::core::services::bootloader::BootloaderService::build_plan(&state, "/dev/vda", &p);
    let cmds = grub.commands.join("\n");
    assert!(cmds.contains("GRUB_ENABLE_CRYPTODISK=y"), "{cmds}");
}

#[test]
fn the_bios_grub_disk_is_found_through_luks_and_lvm() {
    let probe = Probe::default()
        .part("/dev/vda1", "ext4")
        .luks("cryptroot", "/dev/vdb2", "LUKS2")
        .raw(
            "/dev/mapper/vg-root",
            r#"{"name": "vg-root", "path": "/dev/mapper/vg-root", "type": "lvm", "fstype": "ext4",
                "children": [
                  {"name": "p", "path": "/dev/vdc1", "type": "part", "fstype": "LVM2_member",
                   "children": [{"name": "d", "path": "/dev/vdc", "type": "disk"}]},
                  {"name": "p", "path": "/dev/vdd1", "type": "part", "fstype": "LVM2_member",
                   "children": [{"name": "d", "path": "/dev/vdd", "type": "disk"}]}]}"#,
        );
    assert_eq!(
        whole_disk_behind("/dev/vda1", &probe).as_deref(),
        Some("/dev/vda")
    );
    assert_eq!(
        whole_disk_behind("/dev/mapper/cryptroot", &probe).as_deref(),
        Some("/dev/vdb")
    );
    // Spread over two disks: no single grub-install target.
    assert_eq!(whole_disk_behind("/dev/mapper/vg-root", &probe), None);
    assert_eq!(whole_disk_behind("/dev/missing", &probe), None);
}

#[test]
fn bios_limine_cannot_read_boot_inside_the_luks_root_and_grub_can() {
    let probe = Probe::default().luks("cryptroot", "/dev/vda2", "LUKS2");
    let json = findmnt(("/dev/mapper/cryptroot", "ext4", "rw"), &[]);
    let mut state = uefi();
    state.firmware_uefi_override = Some(false);
    let p = plan(&state, &json, "", &probe).expect("layout itself is valid");
    state.uki_enabled = true;
    state.bootloader_index = 3;
    assert!(boot_layout_error(&state, &p).is_some());
    state.bootloader_index = 1;
    assert_eq!(boot_layout_error(&state, &p), None);
}

#[test]
fn a_separate_encrypted_boot_volume_is_refused_with_its_own_reason() {
    let probe = Probe::default()
        .part("/dev/vda1", "vfat")
        .luks("cryptroot", "/dev/vda2", "LUKS2")
        .luks("cryptboot", "/dev/vda3", "LUKS2");
    let msg = refusal(plan(
        &uefi(),
        &findmnt(
            ("/dev/mapper/cryptroot", "ext4", "rw"),
            &[
                ("/mnt/boot", "/dev/mapper/cryptboot", "ext4"),
                ("/mnt/efi", "/dev/vda1", "vfat"),
            ],
        ),
        "",
        &probe,
    ));
    assert!(
        msg.contains("a separate encrypted /boot volume is not supported"),
        "{msg}"
    );
    assert!(!msg.contains("other than the root are unlocked"), "{msg}");
}

#[test]
fn a_whole_disk_luks_volume_has_no_bios_boot_disk() {
    // LUKS directly on /dev/vdb: sector 0 is the LUKS header, not a boot sector.
    let node = crypt_node(
        "cryptroot",
        r#"{"name": "vdb", "path": "/dev/vdb", "type": "disk", "fstype": "crypto_LUKS"}"#,
    );
    let probe = Probe::default().raw("/dev/mapper/cryptroot", &node).raw(
        "/dev/vdc",
        r#"{"name": "vdc", "path": "/dev/vdc", "type": "disk", "fstype": "ext4"}"#,
    );
    assert_eq!(whole_disk_behind("/dev/mapper/cryptroot", &probe), None);
    assert_eq!(whole_disk_behind("/dev/vdc", &probe), None);
}
