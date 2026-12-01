//! Pre-mounted LUKS detection (F10) through a scripted [`BlockProbe`].

use super::{BlockProbe, StoragePlanner, boot_layout_error, whole_disk_behind};
use crate::core::state::AppState;
use crate::core::storage::{ExistingLuksVolume, StoragePlan, ValidationError};
use std::collections::HashMap;

/// Answers lsblk and cryptsetup from fixed tables; anything else is a probe failure.
#[derive(Default)]
struct Probe {
    ancestry: HashMap<String, String>,
    status: HashMap<String, String>,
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

fn status(version: &str, device: &str) -> String {
    format!(
        "/dev/mapper/x is active and is in use.\n  type:    {version}\n  cipher:  aes-xts-plain64\n  \
         device:  {device}\n  sector size:  512\n  mode:    read/write\n"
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
    assert!(plan.crypttab_commands().is_empty());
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
    let cases: [(&str, Probe, &str); 5] = [
        (
            "detached header",
            base().status(
                "cryptroot",
                &(status("LUKS2", "/dev/vda2") + "  header:  /root/hdr.img\n"),
            ),
            "detached header",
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
            "no LUKS signature on the backing device",
            base().raw(
                "/dev/mapper/cryptroot",
                &crypt_node("cryptroot", &part_node("/dev/vda2", "/dev/vda", "")),
            ),
            "detached header",
        ),
    ];
    for (name, probe, expected) in cases {
        let msg = refusal(plan(&uefi(), &findmnt(root, &[ESP]), "", &probe));
        assert!(msg.contains(expected), "{name}: {msg}");
    }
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
}

#[test]
fn boot_inside_the_luks_root_needs_grub() {
    let probe = Probe::default()
        .part("/dev/vda1", "vfat")
        .luks("cryptroot", "/dev/vda2", "LUKS2");
    // UEFI, ESP at /efi: /boot is a directory of the encrypted root.
    let json = findmnt(
        ("/dev/mapper/cryptroot", "ext4", "rw"),
        &[("/mnt/efi", "/dev/vda1", "vfat")],
    );
    let mut state = uefi();
    state.uki_enabled = true;
    state.bootloader_index = 0;
    let p = plan(&state, &json, "", &probe).expect("layout itself is valid");
    assert!(p.boot_dir_encrypted());
    let err = boot_layout_error(&state, &p).expect("systemd-boot cannot unlock /boot");
    assert!(err.message.contains("only GRUB can unlock it"), "{err:?}");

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
