# Status and known issues

The installer is still under active development. Treat destructive operations (partitioning, encryption) with care and keep backups.

## What works today

- 64-bit x86_64 systems
- UEFI and BIOS
- Best-effort partitioning and simple manual partitioning
- Bootloaders: systemd-boot, GRUB, EFISTUB (UEFI), and Limine (UEFI/BIOS)
- Network: NetworkManager and “copy ISO network” (systemd-networkd / resolved on target)
- Experience mode: “Desktop environment” is the primary path (NetworkManager-related constraints)
- LUKS2 on automatic / best-effort btrfs layouts, on chosen manual partitions, and on pre-mounted volumes (still experimental)
- Kernels: `linux`, `linux-lts`, `linux-zen` and `linux-hardened`, one or several. Each selected kernel gets its own boot entry. Unit tests check the generated commands for several kernels; the VM scenarios boot only `linux`.
- Unified kernel images (UKI): on UEFI with systemd-boot, EFISTUB or Limine, the UKI flag gives each selected kernel its own mkinitcpio preset and UKI, plus `/etc/kernel/cmdline` and the matching boot entries. With GRUB or on BIOS the flag has no effect.
- Repositories: one pacman.conf, built from the live system's `/etc/pacman.conf` and your selection (multilib, testing, custom repositories), is used for the database refresh, pacstrap and package lookups, and becomes the installed system's `/etc/pacman.conf`. Unofficial sections of the live file are disabled, and the Mirrors screen names them. See [USAGE.md](USAGE.md).
- Secure Boot: nothing is signed, so Install refuses while Secure Boot is enforced. Setup Mode and an unknown state are allowed and shown in the install review.
- Not yet: Secure Boot signing; LVM and RAID (the storage model can describe them, but no screen or planner path creates them, and a pre-mounted root on LVM or RAID is refused); post-install scripts; loading a configuration from the command line and unattended installs (planned for v0.4.0, see [ROADMAP.md](ROADMAP.md)).

## Known issue: log view at end of install

Installation can finish successfully while the log view does not fully complete. If the TUI appears stuck after a successful install, press **Ctrl+C**; while the installer still counts the install as running it asks first, and after choosing Stop another **Ctrl+C** exits. Then reboot. The hang has not been reproduced: as of 2026-11-30 every VM install (`dev/vm/run-scenario`), including a desktop install that builds an AUR helper as its last step, reached the completion prompt. Please report it with `debug.log` if you see it.
