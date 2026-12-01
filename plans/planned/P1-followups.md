# P1 follow-ups: manual and pre-mounted encryption, boot rules, repositories, stale docs

Source: `TODO_SUMMARY.md` (audit of 2026-11-29, status of 2026-11-30). Scope chosen by the user on
2026-12-01: the open P1 items F09, F10, F18, F19 (detect and refuse, no signing) and F32, plus the
"Already implemented and stale documentation" corrections. P2 items (F14, F15, F21, F28-F30) and
the planned capabilities (F41-F47) stay out of scope. `TODO_SUMMARY.md` stays in place because it
tracks those; only its rows for the items here are updated.

Branch `fix/p1-followups` (from `main` at `9c0d225`), one PR. Workers branch from it.

## Shared rules

- Rust builds and tests run one at a time, at most four Cargo jobs, through the launcher and the
  shared lock: `flock /mnt/SSD_NVME_4TB/Development/Build/t3-heavy-rust.lock ~/.local/bin/t3-build cargo …`.
  Each worktree uses its own `target/`.
- Gate (CI is release-only, so this is the whole local CI): `cargo fmt --all --check`,
  `cargo clippy --locked -- -D warnings`, `cargo test --locked`.
- VM runs use `dev/vm/run-scenario` (it takes the VM lock; one VM at a time). Run directories live
  under `/mnt/SSD_NVME_4TB/Development/Scratch/archinstall-rs-vm/`.
- Every changed behavior gets a test that fails without the change. Installer paths that create,
  unlock or boot something get a VM scenario that installs and boots, and where practical a note of
  what a pre-change binary does with it.
- Comments explain why. Commits use `fix:`/`feat:`/`test:`/`docs:` and end with the
  `Co-Authored-By` line.

## Decisions

### F09 Manual partition encryption

1. The manual editor gets an "Encrypt with LUKS2?" step (No preselected) after the filesystem step,
   offered for ROOT and OTHER partitions. It is not offered for BOOT (ESP), BIOS_BOOT or SWAP.
   An OTHER partition mounted at `/boot` or `/efi` cannot be encrypted (refused by the planner,
   which also covers loaded configurations).
2. One passphrase covers every LUKS volume of the install. In manual mode the Disk Encryption screen
   offers only the passphrase entry and confirmation (no type or partition selection) and lists the
   partitions marked for encryption; its text no longer refers to a step that does not exist.
   The F02 rule stays: any LUKS volume needs a confirmed, non-empty passphrase before any destructive
   step, and the message names where to set it.
3. Editing a created row keeps every field the edit flow does not change (`encrypt`,
   `mount_options`, `flags`) and preloads the current encryption choice.
4. Mapper names are unique per plan and derived from the mountpoint: `/` gives `cryptroot`, any other
   mountpoint gives `crypt` + the path with `/` replaced by `-` (for example `/home` gives
   `crypthome`, `/var/log` gives `crypt-var-log`, sanitised to `[A-Za-z0-9_-]`). The planner refuses a
   plan in which two volumes share a mapper name.
5. Non-root LUKS volumes are unlocked at boot through `/etc/crypttab` entries
   (`<mapper> UUID=<luks uuid> none luks`), written after `genfstab`. No keyfiles. The root volume
   keeps the existing kernel-option path (`rd.luks.name=` / `cryptdevice=`). The initramfs
   encryption hook is added when the root is encrypted (a root-only notion such as
   `root_encrypted()` replaces the global `has_encryption()` for hook and kernel-option decisions;
   GRUB cryptodisk still follows whether `/boot` lies on LUKS).
6. Scope limit: no encrypted swap, no per-volume passphrases, no keyfiles.

### F10 Pre-mounted encrypted volumes

1. For every planned mount, the pre-mounted planner reads the source's block ancestry (`lsblk -J -s`
   style inverse tree, through a seam like `pre_mounted_plan_from` so tests feed JSON) without
   reformatting anything, and records an existing LUKS volume (mapper name, backing device) in the
   plan.
2. Supported: a mount directly on a LUKS (LUKS1 or LUKS2) mapper, including a btrfs subvolume on it.
   The root gets the encryption hook and unlock options exactly as in the other modes; non-root
   volumes get `crypttab` entries as in F09; GRUB gets cryptodisk when `/boot` lies on LUKS.
3. Refused before install with a message naming the device: a planned mount whose ancestry contains
   LVM, RAID, another dm target or a LUKS device with a detached header. These are not silently
   installed as unencrypted.
4. Pre-mounted mode still never closes, formats or unmounts the user's devices (pre-cleanup stays
   skipped; nothing in the plan may make `luks_mapper_names()` feed a close in pre-mounted mode).

### F18 One UKI compatibility rule

1. One function decides whether a UKI is used: UEFI firmware and a loader other than GRUB
   (systemd-boot, EFISTUB, Limine), and the UKI flag set. UKI menu visibility, the toggle, config
   load, `uki_requested`, package selection (`systemd-ukify`), mkinitcpio presets and boot entries
   all use it. The inline copies in `system.rs` go.
2. On BIOS the UKI screen is hidden and the flag has no effect (as with GRUB today). A loaded
   configuration that sets UKI on a BIOS machine loads with a warning that UKI applies to UEFI only.
   The install summary says when UKI is set but not used. Limine on BIOS with the flag set installs
   `protocol: linux` entries; the old refusal becomes unnecessary.
3. The unreachable Limine clause `index == 2 && secure_boot` goes, as does the unguarded duplicate
   toggle in `dispatcher.rs` if it is unreachable (otherwise it uses the same rule).

### F19 Enforced Secure Boot

1. archinstall-rs signs nothing, so the install gate refuses to install while Secure Boot is
   enforced (enabled and not in Setup Mode), for every loader, with a message that says why and
   that Secure Boot must be disabled in the firmware (signing is a separate future plan).
2. The state is detected again right before validation (the override seam still wins). Setup Mode
   and Unknown are not refused; the install summary and the Bootloader info show the state, and
   Unknown says that enforced Secure Boot would stop the installed system from booting.
3. The EFISTUB "force UKI when Secure Boot is on" policy only served installs that are now refused;
   it is removed with its toggle lock and its validation message.

### F32 One effective pacman configuration

1. Optional repositories become typed IDs: `multilib`, `testing`, `AUR` (AUR stays a helper flag).
   `testing` enables the current `[core-testing]` and `[extra-testing]` sections, and
   `[multilib-testing]` when multilib is also selected. The legacy `[testing]`/`[community-testing]`
   edits go. Saved configurations keep the same strings.
2. One pure function produces the effective `pacman.conf` text from the live `/etc/pacman.conf`
   plus the selection (optional sections uncommented, custom repositories appended). The install
   writes it once to a private live path, and every host-side package command uses it: the database
   refresh (`pacman --config`), `pacstrap -C … -K /mnt`, and the dry-run preview. The same file is
   installed as the target's `/etc/pacman.conf`. Dry-run writes nothing outside a private temporary
   file.
3. Package validation at the install gate resolves packages against the effective configuration.
   When the selection adds sections the host has no databases for, the gate refreshes those
   databases first (bounded by a timeout) or reports clearly that it could not.
4. Custom repositories: the name must be a valid pacman section name (`[A-Za-z0-9_.-]`, not
   `options`, not an official repository name, unique); the server URL must be a single
   `http(s)://` or `ftp://` URL without whitespace (`file://` is refused: the installed system
   would keep a repository path that only existed on the live system, and its first `pacman -Sy`
   would fail). Signature semantics: `Never` needs
   nothing; `Optional` and `Required` need the repository's full 40-hex-digit key fingerprint, which
   the install imports and locally signs in the live keyring before the refresh and in the target
   keyring after pacstrap (`pacman-key --recv-keys`, `--lsign-key`). The config gets an optional
   `key_fingerprint` field; older configs without it load, and the gate refuses a signed custom
   repository without a fingerprint and says how to fix it.

### Docs

Correct every stale claim the audit lists (multi-kernel entries and per-kernel UKI presets,
`linux-hardened`, bootloader list, LVM/RAID as model plumbing only, post-install scripts not
implemented, ALSA wording, unattended-mode version, repository behavior after F32) in README and
`Documents/` (not release notes, not `Documents/Plans/`). Remove the empty `init_*` stubs whose
features exist. Update USAGE/CONFIGURATION for every user-visible change above, the VM README
scenario table, and the `TODO_SUMMARY.md` rows for F09, F10, F18, F19, F32.

## Checklist

| # | Requirement | Evidence |
| --- | --- | --- |
| 1 | F09: encrypt step for ROOT/OTHER, not BOOT/BIOS_BOOT/SWAP; encrypted /boot or /efi refused | unit tests, VM |
| 2 | F09: manual passphrase entry on Disk Encryption screen; gate message points there | unit tests, VM |
| 3 | F09: edit keeps encrypt, mount_options, flags | unit test |
| 4 | F09: unique mapper names, duplicate refused | unit tests |
| 5 | F09/F10: crypttab for non-root LUKS volumes; root unlock unchanged; hook follows root encryption | executed-writer tests, VM boot |
| 6 | F10: pre-mounted LUKS root detected, hooks/options/cryptodisk applied, user devices untouched | seam tests, VM boot |
| 7 | F10: LVM/RAID/other dm/detached-header ancestry refused before install | seam tests |
| 8 | F18: one UKI rule used everywhere; BIOS hides UKI; config load warns; summary says not used | unit tests |
| 9 | F18: Limine on BIOS with flag set gets protocol: linux entries, no ukify | unit tests (VM optional) |
| 10 | F19: enforced Secure Boot refused for every loader; Setup Mode/Unknown allowed and shown; re-detect before validation | unit tests via override seam |
| 11 | F19: EFISTUB force-UKI policy removed | unit tests |
| 12 | F32: typed optional repo IDs; testing = core-testing/extra-testing(/multilib-testing) | unit tests |
| 13 | F32: one effective pacman.conf used for refresh, pacstrap -C, dry-run and target | unit tests, VM |
| 14 | F32: gate validation against effective config | unit tests |
| 15 | F32: custom repo name/URL/fingerprint validation; key import live and target | unit tests; VM installs a package from an unsigned custom repo served in the live system (key import from a keyserver is unit-tested only) |
| 16 | Docs and stubs reconciled | review |
| 17 | Full gate green on the final tree | command output |
