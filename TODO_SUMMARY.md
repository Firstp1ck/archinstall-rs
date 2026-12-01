# Feature gaps and follow-up overview

Audited on 2026-11-29 at commit `b52865b6a7d15c3a88f6a7c8f6949f49422d0335`, starting from a clean tree. This replaces the earlier TODO-derived backlog with a documentation/code comparison for future detailed plans. No installer behavior was changed.

The audit covered README, feature/status/usage/configuration/install/development docs, roadmap, release notes, storage/boot plans, EFISTUB notes, source, launch scripts and tests. Three read-only Sol audits covered storage, boot and system/configuration. Their findings were checked and consolidated with networking, repositories and installer lifecycle inspection.

## Assessment and priority

- **P0:** correct before relying on the affected installation path, especially preservation, credentials and first boot.
- **P1:** complete or correct existing selectable/documented behavior.
- **P2:** broader additions after existing paths are dependable.
- **Incorrect:** a concrete mismatch is visible in source. It does not mean the problem was reproduced in a VM.
- **Partial:** implementation exists but a required path/integration is missing.
- **Missing:** a documented/planned capability has no dedicated implementation.
- **Decision needed:** intent is insufficiently defined to plan implementation.

Individual assessments below are based on source inspection. Executed test evidence and runtime limits are recorded at the end. Evidence links refer to the audited revision; line numbers may move later.

## Existing paths to correct first

| ID | Priority / state | Feature and gap | Overview of needed work / evidence |
| --- | --- | --- | --- |
| F01 | P0 / Incorrect | Manual partition preservation: existing partitions appear in the editor, but execution recreates the label even with `wipe=false`; existing rows cannot be reused. | Define replacement/preservation explicitly, add create/reuse/format/delete semantics or constrain manual mode to whole-disk replacement, with matching confirmation. [Label creation](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/mod.rs:411), [row handling](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/input/popup/enter.rs:600). |
| F02 | P0 / Partial | LUKS can reach partitioning with an empty/unconfirmed passphrase. Missing credentials produce interactive cryptsetup commands with null stdin. | Validate encryption credentials before destructive work and require structured stdin commands. [Optional passphrase](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/planner.rs:120), [interactive fallback](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/mod.rs:252), [stdin](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/common/install_cmd.rs:88), [install validation](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/install/flow.rs:482). |
| F03 | P0 / Incorrect | Btrfs Standard/Extended installs into `@`, but shared kernel options omit the root subvolume and no default subvolume is set. Affects non-GRUB paths using this builder, including UKI. | Carry the planned root subvolume into boot configuration and verify plain/encrypted layouts through reboot. [Creation](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/mod.rs:518), [boot options](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/bootloader.rs:66). |
| F04 | P0 / Incorrect | ESP at `/efi`: non-UKI systemd-boot/Limine entries reference ESP files without deploying `/boot` artifacts there. GRUB writes config under the ESP despite retaining its default boot directory. | Define supported boot layouts, align artifact/config paths and reject unsupported combinations early. [Limine](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/bootloader.rs:317), [systemd-boot](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/bootloader.rs:463), [GRUB](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/bootloader.rs:485). |
| F05 | P0 / Incorrect | Root/user passwords enter double-quoted shell `echo` strings. Dollar expressions, substitutions and backslashes can change credentials or execute substitutions. | Send literal credentials to `chpasswd` through stdin and test exact preservation. [Root passwords](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/sysconfig.rs:119), [user passwords](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/usersetup.rs:40). |
| F06 | P0 / Incorrect | Switching default Desktop to Server/Xorg retains SDDM; packages exclude it but user setup still enables it. Inactive Server/Xorg selections can also leak packages/services into other profiles. | Apply consistent profile rules to packages/services and define retained selections. [Transitions](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/input/screens/experience.rs:58), [packages](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/system.rs:188), [enablement](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/usersetup.rs:65). |
| F07 | P0 / Incorrect docs | The documented bootstrap dry-run command puts `INSTALLER_FLAGS=...` after `./boot.sh`; it becomes an ignored argument, so dry-run is not enabled. | Correct the example and make flag forwarding testable. This opens live mode; installation still needs the ordinary TUI actions. [Example](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/Documents/INSTALL.md:56), [flag reading](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/boot.sh:37). |

## Storage and encryption

| ID | Priority / state | Feature and gap | Overview of needed work / evidence |
| --- | --- | --- | --- |
| F08 | Fixed | The mounted-target check walks the whole block tree of the target (partitions, LUKS, LVM) and refuses on any mount outside `/mnt`, on anything from another device mounted at or below `/mnt`, and when lsblk or findmnt fails. Pre-cleanup turns off only the target's swap. VM: `target-in-use-refused`, `target-leftover-mnt-allowed`, `mnt-foreign-mount-refused`. | — |
| F09 | P1 / Partial | Manual encryption is disabled while the screen tells users to configure it during creation. The editor has no such flow; edits reset encryption/mount options and non-root mapper names can collide. | Add partition encryption/credentials, preserve edit state, use unique mappers and configure non-root unlocking. [Screen](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/disk_encryption.rs:16), [finalization](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/input/popup/enter.rs:65), [mappers](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/planner.rs:422). |
| F10 | P1 / Partial | Pre-mounted encrypted roots lose encryption metadata and therefore unlock hooks/options. | Discover mounted-device ancestry without reformatting and retain unlock requirements. [Plan](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/planner.rs:682), [encryption detection](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/mod.rs:844). |
| F11 | Fixed | NTFS is no longer offered; ROOT offers only Linux filesystems. One `mkfs` mapping serves every path and the planner rejects any name it cannot create (and FAT/swap as root) instead of formatting ext4. VM: `manual-xfs-root-fat-data`. | — |
| F12 | Fixed | The manual editor has a BIOS_BOOT role (1 MiB, no filesystem). Boot partitions are checked against the real firmware and bootloader: UEFI needs a FAT ESP, GRUB on BIOS+GPT needs BIOS_BOOT, msdos rejects it. Zero sizes and starts inside the first MiB are rejected; free space keeps the first and last MiB and MiB alignment. VM: `bios-grub-manual-gpt`, `bios-grub-manual-no-biosboot-refused`. | Device-size bounds for config-loaded byte offsets are still checked only by parted. |
| F13 | Fixed | Every planned mount must be active from its planned device (findmnt + realpath), every planned swap must be active on its own device, and created filesystems must have the planned type; each check fails the install. `/etc/fstab` is written fresh from `genfstab`, so retries and reused roots keep no stale or duplicate entries. VM: `premounted-retry-fstab`, `btrfs-std-luks-uki`. | — |
| F14 | P2 / Partial | First-class LVM, RAID, LVM-on-LUKS and LUKS-on-LVM: primitives exist, but real planner paths return empty stacks and no guided/configurable topology exists. | Add UI/schema, sizing/topology validation, tools, persistent assembly/unlock configuration and early-boot layer ordering. [Primitives](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/mod.rs:170), [planner](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/planner.rs:229). |
| F15 | P2 / Partial | Automatic swap only has a toggle/computed size despite advertised sizing/custom swap. Manual swap partitions exist; swapfile/compressed-swap workflows do not. | Add sizing and clear mode semantics; separately plan zram compression, retaining requested zstd default and lzo-rle/lzo/lz4/lz4hc choices where supported. [Input](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/input/screens/swap.rs:19), [usage](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/Documents/USAGE.md:88). |
| F16 | Fixed | The manual preview numbers partitions by start offset, the same order the planner uses (shared `spec_start_sort_key`). | — |

## Boot and kernel delivery

| ID | Priority / state | Feature and gap | Overview of needed work / evidence |
| --- | --- | --- | --- |
| F17 | Fixed | The UKI fallback hook and the Limine hook are written through quoted heredocs, so the hook keeps `$f` and a kernel upgrade refreshes `EFI/BOOT/BOOTX64.EFI`; `startup.nsh` comes from the refresh helper with the options expanded at install time. VM: `efistub-uki-kernel-hook`. | — |
| F18 | P1 / Partial | Limine on BIOS can enable UKI and receive `protocol: efi` entries. | Share firmware/loader/image compatibility rules across UI/config/planning. [UKI policy](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/bootloader.rs:94), [entries](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/bootloader.rs:278). |
| F19 | P1 / Missing signing | Secure Boot detection/automatic EFISTUB UKI exist, but signing, enrollment, verification and upgrade signing do not. | Explain/block unsupported enforced Secure Boot before installation; separately plan trust/key ownership and signing maintenance. [Policy](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/secure_boot.rs:88), [validation](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/install/flow.rs:545). |
| F20 | Fixed | EFISTUB fails the install when there is no boot path: an empty root or LUKS UUID, a missing kernel or initramfs, a UKI that was not built, or (without UKI) no firmware entry, since `startup.nsh` only runs from a UEFI shell. The GRUB LUKS options step also stops on an empty lookup. VM: `efistub-no-uki`, `efistub-uki-kernel-hook`. | — |
| F21 | P2 / Missing | rEFInd, requested in the prior backlog, is absent. | Add packages, configuration identity, firmware constraints, entries and upgrade behavior. [Current loaders](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/bootloader.rs:408). |

## Configuration, accounts and interaction

| ID | Priority / state | Feature and gap | Overview of needed work / evidence |
| --- | --- | --- | --- |
| F22 | Fixed | Popups and the command line get keys before the global shortcuts. In a text field or an active search every printable key is text, including `q`, `/` and Space; `q` closes only list popups and Esc closes any popup. `:q` and `:wq` can be typed. VM: `credentials-special-chars` (passwords with `q`, `/` and spaces). | — |
| F23 | Fixed | The install gate requires every listed user to have a valid, unique name and a password, and says that saved configurations keep no passwords. Edit user continues from the name into the password, confirmation and sudo popups and updates that account. Add and Edit reject empty passwords, empty names and duplicates. VM: `user-loaded-edit-password`. | — |
| F24 | Fixed | Save writes through a temporary file and a rename, returns serialization and write errors, and the Save screen shows either the written path or the error. Abort's "save before exit" stays open on a failed save instead of exiting. Unit tests only: the change does not affect the installed system. | — |
| F25 | Fixed | Every load starts from the fresh-session default for each mode, locale and AUR field, so nothing from an earlier load survives. Empty values are reported as missing sections and unknown values as load warnings (mode, encryption, btrfs preset, bootloader, audio, experience, network, keymap, locale, region, optional repository, AUR helper, custom repository signature). Regions are saved by country name and matched by name, so rows with an old mirror count still load. VM: `mirrors-regions-by-name`. | — |
| F26 | Fixed | One rule module (`core::identifiers`) checks the hostname (RFC 1123 labels, at most 64 characters), the timezone (tzdata name shape, no path components) and every package name pacstrap receives (PKGBUILD rule). The hostname popup and the install gate use it, so loaded configurations are checked too; usernames were already covered (F05, F23). The target refuses a timezone with no zoneinfo file instead of leaving a dangling link. VM: `hostname-shell-syntax-refused`. | — |
| F27 | Fixed | The locale parser reads only `name charmap` entries from `/etc/locale.gen` (commented or not), so description lines no longer appear as locales, and it records each locale's charmap. The install gate refuses an encoding the selected locale is not generated with and names the matching encoding. VM: `locale-de-utf8`, `locale-encoding-mismatch-refused`. | — |
| F28 | P2 / Partial | Keyboard handling only calls `loadkeys` live and writes target console configuration; GUI/desktop layout setup is absent and live failures are ignored. | Define console/XKB mappings and apply/report them for supported sessions. [Live](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/locales.rs:30), [target](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/sysconfig.rs:71). |
| F29 | P2 / Fixed for desktops | A desktop selected by name without its package map now installs the package pane's defaults (`ActiveProfile`). Server and Xorg types loaded without a package map still install none. | Apply the same default fallback to server and Xorg types. [Loading](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/config/io.rs:681), [packages](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/system.rs:198). |
| F30 | P2 / Missing | User shell/groups selection: Bash and optional wheel are hardcoded. | Add UI/schema, shell packages and account configuration. [Setup](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/usersetup.rs:19). |
| F31 | Fixed | The documents no longer claim an ALSA-only option. They list PipeWire, PulseAudio and no audio server, and say that without a server programs use the kernel's ALSA drivers and no ALSA utilities are installed. Documentation only. | — |

## Networking, repositories and install lifecycle

| ID | Priority / state | Feature and gap | Overview of needed work / evidence |
| --- | --- | --- | --- |
| F32 | P1 / Partial | Optional/custom repos only modify target pacman.conf; search, refresh and pacstrap use host config without an explicit selected config. Testing only edits the legacy section names in source. | Use one effective package-manager config for validation/bootstrap and persistence; define repository IDs and signature/trust semantics. [Edits](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/system.rs:17), [search](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/additional_packages.rs:158), [pacstrap](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/system.rs:287). |
| F33 | Fixed | The install gate accepts a region, a custom server or both. The country list drops reflector's header and rule rows, and a failed `reflector --list-countries` is no longer cached: Regions explains the failure and retries when opened again. The live system's mirrorlist is built before pacstrap, and the target's copy is written after mounting instead of into the directory the mounts hide. VM: `mirrors-custom-server-only`. | — |
| F34 | Fixed | One rule module (`core::network_input`) checks static settings. The address must be IPv4 with a prefix length of 1 to 32, and zero octets such as `10.0.0.2` are accepted. The optional gateway must be another host in that subnet. DNS takes several IPv4 or IPv6 servers separated by commas or spaces. The install gate refuses Manual mode with no interface, a duplicate interface or an invalid entry, and configuring an interface again replaces it. networkd files are written from quoted printf arguments, not a format string. Scope: IPv4 addresses only. VM: `network-manual-static` (with F36). | — |
| F35 | Fixed | Copy ISO network copies the live system's networkd files instead of rebuilding them from current addresses, so the ISO's `20-ethernet.network` (`Name=en*`, `DHCP=yes`) keeps a DHCP link on DHCP. Without any live file, wired interfaces get a DHCP file. Known iwd networks (`*.psk`, `*.open`, `*.8021x`) are copied with iwd, which is installed and enabled only then. The file check uses commands, not shell builtins, because steps run in the live user's shell (zsh on the ISO). Scope: addresses set by hand with `ip` are not copied. VM: `network-copyiso-dhcp`, `desktop-copyiso-aur`. | — |
| F36 | Fixed | Saved configurations keep the Manual interface list (`[[network.interfaces]]`: name, DHCP or Static, address, gateway, DNS list). Each load replaces the list. Manual mode without interfaces is reported as a missing section, and an invalid entry (including an interface name that is not a valid Linux name) as a load warning. The install gate checks the list again. VM: `network-manual-static`. | — |
| F37 | Fixed | Scope: AUR installs the yay or paru helper only; additional packages come from the repositories (USAGE says so). The helper is built by one chroot script whose `EXIT` trap removes the `aurbuild` user, its home, its sudo rule and the build directories whether the build succeeds or fails. Tests: `a_failed_aur_build_still_removes_the_build_user_and_its_sudo_rule`, `the_aur_step_builds_the_selected_helper`. VM: `aur-build-failure-cleanup` blocks the AUR host and checks the target after the failed install. | — |
| F38 | Fixed | The install thread ends every run with one result: succeeded, failed (the failing step, or the panic message) or cancelled. Completion and the reboot prompt follow that result instead of section markers and channel closure, and a thread that stops without a result counts as failed. Ctrl+C during an install asks first; Stop sends SIGTERM to the running step's whole session (`script` makes it a session leader), waits up to 10 s for it, kills what remains and starts no further step. A second Ctrl+C after a stop quits. The progress pane's title names the result. The unused stdout install mode was removed. Tests: `install_thread::*`, `install_control::*`. VM: `install-stop-during-pacstrap`. The documented end-of-install log hang is still unreproduced (STATUS.md). | — |
| F39 | Fixed | Dry-run and live installs build the same pacstrap command from the full selection. A dry run lists packages this host's repositories lack in an `echo` step before pacstrap instead of removing them from the preview. Test: `dry_run_previews_the_same_pacstrap_command_as_a_live_install`. No VM scenario: the change only affects the dry-run preview. | — |
| F40 | Fixed | `boot.sh` uses a local binary when one exists. Otherwise it downloads the latest release's binary and `SHA256SUMS` into a temporary directory, installs the binary only when its checksum matches, and removes the directory on any failure. A failed download or checksum stops the script before a terminal is launched. Failed `pacman` steps now print a warning instead of being silenced. Checked by `tests/boot_sh.rs` (verified, mismatched and failed downloads) and once against the v0.2.3 release; no VM scenario, since the ISO path does not download. | — |

## Planned capabilities for separate future plans

These preserve the previous backlog/roadmap scope. Additional Packages can install some packages, but does not configure these integrations.

| ID | Priority / state | Feature | Overview of needed work |
| --- | --- | --- | --- |
| F41 | P2 / Missing | CLI config/unattended mode; documented `--help` also has no handling. | Add argument validation/help, validated config, headless execution, credential input, destructive-action authorization and exit statuses. Preserve disk re-confirmation unless an explicit automation contract replaces it. [Entry point](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/main.rs:29), [load safety](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/config/io.rs:579). |
| F42 | P2 / Missing | Post-install scripts, despite roadmap marking them done. | Define host/chroot context, ordering, credentials, failures and logs; add schema/execution. No script field/stage exists in [AppConfig](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/config/types.rs:127) or [flow assembly](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/install/flow.rs:607). |
| F43 | P2 / Missing | English/German installer UI. | Extract strings, add language selection/persistence/fallback. This is separate from existing target locale configuration. [Embedded UI strings](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/network_configuration.rs:33). |
| F44 | P2 / Missing integrations | U2F login, Bluetooth, CUPS, NetworkManager+iwd backend selection. | Add settings/packages and PAM/service/backend setup with first-boot checks; U2F needs enrollment/recovery. No dedicated workflows exist in the current [schema](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/config/types.rs:127) or [system setup](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/sysconfig.rs:34). |
| F45 | P2 / Missing targets | Niri, River, Xmonad, labwc, COSMIC. | Add supported package/session/driver/login-manager choices and defaults through a consistent catalog. [Current environments](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/common/env_packages.rs:4). |
| F46 | P2 / Missing integration | Timeshift/Snapper and grub-btrfs. | Define snapshot ownership, subvolume compatibility, schedules/retention, restore and GRUB menu integration. Depends on F03. [Current subvolume setup](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/storage/mod.rs:518). |
| F47 | P2 / Missing or decision needed | Cloud-init, Ansible generation, templates and network installation. | Cloud-init/Ansible are absent. Presets already cover basic templates; specify additional template needs. Define “network installation” because normal installs already download packages. [Roadmap](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/Documents/ROADMAP.md:44), [presets](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/app/config/presets.rs:1). |

## Already implemented and stale documentation

Do not turn these into from-scratch implementation tasks. Their correctness limits remain covered above.

| Existing implementation | Correction needed |
| --- | --- |
| Multi-kernel boot entries/per-kernel UKI presets and `linux-hardened`. [Artifacts](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/bootloader.rs:26), [preset loop](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/sysconfig.rs:180), [tests](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/tests/logic.rs:860). | Remove single-default-kernel claims from status/usage/boot plan. Tests establish generated-command coverage, not successful reboot. |
| Kernel selection/input, automatic LUKS credential popups/stdin, mkinitcpio encryption hooks, btrfs presets and pre-mounted detection. | Replace stale initialization TODOs; distinguish primitives from missing manual/stack integration. Storage Phase 6 completed extensibility, not first-class LVM/RAID installation. |
| Hostname/root-password dialogs, NTP toggle/target enablement, target locale generation, save/load UI and preset discovery. | Empty initializers/pre-install locales stub do not mean the whole feature is absent. Track validation, application and round-trip gaps. |
| Yay/paru installation in [SysConfigService](/mnt/SSD_NVME_4TB/GitHub/archinstall-rs/src/core/services/sysconfig.rs:131). | Stale helper-install TODO removed. F37 settled the scope as helper-only and added failure cleanup. |
| EFISTUB dynamic ESP handling, microcode, per-kernel entries, duplicate cleanup, boot ordering and upgrade helpers. | Reconcile historical EFISTUB audit/issues with current code rather than copying old findings. F17/F20 cover remaining source-backed gaps. |
| Custom mirror/repo entry/persistence and Desktop/Server/Minimal/Xorg scaffolding. | Replace blanket missing/done descriptions with actual limits in F06/F22/F32/F33. ALSA-only and post-install scripts are advertised beyond implementation. |

Current status, feature, usage/configuration docs, roadmap and delivery plans disagree. Reconcile current user-facing docs after feature decisions; preserve historical release notes. The v1 roadmap’s stable API and official repository inclusion are support/distribution decisions, not currently selectable features.

## Validation evidence and remaining uncertainty

- `/home/firstpick/.local/bin/t3-build cargo test --locked` passed, exit 0. Compilation took 28.40 seconds; 70 library tests, the same 70 compiled through the binary, and 44 integration tests passed. No doc tests exist. The duplicated 70 tests are not independent coverage.
- Tests mostly inspect command strings/models. They do not establish generated shell expansion, effective package-manager config, partition preservation, reboot, failure cleanup or upgrade behavior. Some also exercise deprecated partitioning/mounting/fstab services instead of the active storage path.
- No installer commands, formatting, mounts, firmware changes, target package installation, GUI launches or VM installations were performed. No full security/dependency audit was performed. Findings are not an exhaustive runtime certification.
- Future fixes need focused checks for event dispatch, config round trips/errors, profile changes, generated script contents/execution and failure cleanup. Storage/boot changes then need isolated VM install/reboot/upgrade checks across BIOS/UEFI, `/boot`/`/efi`, flat/subvolume btrfs, LUKS, supported loaders and kernels.
- Live/target tool availability for each filesystem/storage mode remains unverified. Package planning is independent of storage; validate filesystem utilities, cryptsetup, LVM/RAID tools and actual dependency closure rather than assuming availability.
- Reproduce the documented log-completion hang before naming its cause. Inspection establishes lifecycle gaps, not that specific root cause.

For later detailed plans, start with F01–F07, then complete existing storage/config/network/boot paths. Treat advanced storage and the planned additions as separate expansion work after prerequisites and acceptance criteria are agreed. This is a recommended order, not an implementation commitment.

## Status of F00–F07 (2026-11-30)

All seven fixes and the VM harness (F00) are merged on `fix/misc` (pushed). Reviews, dispositions and the ledger are in `/mnt/SSD_NVME_4TB/Development/Reviews/archinstall-rs-F01-F07/`.

| ID | Merged at | VM evidence (`dev/vm/run-scenario`) |
| --- | --- | --- |
| F00 | `cabb42d` | Harness itself; baseline-ext4-sdboot, ext4-grub-uefi pass. |
| F01 | `b7889a4` | Covered by every auto-mode scenario (whole-disk erase confirmation). |
| F02 | `7feec1b` | Not needed (validation only); LUKS scenarios pass. |
| F03 | `0438dae` | btrfs-std-sdboot, btrfs-std-luks-uki pass; pre-F03 binary fails at boot. |
| F04 | `e7460ea`, Disks notice `e07650f` | grub-efi-at-efi-premounted, sdboot-uki-at-efi-premounted pass; pre-F04 binary fails at `grub-mkconfig`. |
| F05 | `783b704` | credentials-special-chars passes (hostile passwords, wrong password rejected). |
| F06 | `f9d9163` | Not needed (package/service selection). |
| F07 | `bdef48b` | Not needed (`tests/boot_sh.rs`). |

Follow-ups found while doing them, and their status on `fix/misc`:

| Follow-up | Status |
| --- | --- |
| Best-effort auto layout supports btrfs only | Done on `feat/auto-layout-filesystems`: btrfs (default), ext4 or xfs root (`0ad1339`, `[disks] root_filesystem`; older configs load as btrfs) and the root's tools package. No defect: nothing offered a filesystem choice before. VM: `auto-ext4-luks-swap-sdboot` and `auto-xfs-grub-bios` pass (`4356e69`), and a `69597c5` binary fails the xfs scenario. Manual and pre-mounted installs now get the tools of every filesystem they create or mount (`3c6d0a4`); VM `manual-btrfs-xfs-f2fs-tools` and `premounted-xfs-f2fs-tools` pass (`a8dacc1`), and a `69597c5` binary installs none of the four packages. |
| Manual "rest of disk" ROOT size can end past the device | Already fixed before this pass. |
| zram and RAM disks offered as targets | Fixed in `69954f2`. |
| GRUB with an encrypted `/boot` | Fixed in `cc373c8`. Best-effort on BIOS with LUKS puts `/boot` inside the LUKS2 root (manual mode cannot encrypt, pre-mounted is F10), and `grub-install` refused it after the disk was erased. GRUB now gets `GRUB_ENABLE_CRYPTODISK=y`; GRUB 2.16 unlocks the default Argon2id keyslot, so no PBKDF2 fallback is needed. VM: `bios-grub-luks-encrypted-boot` passes; the pre-fix binary stops at `grub-install`. Limine on BIOS: see the next row. |
| Limine on BIOS with Best-effort + LUKS | Fixed in `d6e1fce`. Limine reads only FAT, but Best-effort on BIOS gave it GRUB's layout (BIOS boot partition + btrfs root, here inside LUKS2): the install reported success and the disk stopped at "Stage 3 file not found", with or without LUKS. Limine on BIOS now gets a 1 GiB FAT32 `/boot` after the BIOS boot partition (Limine 12 still needs that one on GPT); any other Limine-on-BIOS layout without a FAT `/boot` is refused (Disks notice, Install error). VM: `bios-limine-luks-auto` passes; the pre-fix binary panics in Limine's stage 2. Tests: `limine_on_bios_gets_a_fat_boot_partition_in_the_automatic_layout`, `limine_on_bios_without_a_fat_boot_is_refused`. |
| msdos label: BIOS boot partition and named `mkpart` | Fixed in `ce5e4b0`. parted's msdos `mkpart` takes a partition type, not a name, and msdos has no `bios_grub` flag, so any install with `label = "msdos"` erased the disk and failed at the first `parted mkpart`. Partitions on msdos are now primary, Best-effort leaves out the BIOS boot partition (GRUB and Limine use the MBR gap), and validation refuses a BIOS boot partition or more than four partitions on msdos in every mode. VM: `bios-grub-auto-msdos`, `bios-limine-auto-msdos` pass; pre-fix binaries stop at `parted mkpart biosboot`. A logic test runs the generated parted commands against a disk image on both labels. |
| Stop during pacstrap sometimes leaves `/mnt/proc` mounted | Fixed in `62c4a15`. Found by the full VM sweep of `fix/misc` at `e581d9c`: `install-stop-during-pacstrap` failed its check with `/mnt/proc` still mounted (it had passed before, so the failure is a race). Stop sends SIGTERM to the step's session; when the step's shell, the session leader, dies, the kernel sends SIGHUP to the rest of the step, and that killed pacstrap's EXIT trap partway through its `umount`. Shell steps now start with SIGHUP ignored (`env --ignore-signal=HUP script …`), so the trap finishes; processes still running after 10 s are killed as before. VM: three runs pass on the fixed binary; the failed pre-fix run is kept (`20261130T233554Z`). Test: `a_stopped_shell_step_finishes_its_exit_trap` (fails without the fix). |
| Encrypted GRUB `OPTS=$(…)` lacks `\|\| exit 1` | Already fixed before this pass. |
| `findmnt`/`blkid`/`cryptsetup` failures in the options snippet exit 0 | Already fixed; executed-writer test added with the pre-mounted seam (see below). |
| No VM scenario boots EFISTUB without UKI | Already covered by `efistub-no-uki`. |
| EFISTUB hook fires only for kernel packages | Fixed in `b82c2c6` (mkinitcpio post hooks); both EFISTUB scenarios reinstall mkinitcpio, and a pre-fix binary fails that assert. |
| A non-FAT partition at `/efi` is read as the ESP | Fixed in `1501ef5`; VM scenario `sdboot-data-at-efi-premounted`. |
| Rootflags tests check generator text; `\|\| exit 1` guards not pinned; no pre-mounted `findmnt` seam | Fixed in `5641e6e`: executed-writer sandbox for systemd-boot, Limine, EFISTUB NVRAM and GRUB LUKS, plus a `findmnt`/`swapon` seam for pre-mounted mode, which now also requires a FAT ESP. |
| chpasswd/cryptsetup stderr missing from the install log; LUKS stdin bytes not pinned | Fixed in `bef93d7`. |
| Network `printf` quoting, AUR sudoers cleanup on failure | Already fixed (F34, F37). |
| Runners skip `wait()` after a stdin write error | Already fixed (F38). |
| Yes option truncates device paths over ~50 characters | Not reachable: paths come from `lsblk` kernel names, and loading a config clears the device. |
| Size units are case-sensitive | Not reachable with the current inputs; no change. |
| `lsblk` runs every frame in the manual info panel | Fixed in `1e3a921`. |
| Popup titles hide under the search block | Fixed in `e2c2691`. |
| Pre-mounted Disks popup clips the last note line at 80 columns | Fixed in `1cbe633`. |
| `*_reopen_after_info` flags survive Esc | Fixed in `d4cb728`. |

Limine on BIOS now checks that `/boot` is FAT (`d6e1fce`). On `feat/auto-layout-filesystems`,
`bb5fff4` names the filesystem of a manual or pre-mounted `/boot` that is not FAT. The first VM run
then showed that `limine bios-install` also needs a BIOS boot partition on GPT; `cc7003d` requires
one, as GRUB already did. VM: `bios-limine-manual-fat-boot` boots, `bios-limine-manual-no-biosboot-refused`
passes (`a8dacc1`), and a `69597c5` binary asks to erase the disk in the refusal case.
