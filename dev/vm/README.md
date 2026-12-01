# VM install/reboot harness

Unattended, headless check that a real archinstall-rs install boots. One command installs
into a QEMU/KVM guest by driving the real TUI with keystrokes, boots the installed disk,
logs in on the serial console and runs assertions.

```bash
cargo build --release --locked
dev/vm/run-scenario baseline-ext4-sdboot --binary target/release/archinstall-rs
```

Exit status 0 means every requested phase passed. The last stdout line is
`VMH_RESULT {...}` (JSON with `ok`, `error`, `failed_phase`, `timings`, `run_dir`); the same
data, plus every assertion's output (also when one fails), is in `<run_dir>/result.json`.
Errors found before the VM starts (unknown scenario, missing `--binary`, ISO or host tool)
exit with status 2 and create no run directory.

## Prerequisites

- `qemu-system-x86_64` with KVM (`/dev/kvm` accessible), `qemu-img`, OVMF from `edk2-ovmf`
  (`/usr/share/edk2/x64/OVMF_CODE.4m.fd`, `OVMF_VARS.4m.fd`), `bsdtar`.
- Python 3.11+ with `pexpect` (host side). The guest side uses the ISO's own Python and tmux.
- An Arch ISO, default `/mnt/SSD_NVME_4TB/ISO/archlinux-x86_64.iso` (`--iso <path>` to
  override). Tested with the 2026.03 ISO (volume `ARCH_202603`).
- Network access for the guest (SLIRP user networking); packages are downloaded per run.

## How it works

1. **Install phase.** The kernel, initramfs and boot options are read from the ISO's
   `loader/entries/01-archiso-linux.conf` and cached under
   `/mnt/SSD_NVME_4TB/Development/Caches/archinstall-rs-vm/iso-<sha256>/`. QEMU boots them
   directly (`-kernel/-initrd`, `console=ttyS0,115200` appended), so there is no boot menu.
   The harness logs in as root on the serial console, mounts two 9p shares (read-only payload
   with the binary, `job.json` and `guest/drive.py`; writable results) and starts the guest
   driver.
2. **Guest driver** (`guest/drive.py`). Runs an optional pre-install hook, writes the
   scenario config to `/root/work/archinstall-rs.config.toml`, starts
   `archinstall-rs --debug` in a 160x48 tmux session and drives it with `tmux send-keys`.
   Every step waits on `tmux capture-pane` text (the `▶` highlight, popup titles), never on
   fixed sleeps alone. It loads the config through Configuration → Load Configuration (row 0
   is the file in the working directory), then sets what configs cannot carry: target disk
   (or manual partitions), disk-encryption passphrase, root password, user. It then presses
   `[ Install ]` (confirming a disk-wipe popup if one opens), requires
   `install_running changed false -> true` in `debug.log` within 60 s and fails at once with
   the installer's message if it refuses ("Please complete the following before
   installing"). It then waits for the installer's own completion marker
   (`state: install_completed=true`), declines the reboot prompt, unmounts the target and
   copies `run.log`, `debug.log` and screen captures to the results share. The host then syncs
   and powers the ISO guest off.
3. **Boot phase.** QEMU boots the qcow2 alone with the same OVMF VARS copy. The harness waits
   for `login:` on serial, logs in as the scenario user, then `su -` with the root password
   (both credentials are checked), runs each assertion between printed markers and powers off.

**The only change the harness makes to the installed system** is
`systemctl --root=/mnt enable serial-getty@ttyS0.service` after a successful install, so the
boot phase can log in over serial. Everything else is the installer's work.

### Timeouts and failure handling

- Every wait has a timeout: ISO shell 240 s, each TUI step 30 s, install start 60 s, install
  `scenario.install_timeout` (default 3600 s), boot to login `scenario.boot_timeout`
  (default 300 s), power-off 120 s (both phases; a missing power-off fails the run).
  `run-scenario` waits at most `VMH_LOCK_WAIT` (default 3600 s) for the lock and then runs
  Python under `timeout` (`VMH_OUTER_TIMEOUT`, default 5400 s; SIGTERM, SIGKILL 60 s later).
- Unexpected harness exceptions are recorded in `result.json` (`error`, `failed_phase`)
  with the traceback in `harness-traceback.txt`.
- Boot-phase failures that can never reach a login prompt (firmware could not start the
  entry, missing initrd, kernel panic, emergency mode, `grub rescue>`) fail immediately
  instead of waiting out the timeout.
- On any failure or signal (SIGTERM from `timeout`, Ctrl-C) QEMU is stopped via the monitor
  `quit`, then killed; the VGA screen is saved as `screen-<phase>-failure.ppm`.
- The guest driver stops when the installer ends without its completion marker and reports
  the last screen; `run.log` in the results shows the failing command.

## Artifacts

`/mnt/SSD_NVME_4TB/Development/Scratch/archinstall-rs-vm/runs/<UTC>-<scenario>/`:

| Path | Content |
| --- | --- |
| `result.json` | phases, failed phase, timings, assertions, error |
| `serial-install.log`, `serial-boot.log` | full serial console of each phase |
| `guest-driver.log` | guest driver output |
| `results/run.log`, `results/debug.log` | installer logs from the guest |
| `results/screens/NNN-<step>.txt` | TUI screen after each driver step |
| `results/target-findmnt.txt` | target mounts at the end of the install |
| `disk.qcow2`, `OVMF_VARS.4m.fd` | installed disk (20 GiB sparse) and its firmware vars |
| `qemu-<phase>.cmd` | exact QEMU command lines |

Only the newest run per scenario is kept. An install run removes the older runs of its
scenario only after its own install phase passed, so a failed attempt never destroys the last
good disk; a `--boot-only` run always removes older boot-only overlays of its scenario, but
never an install. Never
removed: the run that just finished, a run directory containing a `KEEP` file, and any run
whose `disk.qcow2` backs (directly or through a chain, read with `qemu-img info
--backing-chain`) an overlay in a run that stays. If a chain cannot be read, nothing is
pruned and the log says why. Names match exactly (`<UTC stamp>-<scenario>`).
`--keep-old-runs` disables pruning; `python3 dev/vm/test_retention.py` tests these rules
against real qcow2 overlays (no VM). Clean up everything with:

```bash
rm -rf /mnt/SSD_NVME_4TB/Development/Scratch/archinstall-rs-vm/runs
rm -rf /mnt/SSD_NVME_4TB/Development/Caches/archinstall-rs-vm   # ISO boot-file cache
```

The harness writes nothing else, except a short-lived QEMU monitor socket in `/tmp/vmh-*`
(unix socket paths are limited to 108 bytes). It only ever writes qcow2 images; no host block
device is touched.

## Lock

`run-scenario` holds `/mnt/SSD_NVME_4TB/Development/Build/tmp/archinstall-rs-vm.lock` for the
whole run, so only one VM runs at a time on the host. Calling `run_scenario.py` directly
skips the lock; do that only for development.

## Options

```text
dev/vm/run-scenario <scenario> --binary <path>   full run
  --boot-only <run_dir>     skip install; boot a copy-on-write overlay of that run's disk
  --wrong-password          harness self-test: log in with a wrong user password
  --install-only            stop after the install phase
  --iso <path>              other ISO
  --keep-old-runs           do not prune older runs of the scenario
```

`--boot-only` makes assertion work cheap: install once, then iterate on assertions against
the same disk in about a minute per run.

## Scenarios

One TOML file per scenario in `scenarios/`. The comment header says what it covers, which
task owns it and whether it has been validated.

| Scenario | Covers | Owner | Status |
| --- | --- | --- | --- |
| `baseline-ext4-sdboot` | manual ESP at /boot + ext4, systemd-boot, Minimal | F00 | validated |
| `ext4-grub-uefi` | same layout with GRUB | F00 | validated |
| `auto-btrfs-flat-sdboot` | Best-effort layout, btrfs flat, systemd-boot | F00 | validated |
| `auto-ext4-luks-swap-sdboot` | Best-effort layout with `root_filesystem = "ext4"`: ESP, swap, ext4 inside LUKS, systemd-boot; the btrfs "standard" preset in the same config adds no subvolumes and no `rootflags`; e2fsprogs installed, no failed units | feat/auto-layout-filesystems | validated; pre-feature binaries install btrfs |
| `auto-xfs-grub-bios` | Best-effort layout on BIOS with `root_filesystem = "xfs"`: BIOS boot partition + xfs root, GRUB loads the kernel from `/boot` on xfs; xfsprogs installed, no failed units | feat/auto-layout-filesystems | validated; pre-feature binaries install btrfs |
| `harness-selftest-wrong-fstype` | negative test: an assertion that must fail (`--boot-only`) | F00 | validated (fails as expected) |
| `btrfs-std-sdboot` | F03 plain: `rootflags=subvol=@` | F03 | validated (sweep of `fix/misc` at `e581d9c`) |
| `btrfs-std-luks-uki` | F03/F02: LUKS + subvolumes + UKI | F03 | validated, install and boot (sweep of `fix/misc` at `e581d9c`) |
| `grub-efi-at-efi-premounted` | F04: pre-mounted, ESP at /efi, GRUB | F04 | validated (F04); pre-F04 binaries fail at `grub-mkconfig -o /efi/grub/grub.cfg` |
| `sdboot-uki-at-efi-premounted` | F04: pre-mounted, ESP at /efi, systemd-boot + UKI (stays supported) | F04 | validated (F04) |
| `desktop-copyiso-aur` | Xfce4 without a package map, Copy ISO network, lightdm, yay as the last install step | fix/misc | validated; pre-fix binaries fail at the resolv.conf link, then at `enable lightdm-gtk-greeter` |
| `target-in-use-refused` | F08: partition mounted at /media/data and a LUKS volume at /srv/secret on the target; Install must refuse (`expect_refusal`, no boot phase) | fix/misc | validated; pre-fix binaries ask to erase the disk |
| `target-leftover-mnt-allowed` | F08 counterpart: a partition at /mnt and active swap on the target are cleaned up and the install boots; a zram swap outside the target stays on (`post_install_check`) | fix/misc | validated; pre-fix binaries turn the zram swap off |
| `mnt-foreign-mount-refused` | F08: a tmpfs (not on the target) mounted at /mnt; Install must refuse instead of unmounting it | fix/misc | validated |
| `manual-xfs-root-fat-data` | F11: manual ESP + xfs root + FAT32 data partition; each is created as chosen (no ext4 substitution) and boots without failed units | fix/misc | validated |
| `manual-btrfs-xfs-f2fs-tools` | manual ESP + btrfs root + xfs and f2fs data partitions, systemd-boot; dosfstools, btrfs-progs, xfsprogs and f2fs-tools are installed and their check tools are on PATH | feat/auto-layout-filesystems | validated; pre-fix binaries install none of them |
| `bios-grub-manual-gpt` | F12: BIOS firmware, manual GPT with BIOS_BOOT + ext4 root at the default "rest of disk" size, GRUB | fix/misc | validated |
| `bios-grub-manual-no-biosboot-refused` | F12: the same with an ESP instead of BIOS_BOOT is refused before erasing | fix/misc | validated; pre-fix binaries ask to erase the disk |
| `bios-grub-luks-encrypted-boot` | Follow-up: BIOS, Best-effort layout with LUKS2, so `/boot` lies inside the encrypted btrfs root; GRUB unlocks the default Argon2id keyslot (passphrase typed twice: GRUB, then initramfs) and boots | fix/misc | validated; pre-fix binaries erase the disk and stop at `grub-install` (cryptodisk not enabled) |
| `bios-limine-luks-auto` | Follow-up: BIOS, Best-effort layout with LUKS2 and Limine; the layout has a FAT32 `/boot` after the BIOS boot partition, and Limine (not GRUB) loads the kernel, which unlocks the root in the initramfs | fix/misc | validated; pre-fix binaries report a successful install and the disk stops at "Stage 3 file not found" |
| `bios-grub-auto-msdos` | Follow-up: BIOS, Best-effort layout on an msdos label: primary swap and btrfs root, no BIOS boot partition; GRUB sits in the MBR gap and boots | fix/misc | validated; pre-fix binaries erase the disk and stop at `parted mkpart biosboot` ("Expecting a partition type") |
| `bios-limine-auto-msdos` | Follow-up: the same with Limine: FAT32 `/boot`, swap and root as primary partitions; Limine loads the kernel | fix/misc | validated; pre-fix binaries stop at the same `parted` step |
| `bios-limine-manual-fat-boot` | BIOS, manual GPT: BIOS_BOOT + FAT32 BOOT at /boot + ext4 root, Limine; `limine.conf` and `limine-bios.sys` on the FAT /boot, limine and dosfstools installed, boots without failed units | feat/auto-layout-filesystems | validated; without BIOS_BOOT, `bb5fff4` accepts the layout and fails at `limine bios-install` |
| `bios-limine-manual-no-biosboot-refused` | the same without BIOS_BOOT is refused before erasing (`limine bios-install` needs one on GPT) | feat/auto-layout-filesystems | validated; pre-fix binaries ask to erase the disk |
| `premounted-retry-fstab` | F13: pre-mounted root with a stale `/etc/fstab` and a pre-mounted swap partition; fstab is rewritten (one root entry), swap is active, no failed units | fix/misc | validated |
| `premounted-xfs-f2fs-tools` | pre-mounted xfs root + f2fs data + ESP at /boot, systemd-boot; dosfstools, xfsprogs and f2fs-tools are installed, btrfs-progs is not | feat/auto-layout-filesystems | validated |
| `efistub-uki-kernel-hook` | F17: EFISTUB + UKI boots through systemd-stub; after deleting `EFI/BOOT/BOOTX64.EFI`, reinstalling `linux` and then `mkinitcpio` each restore it from the UKI (mkinitcpio post hook, keeps its `$f`) | fix/misc | validated; pre-fix binaries miss the mkinitcpio reinstall |
| `efistub-no-uki` | F20: EFISTUB without UKI; the firmware entry starts the kernel directly (no stub, no loader) with a non-empty root UUID; a `mkinitcpio` reinstall refreshes the ESP copy of the initramfs | fix/misc | validated; pre-fix binaries miss the mkinitcpio reinstall |
| `user-loaded-edit-password` | F23: the config lists the user without a password; Edit user keeps the name, sets the password and turns sudo on; login works, the account is in wheel and exists once | fix/misc | validated; pre-fix binaries close Edit user after the rename |
| `hostname-shell-syntax-refused` | F26: a loaded hostname `vmh;reboot` is refused before the disk is touched | fix/misc | validated; pre-fix binaries ask to erase the disk |
| `locale-de-utf8` | F27: de_DE.UTF-8 reaches /etc/locale.conf and `locale -a` on the installed system (its login prompt is German) | fix/misc | validated |
| `locale-encoding-mismatch-refused` | F27: de_DE.UTF-8 with ISO-8859-1 is refused before the disk is touched | fix/misc | validated; pre-fix binaries ask to erase the disk |
| `mirrors-regions-by-name` | F25: regions saved as a country name or as an old row with a stale count both reach reflector; an unknown audio kind uses the session default (pipewire) | fix/misc | validated; pre-fix binaries ignore both regions |
| `mirrors-custom-server-only` | F33: a custom server without a region installs, and the target's mirrorlist is that server | fix/misc | validated; pre-fix binaries refuse without a region |
| `custom-repo-unsigned` | F32: an unsigned custom repository built and served on 127.0.0.1 in `pre_install`, with one of its packages in `additional_packages`; the package is installed, the target's pacman.conf lists core, extra and the custom repository (SigLevel Never) and no `.pacnew` is left | fix/p1-repos | validated (`30a5158`); `6f9d5dd` leaves `mirrorlist.pacnew` |
| `custom-repo-signed` | F32: a custom repository signed with a test-only key (fetched from a local HKP stub), SigLevel Required/TrustedOnly; the package is installed, the key is locally signed in the target keyring, archlinux-keyring is populated there, no gpg daemon of the target keyring survives and no `.pacnew` is left | fix/p1-repos-r1 | validated (`e9b30f6` and `4a10156`); the older binary imports the key with `arch-chroot … pacman-key` and also passes, so no agent collision was reproduced |
| `network-manual-static` | F34, F36: a saved Manual interface (10.0.2.15/24 via 10.0.2.2, DNS 10.0.2.3 and 1.0.0.1) is loaded and the installed system comes up with exactly that address, route and DNS | fix/misc | validated; pre-fix binaries install no network configuration |
| `network-copyiso-dhcp` | F35: Copy ISO network on the DHCP link; the target gets the ISO's `20-ethernet.network`, no address file and no iwd, and comes up with its own lease | fix/misc | validated; pre-fix binaries write the lease as a static address |
| `aur-build-failure-cleanup` | F37: the AUR host is blocked so the yay build fails (`expect_install_failure`); the build user, its home and its sudo rule are gone afterwards (`failure_check`) | fix/misc | validated; pre-fix binaries leave the user and the sudo rule |
| `install-stop-during-pacstrap` | F38: Ctrl+C while pacstrap installs, then Stop (`stop_on`); the run reports `Installation cancelled` and no pacman, pacstrap, pacman lock or `/mnt/proc` mount remains | fix/misc | validated; pre-fix binaries quit the TUI on Ctrl+C, and binaries before `62c4a15` sometimes leave `/mnt/proc` mounted (SIGHUP cut pacstrap's EXIT trap short) |
| `sdboot-data-at-efi-premounted` | Follow-up: pre-mounted, FAT ESP at /boot and an ext4 data partition at /efi, systemd-boot without UKI; installs and boots with systemd-boot on /boot | fix/misc | validated; pre-fix binaries took /efi as the ESP and refused the layout |
| `manual-luks-home-sdboot` | F09: manual ESP + plain ext4 root + LUKS2 `/home` marked in the editor; `/home` is `/dev/mapper/crypt-home`, `/etc/crypttab` has exactly that line (mode 600, the LUKS UUID of partition 3), the kernel options carry no unlock, no failed units | fix/p1-storage | validated; pre-fix binaries have no per-partition encryption in the editor |
| `manual-luks-root-data-sdboot` | F09: manual ESP + LUKS2 root + LUKS2 `/srv/data`, one passphrase; the root is `cryptroot` (rd.luks.name), `/srv/data` is `crypt-srv-data` from `/etc/crypttab` | fix/p1-storage | validated; pre-fix binaries have no per-partition encryption in the editor |
| `premounted-btrfs-luks-sdboot` | F10: pre-mounted btrfs `@` on a LUKS2 root opened in `pre_install`, ESP at /boot, systemd-boot; sd-encrypt, `rd.luks.name=…=cryptroot` and `rootflags=subvol=@`, no crypttab line, the volume stays open after the install | fix/p1-storage | validated; pre-fix binaries treat the root as plain and add no unlock |
| `premounted-btrfs-luks-grub-bios` | F10/E10: BIOS, pre-mounted btrfs `@` on LUKS2 holding `/boot`; GRUB gets cryptodisk and loads `/@/boot/vmlinuz-linux` from the container | fix/p1-storage | validated; pre-fix binaries refuse at Install (no whole disk found behind dm-crypt) |
| `premounted-lvm-root-refused` | F10: a pre-mounted root on LVM is refused in the pre-mounted probe (`expect_refusal`, nothing installed) | fix/p1-storage | validated; pre-fix binaries install onto LVM as if it were plain |
| `premounted-luks-root-sdboot-uki-at-efi` | S round 1, fix 1: pre-mounted ext4 root on LUKS2 with `/boot` inside it, ESP at /efi, systemd-boot + UKI; boots through systemd-stub with `rd.luks.name=…=cryptroot` | fix/p1-storage | validated (`3f688bd`); `e7284ff` refuses at Install ("only GRUB can unlock it") |
| `credentials-special-chars` | F05, F22: `$(…)`, `` ` ``, `\`, `"`, `'`, `:`, `q`, `/` and spaces in passwords, execution canary | F05, F22 | validated |

### Writing a scenario

```toml
# What it covers, owner, status.

config = '''
# An archinstall-rs config, as written by Configuration -> Save. Mirror regions use the
# placeholder @REGION:<Country>@, resolved in the guest from `reflector --list-countries`
# (installers before F25 matched the whole row, including the changing mirror count).
'''

[scenario]
base = "other-scenario"   # optional: inherit everything, override tables shallowly
description = "..."
owner = "F0x"
status = "unvalidated"    # "validated", "unvalidated" or "blocked" (informational)
negative_login = false    # true: a wrong user password is tried first and must be rejected
firmware = "uefi"         # or "bios" (SeaBIOS; no OVMF)
disk_size = "20G"
install_timeout = 2400
boot_timeout = 240

[credentials]             # test-only literals, never real secrets
root_password = "rootpw123"
user = "tester"
user_password = "testpw123"
user_sudo = true
luks_passphrase = "lukspass42"   # optional; [a-z0-9] only (typed via QEMU sendkey)

[install]
disk_mode = "auto"        # "auto" (Best-effort), "manual" or "premounted"
target_disk = "/dev/vda"
# manual only: partitions created in the free space, in order
partitions = [
  { kind = "BOOT", fs = "fat32", mountpoint = "/boot", size_gib = 1 },
  { kind = "ROOT", fs = "ext4", mountpoint = "/", size_gib = 18 },
  # ROOT and OTHER take encrypt = true|false (default false): the editor's "Encrypt with
  # LUKS2?" answer; credentials.luks_passphrase is then the one passphrase
]
# optional: fail the install if a file named <canary>* exists on the ISO or the target
# (pair with $(touch${IFS}<canary>-x) inside passwords to detect shell execution)
canary = "vmh-pwned"
# optional: the install must be refused with a message containing this text (whitespace
# collapsed); the run fails if the installer asks to erase the disk or starts, and no boot
# phase runs; in pre-mounted mode the text may also appear in the pre-mounted probe result
expect_refusal = "is in use"
# optional: the install must start and then fail with this text in run.log; no boot phase
# runs. failure_check then runs on the ISO with the failed target still mounted at /mnt
# (a non-zero exit fails the run)
expect_install_failure = "aur.archlinux.org/yay.git"
failure_check = "test ! -e /mnt/etc/sudoers.d/aurbuild"
# optional: once run.log contains this text, press Ctrl+C and confirm the stop; combine with
# expect_install_failure = "Installation cancelled"
stop_on = "installing glibc"
# optional shell run as root in the ISO before the TUI starts (bash -euo pipefail)
pre_install = '''
parted -s /dev/vda mklabel gpt mkpart ESP fat32 1MiB 1025MiB set 1 esp on mkpart root ext4 1025MiB 100%
udevadm settle; mkfs.fat -F 32 /dev/vda1; mkfs.ext4 -F -q /dev/vda2
mount /dev/vda2 /mnt; mount --mkdir /dev/vda1 /mnt/efi
'''
# optional shell run as root in the ISO after the installer finished, before the boot phase;
# a non-zero exit fails the install phase
post_install_check = '''
swapon --show=NAME --noheadings | grep -qx /dev/zram0
'''

[[assert]]                # run as root after login; all given checks must hold
name = "root filesystem is ext4"
cmd = "findmnt -no FSTYPE /"
equals = "ext4"           # or contains = "...", expect_rc = 0 (default when nothing else)
```

- **Pre-mounted layouts** (for example the ESP at `/efi`): partition, format and mount under
  `/mnt` in `pre_install`, and set `disk_mode = "premounted"`.
- **LUKS**: set `encryption_type = "LUKS"` in the config (Best-effort), `encrypt = true` on
  manual partitions, or open the volumes in `pre_install` (pre-mounted), and set
  `credentials.luks_passphrase`. In Best-effort and manual mode the driver enters and confirms
  it in the Disk Encryption screen (validated by `btrfs-std-luks-uki --install-only`; manual
  mode has no type row); in pre-mounted mode it is only typed at boot. At boot the passphrase prompt is only on the VGA
  console, so the harness types it through the QEMU monitor (`sendkey`) every 20 s until a
  serial login prompt appears. `bios-grub-luks-encrypted-boot` validates this path through
  two prompts (GRUB's, then the initramfs').
- **Credentials**: text popups take every printable key, including `q`, `/` and Space (fixed
  F22), so passwords may contain them; `credentials-special-chars` does.
- **Manual mountpoints**: OTHER partitions can use any mountpoint (the driver clears the
  prefilled value and types it). BOOT and ROOT are always mounted at `/boot` and `/`, whatever is typed
  (product finding 5), so the driver rejects other values for them; use a pre-mounted layout
  for an ESP at `/efi`.
- **Manual sizes**: give the last partition an explicit `size_gib` (product finding 4).
- The config loader reports every empty field as "missing". The driver fails when one of
  locales, mirror regions, disk mode, bootloader, hostname, timezone or kernels is empty;
  extend with `install.required_loaded_sections` and waive one with
  `install.optional_loaded_sections` (a custom-server-only scenario has no regions). Since
  F25 the loader also reports unknown values (a typo in a bootloader or experience name) as
  load warnings, and the driver fails on any warning that `install.expected_load_warnings`
  (substrings) does not list, and on a listed one that was not reported.
- Tables override the base scenario per key, but `[[assert]]` replaces the base list as a
  whole.

## Timings

Measured on the development host (KVM, 4 vCPU / 4 GiB guest, warm ISO cache), passing
`baseline-ext4-sdboot` run `20261130T011707Z` (keys of `result.json` `timings`):

| Phase | Key | Time |
| --- | --- | --- |
| ISO boot to root shell | `iso_boot_s` | 13.2 s |
| Guest preparation (9p, reflector country list) | `guest.prepare_s` | 1.1 s |
| TUI configuration by keystrokes | `guest.configure_s` | 5.1 s |
| Installer (Minimal, one kernel, downloads included) | `guest.installer_s` | 34.1 s |
| Sync, unmount and guest power-off | `poweroff_s` | 1.4 s |
| Installed system boot to serial login | `boot_to_login_s` | 10.0 s |
| Whole boot phase (login, su, assertions, power-off) | `boot_phase_s` | 13.4 s |
| Full run | `total_s` | 70.3 s |

A `--boot-only` run takes about 15 s. The first run also hashes the ISO and extracts the
kernel (a few seconds). Package downloads dominate the installer time and depend on the
mirror; nothing is cached between runs. ISO power-off once took 92.8 s because `poweroff`
waited on stop timeouts for processes the installer left behind; the harness now lists them in
`results/leftover-ps.txt`, syncs and uses `systemctl poweroff --force`.

## Known product findings from the harness

Found while bringing the harness up on `fix/misc` (F00 changes no product code):

1. **Fixed in `1b122bb`.** systemd-boot entries were unbootable on Intel/AMD CPUs without
   UKI: the microcode line was built as `format!("initrd  /{u}\\n")`, so `arch.conf`
   contained a literal `\n` and systemd-boot failed with `Error preparing initrd: Not
   found`. `baseline-ext4-sdboot` and `auto-btrfs-flat-sdboot` pass since that commit.
2. **Network mode `CopyISO` aborts the install.** The step
   `arch-chroot /mnt bash -lc '... rm -f /etc/resolv.conf && ln -s ...'` fails with
   `rm: cannot remove '/etc/resolv.conf': Device or resource busy`, because `arch-chroot`
   bind-mounts the host's resolv.conf over it. Scenarios use `NetworkManager` instead.
3. **(Fixed on feat/auto-layout-filesystems.) Best-effort layout was btrfs-only.** An ext4
   root needed manual partitioning, which is why the baseline uses it. The layout now takes a
   btrfs, ext4 or xfs root (`[disks] root_filesystem`); `auto-ext4-luks-swap-sdboot` and
   `auto-xfs-grub-bios` cover the new choices.
4. **(Fixed on fix/misc, F12.) Manual partitioning's default "rest of disk" size ended outside the device.** On a 20 GiB
   disk, ROOT after a 1 GiB ESP runs `parted -s /dev/vda mkpart root ext4 1024MiB 20480MiB`,
   which fails with `The location 20480MiB is outside of the device /dev/vda`. Scenarios set
   an explicit ROOT `size_gib`.
5. **Manual partitioning ignores the typed mountpoint for BOOT and ROOT.**
   `finalize_manual_partition` (`src/input/popup/enter.rs`) hard-codes `/boot` and `/` for
   these kinds; the Mountpoint popup still accepts other input. A manual ESP typed as `/efi`
   was mounted at `/mnt/boot` in an ad-hoc install during F00 review round 1.

Evidence logs are kept in `/mnt/SSD_NVME_4TB/Development/Scratch/archinstall-rs-vm/evidence-*`.
