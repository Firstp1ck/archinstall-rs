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
3. The install gate does not validate packages and gets no network refresh. The package lookup
   (Additional Packages input, the dry-run "not found" note) uses the effective configuration with
   the live system's databases and exact names (package or group, no regex). A name it cannot find
   is accepted with a visible note when the selection adds repositories the live system has no
   databases for (testing, custom, or multilib absent on the host), and refused otherwise; pacstrap
   then fails clearly if it really does not exist.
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

## Accepted edge cases (Neon plan search, verified)

Workstream S = storage (F09, F10), B = boot (F18, F19), R = repositories (F32).

| # | WS | Edge case and required handling |
| --- | --- | --- |
| E1 | R | `TrustedAll` is not a pacman value: emit `TrustAll`, keep loading `TrustedAll` as an alias. `Optional` emits `Optional` (package and database optional), not `PackageRequired`. Every generated config is parsed by the real `pacman-conf --config` in a test. |
| E2 | R | No refresh at the gate (see F32.3). Package lookup never writes the live pacman databases from the TUI. Unit tests never run host `pacman` (seam). |
| E3 | R | Lookups are exact: package names with `+`/`.` and groups (`xfce4`, `gnome`) resolve. Additional Packages input uses the effective configuration. |
| E4 | S | Manual mappers: refuse (before the erase confirmation) when `/dev/mapper/<planned name>` already exists and is not backed by the target disk; pre-cleanup closes only mappers backed by the target. |
| E5 | S | Pre-mounted sources are normalised (`[/@]` subvolume suffix stripped) before ancestry probes and comparisons. Pre-mounted LUKS volumes are stored apart from created ones, never feed `luks_mapper_names()`/pre-cleanup, and `boot_dir_encrypted()`/`root_encrypted()` see both. |
| E6 | S | When the root is encrypted, the generated options script fails (`exit 1`) instead of falling back to `root=UUID=` if `cryptsetup status` fails; `/dev/dm-N` sources resolve to the mapper name; pre-mounted mapper names must match `[A-Za-z0-9_.-]+` (not starting with `-`/`.`), else refused. |
| E7 | S | Pre-mounted ancestry allowlist: unencrypted `part->disk`/`disk`, or exactly one `crypt` directly over `part->disk`/`disk`. Refuse `lvm`, any `raid*`/`linear`, `mpath`, other dm, nested crypt, several parents. Each `crypt` is confirmed through a `cryptsetup status` seam: type LUKS1/LUKS2, no detached header, backing device equals the lsblk child. Any probe error refuses (fail closed). |
| E8 | S | `/etc/crypttab` is written fresh each run (temp file, mode 0600, rename), one line per distinct non-root LUKS volume, never the root's mapper, `[ -n "$uuid" ] \|\| exit 1` per entry. Encrypting a partition at `/usr` or `/etc` is refused (manual and pre-mounted). |
| E9 | S | Disks `[ Continue ]` in manual mode does not demand the passphrase (it is set on the next screen); `StoragePlanner::compile` and the install gate still do. |
| E10 | S | Pre-mounted: an ESP or `/efi` inside LUKS is refused; `/boot` inside LUKS only with GRUB and not as the ESP. Non-block swap (zram, swapfiles) and pseudo filesystems are skipped by the ancestry probe; LUKS-backed swap is refused. |
| E11 | R | Ordering: live key import before the host refresh; after pacstrap and before SysConfig, keys go into the target keyring from the live keyring (`pacman-key --export … \| arch-chroot /mnt pacman-key --add -`, then `--lsign-key`), no second keyserver fetch. The pacstrap retry path also uses `-C`. The effective config lives in a root-only private directory for the whole install and is installed into the target after pacstrap (no `.pacnew`). |
| E12 | B | Secure Boot override becomes a typed state (`Enforced`, `Disabled`, `SetupMode`, `Unknown`) so every state is testable through the gate; BIOS is never "enforced"; status text puts Setup Mode before Enabled; bootctl `disabled (setup)` sets Setup Mode; gate tests do not depend on the host's firmware. Dry-run does not mount efivarfs. |
| E13 | S | Manual mode: confirming the passphrase never opens the partition list; Install summary and Disk Encryption info derive LUKS from the plan's encrypted partitions; changing disk mode clears the passphrase. |
| E14 | S | Planner refuses `encrypt=true` on BOOT, BIOS_BOOT and SWAP (loaded configs too). Mountpoints are normalised before the `/boot`, `/efi`, `/usr`, `/etc` checks. Mapper formula: `/` gives `cryptroot`; any other mountpoint gives `crypt-` + trimmed path with `/` as `-` (`/home` gives `crypt-home`, `/var/log` gives `crypt-var-log`), sanitised, non-empty, at most 127 bytes; collisions refused. (Replaces the examples in F09.4.) |
| E15 | S | Edit flow: size preload picks an exact unit (no 512 MiB becoming 0 GiB), the filesystem popup preselects the current filesystem, the OTHER mountpoint is not reset to `/mnt`, Esc during an edit clears the edit index. |
| E16 | R | Section-aware transform: testing sections sit directly before their base section; an optional section active on the host but not selected is commented out; only the header and its own `Include`/`Server` lines are uncommented. Name blocklist covers every official, staging, unstable and legacy name, `options`, and any section already in the base config; names may not start with `-`/`.`. URLs: non-empty host, no whitespace, control characters or `#`; `$repo`/`$arch` allowed. |
| E17 | R | Custom repo name/URL/server and the new fingerprint popups render as text inputs. Fingerprints are normalised (spaces removed, upper-case) before the 40-hex check. Custom repositories can be removed in the Mirrors screen so a loaded repo without fingerprint can be fixed in the TUI; `key_fingerprint` is `#[serde(default)]`. |
| E18 | B | Changing the bootloader with Left/Right also refreshes UKI visibility; the summary shows UKI as "set, not used (BIOS/GRUB)" when it does not apply; `planner.rs` and both `bootloader.rs` copies route through the one rule. |
| E19 | S | `dev/vm/guest/drive.py` handles the new "Encrypt with LUKS2?" popup (`encrypt` field per partition, default No), skips the Encryption Type row in manual mode, and skips the Disk Encryption screen in pre-mounted mode while keeping the boot-phase unlock. Existing manual scenarios still pass. New popup kind is in the manual-popup and hide-search lists. |
| E20 | R | AUR is one typed ID; a config with `aur_helper` but no `AUR` in `optional_repos` selects AUR, the summary shows the helper, and a re-save keeps it. |

Deferred (pre-existing, outside these items): pre-mounted Limine on BIOS where `/boot` and `/` are on
different disks installs stage 1 to the root's disk (Neon item 21). Recorded as a known limitation.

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
| 18 | VM: manual unencrypted root + encrypted /home boots (no initramfs hook needed, crypttab unlock) | VM |
| 19 | VM: manual encrypted root (+ encrypted data volume) boots | VM |
| 20 | VM: pre-mounted btrfs-on-LUKS root boots (UEFI); BIOS GRUB with /boot inside it boots (cryptodisk with `[/@]` source) | VM |
| 21 | E1-E20 each have a test or VM check | tests |

## Built so far (orchestrator keeps this current)

- **B (F18, F19)** merged at `c436fe5` (worker `25e3724`, `1d7c135`; fixes `84d9bda`, `7d45deb`,
  `18d6794`, `c436fe5`). `AppState::uki_offered()` (UEFI and not GRUB) and `uki_applies()` (plus
  the flag) in `src/app/unified_kernel_images.rs` are the only UKI decision; `uki_requested` is
  gone. `SecureBootState` (`Enforced`, `Disabled`, `SetupMode`, `Unknown`) in `core/types.rs`;
  `secure_boot_override: Option<SecureBootState>`; detection goes through the `FirmwareProbe`
  trait in `src/app/secure_boot.rs` (tests install `secure_boot::fake`; a test that would probe
  the host panics). The gate re-detects and refuses `Enforced` before anything else, including
  the NetworkManager switch offer. The install review counts rendered (wrapped) lines for click
  targets. Tests: `src/app/install/boot_rules_tests.rs`. Reviews: Astra round 1 (1 minor), Neon
  diff (11 accepted, audit-mode item rejected: UEFI sets SecureBoot=0 in Audit Mode), Astra
  round 2 (all resolved after `c436fe5`).
- **R (F32)** merged at `e65c3ca` (worker `6f9d5dd`, `1e33cce`, `30a5158`, `095ce17`). Pure
  builder and rules in `src/core/repos.rs`, lookup seam in `src/app/repos.rs`
  (`pacman_host_override`, `test_pacman_host()`). One file `/run/archinstall-rs/pacman.conf`
  for refresh, both pacstrap calls and lookups; copied to the target after pacstrap together
  with the mirrorlist (deviation from F33's order, avoids `mirrorlist.pacnew`). Reviews: Fable
  round 1 (1 blocker `local` name, 3 minor), Neon diff (15 items: 11 accepted, 4 rejected or
  deferred: Included repos are a known limitation, non-x86_64 multilib, `[ core ]` trimming,
  interrupted-pacstrap keyring). Orchestrator decision from that round: active live sections that
  are neither official nor custom are commented out of the effective config, with a note. Fix
  worker `fix/p1-repos-r1` (from `4a10156`) is running.
- **S (F09, F10)** merged at `4a10156` (worker `5585cca`, `a6e8979`, `e9a6b3b`, `6b02a90`,
  `3daded3`). Merge renamed S's `uki_enabled`/`uki_requested` checks to `uki_applies()`.
  `StoragePlan.existing_luks`, `existing_mappers_override` (tests), `root_encrypted()`,
  `whole_disk_behind` (BIOS disk behind a pre-mounted LUKS root). Behavior changes: E6 boot
  options fail when the root mapper is not open; E10 `/boot` in LUKS only with GRUB. Five new VM
  scenarios pass. Astra round 1 and Neon diff search are running.
- **R round 1 fixes** merged at `84547a0` (`e9b30f6`, `6835f77`; new scenario
  `custom-repo-signed`). Fable round 2: all 17 resolved, no findings. The gpg-agent change is a
  precaution: the old binary also passed the signed scenario. Known limitations from round 2: a
  custom repo named like a disabled live section reuses its live database for lookups; the target
  agent is not killed when a target key import step fails (the install stops anyway); live
  systems with differently named base repos (Artix, ALARM) get them disabled; a dry run on a host
  without pacman reports names as not found; the Mirrors note re-reads /etc/pacman.conf per frame;
  steps need a POSIX-like `$SHELL` (zsh on the ISO); repos defined only in Included files are not
  seen; pre-mounted `--allow-discards` is not carried over.
- **S round 1 fixes** merged at `5caef47` (`e50949f`, `a8f6016`, `4142586`, `3f688bd`, `82f386e`;
  new scenario `premounted-luks-root-sdboot-uki-at-efi`, refused by the old binary, boots with the
  new one). Accepted from Astra round 1 (findings 2, 3; finding 1 kept as a refusal with its own
  message) and Neon (12 of 13; dm-N sources rejected because findmnt canonicalises them,
  `--allow-discards` deferred). Astra round 2: all 14 resolved, no findings. Known limitations: the
  fix-2 gate call site (whole-disk BIOS target) has no gate-level test, only its check; the closed
  root test of the boot-options script exits before `cryptsetup status`.
- **D (docs)** merged at `22d8387` (`c1a3a14`, `fbf6d85`), Sol round 1 (5 minor, all fixed:
  `7eb521c`, `06a5810` EFISTUB history docs, `00c89c9` encryption docs, F09 row and the last three
  empty init stubs).
