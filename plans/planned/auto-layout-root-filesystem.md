# Best-effort layout: choose the root filesystem

Follow-up "Best-effort auto layout supports btrfs only" (TODO_SUMMARY.md, follow-up table).

## Problem

The Best-effort (automatic) layout always formats the root partition as btrfs. Users who want
ext4 or xfs must build the whole layout by hand in manual mode, although the automatic layout
(ESP or BIOS boot, optional swap, optional LUKS) would otherwise suit them.

## Current state (checked 2026-11-30)

- No screen, popup or config key selects a root filesystem in automatic mode. The Disks
  screen offers the mode rows, "Btrfs Subvolumes" and Continue; the info panel says
  "root: btrfs". `[disks]` in the config has `btrfs_subvolume_preset` but no filesystem key.
  Loading a config clears `partitions` in every mode, and the planner reads them only in
  manual mode. So no offered choice is ignored: there is no defect commit before the
  feature.
- `StoragePlanner::compile_automatic` (`src/core/storage/planner.rs`) hard-codes
  `fstype: "btrfs"` on the root partition and its mounts.
- `PartitioningService::build_automatic_partition_plan` (`src/core/services/partitioning.rs`)
  is deprecated and only used by `tests/logic.rs`; it also hard-codes btrfs.
- Manual mode offers `btrfs, ext2, ext3, ext4, f2fs, xfs` for ROOT, and
  `DeviceStack::mkfs_command` plus `StoragePlan::validate` reject names the installer cannot
  create.
- `StoragePlan::root_subvolume` returns `None` for a root mount without a subvolume, so
  `rootflags=subvol=` is already omitted for non-btrfs roots in every bootloader writer.
- pacstrap installs no filesystem userspace tools. `e2fsprogs` arrives as a dependency;
  `btrfs-progs` and `xfsprogs` do not (checked in the `manual-xfs-root-fat-data` run.log).

## Decisions

- Offered root filesystems in automatic mode: **btrfs (default), ext4, xfs**. ext2/ext3 add
  nothing over ext4 for a new root, and f2fs is unsafe for a GRUB-on-BIOS `/boot` on root.
  Manual mode keeps its own list.
- Default stays btrfs, so a config without the new key installs what it did before.
- The btrfs subvolume preset only applies when the automatic root is btrfs; the row is
  greyed out otherwise, and the planner ignores the preset (the config still saves it).
- Install the userspace tools of the chosen root filesystem (`btrfs-progs`, `xfsprogs`,
  `e2fsprogs`) so the installed system can check and repair its root. Automatic mode only;
  manual mode is unchanged by this plan (separate follow-up).

## Changes

1. **Type.** `AutoRootFilesystem { Btrfs, Ext4, Xfs }` in `src/core/storage/mod.rs` with
   `ALL`, `name()` (`"btrfs"`, `"ext4"`, `"xfs"`, used as fstype, config value and label),
   `tools_package()`. `AppState.auto_root_filesystem: AutoRootFilesystem`, default Btrfs.
2. **Planner.** `compile_automatic` uses `state.auto_root_filesystem.name()` for the root
   partition and its mount; subvolumes (and subvolume mounts) only for Btrfs. Partition
   numbering, sizes, LUKS and swap are unchanged.
3. **Deprecated legacy plan.** `build_automatic_partition_plan` uses the same name for
   `mkpart root <fs>` and `DeviceStack::mkfs_command` for the root, so it never disagrees
   with the planner.
4. **UI (Disks screen).** Rows become: 0-2 modes, 3 "Root filesystem: <fs>", 4 "Btrfs
   Subvolumes", 5 Continue (named constants instead of literals). The root-filesystem row is
   active in automatic mode only and opens a list popup (new `PopupKind::AutoRootFilesystem`,
   same size and no search like the subvolume popup). One `AppState` helper decides whether
   the subvolume row is available (automatic + btrfs, or manual with a btrfs ROOT), used by
   both draw and Enter. The unused duplicate `move_disks_*`/`change_disks_value` in
   `src/input/screens/dispatcher.rs` (with a stale row count) are removed.
5. **Info panel.** Automatic mode shows `root: <fs>[ (LUKS)] (rest)` and the subvolume line
   only for btrfs.
6. **Config.** `[disks] root_filesystem = "btrfs" | "ext4" | "xfs"` (`Option<String>`).
   Saved always. Missing key: btrfs, no warning (old files load as before). Unknown value:
   load warning via `load_named_option`, btrfs. Older releases ignore the key and install
   btrfs (documented).
7. **Packages.** `pacstrap_packages` adds `tools_package()` in automatic mode.
8. **fstab / bootloaders.** No code change expected: fstab is `genfstab -U` after
   `filesystem_type_check(source, fstype)`, which now checks ext4/xfs; `rootflags` comes from
   `root_subvolume()`, which is `None` without subvolumes. Unit tests pin both.

## Tests

- Planner: for each filesystem x {UEFI, BIOS} x {swap, no swap} x {LUKS, no LUKS}: root
  partition fstype, `mkpart root <fs>`, `mkfs` command on the partition or
  `/dev/mapper/cryptroot`, root mount fstype, no subvolumes or `btrfs subvolume` commands for
  ext4/xfs even with a non-flat preset, fstab type check uses the fs, `root_subvolume()` is
  `None`, boot options script has no `rootflags`. Existing btrfs tests stay unchanged.
- Legacy `PartitioningService`: ext4/xfs root commands.
- Config: round trip of each value; missing key loads btrfs without warning; unknown value
  warns and loads btrfs; the second-load-keeps-nothing test covers the new field.
- UI: Enter on the root-filesystem row opens the popup only in automatic mode; selection
  sets the field; subvolume row unavailable for ext4 in automatic mode; Continue still
  advances at its new row.
- Packages: xfsprogs / btrfs-progs / e2fsprogs in automatic mode.
- VM (`dev/vm/scenarios/`):
  - `auto-ext4-luks-swap-sdboot`: UEFI, automatic ext4 + LUKS + swap, systemd-boot. Asserts
    root ext4 on dm-crypt, swap active, no `rootflags` in `/proc/cmdline`, e2fsprogs present.
  - `auto-xfs-grub-bios`: BIOS, automatic xfs, no swap, no LUKS, GRUB (reads `/boot` from
    the xfs root). Asserts root xfs, xfsprogs present, no `rootflags`, no failed units.
  - Rerun `auto-btrfs-flat-sdboot` as a regression check.
- Gate: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test --locked`.

## Docs

`dev/vm/README.md` (scenario table, product finding 3), `Documents/CONFIGURATION.md`,
`Documents/USAGE.md`, `TODO_SUMMARY.md` follow-up row.

## Commits

1. `feat: choose ext4 or xfs as the root of the best-effort layout` (type, planner, legacy
   plan, UI, info panel, config, packages, unit tests, docs).
2. `test: VM scenarios for ext4 and xfs best-effort layouts` (scenarios, README).
3. `docs: close the best-effort filesystem follow-up` (TODO_SUMMARY row).
