# Usage

## Screenshots

- Main TUI: `Images/example_v0.0.1.png`
- Install flow: `Images/install_v0.0.1.png`

See [STATUS.md](STATUS.md) for current limitations and known issues.

## Basic installation flow

1. Boot the Arch Linux live environment.
2. Ensure network connectivity.
3. Get the installer (release script, clone + `boot.sh`, or `cargo run` from a dev build).
4. From the ISO TTY, `./boot.sh` is recommended: it brings up a small graphical session, prints progress, and logs to the path shown at start. It exits with an error if no GUI can be prepared.
5. Navigate sections with the keyboard, configure options, review the summary, then run the install.

### Optional: minimal GUI on a bare TTY

```bash
./boot.sh
```

Logs go to the path printed at startup.

## Navigation

### Global

| Key | Action |
|-----|--------|
| `↑/↓` or `k/j` | Navigate items (menu or content, based on focus) |
| `←/→` or `h/l` | Change value/selection in the active control |
| `Enter` | Select / confirm / run |
| `Esc` or `q` | Close popup or return focus to menu (does not quit the app) |
| `Ctrl+C` | Quit. During an install it first asks whether to stop it; a stop ends the running step and leaves an incomplete target. Once a stop was requested, `Ctrl+C` quits. |
| `Tab` / `Shift+Tab` | Next / previous field (Locales screen) |
| `:` | Open command line (Locales screen) |

### Popups

| Key | Action |
|-----|--------|
| `↑/↓` or `k/j` | Move selection |
| `←/→` or `h/l` | Change option / side |
| `Enter` | Confirm / apply |
| `Esc` or `q` | Close popup |
| `Space` | Toggle checkbox/selection when supported |
| `/` | Start search filter; type to filter, `Backspace` to edit |

### Additional packages

| Key | Action |
|-----|--------|
| `↑/↓` | Move in package list |
| `j/k` | Switch between action buttons (Add / Continue) |
| `Space` | Toggle selection on the current package |
| `Backspace` / `Delete` | Remove current or all checked packages |

### Command-line mode (Locales)

| Key | Action |
|-----|--------|
| `:` | Open command line while editing locales |
| `Esc` | Exit command line |
| `Enter` | Execute the current command |

| Command | Effect |
|---------|--------|
| `w` | Apply changes |
| `wq` | Apply and return to menu |
| `q` | Discard and return to menu |
| any other text | Close without action |

### Reboot prompt (after successful install)

| Key | Action |
|-----|--------|
| `Y` / `y` / `J` / `j` / `Enter` | Reboot now |
| `N` / `n` / `Esc` | Cancel reboot |

## Configuration sections (overview)

1. **Locales** — Keyboard layout, language, encoding.
2. **Mirrors & repositories** — Regions, custom mirror servers, optional repositories (multilib, testing, AUR) and custom repositories. The installer builds one pacman.conf from the live system's `/etc/pacman.conf` and your selection: a section you did not select is commented out even if the live system has it, so is every unofficial section of the live file (an EndeavourOS, CachyOS or Chaotic-AUR repository, for example: the installed system would have neither its mirrorlist nor its keys; the screen names them, and you can add one back as a custom repository), testing enables `core-testing`, `extra-testing` (and `multilib-testing` with multilib) directly before their base sections, and custom repositories come last. The database refresh, pacstrap and the package lookups all use this file, and it becomes the installed system's `/etc/pacman.conf`. A custom repository needs a unique name (letters, digits, `_`, `.` and `-`; not `options`, `local` or an official repository name such as `core` or `testing`), an `http://`, `https://` or `ftp://` server URL (`$repo` and `$arch` are expanded; `file://` is refused because the path would not exist inside the installed system), and a signature level. `Optional` and `Required` also ask for the repository's 40-digit OpenPGP key fingerprint: the key is fetched into the live keyring before the refresh and copied into the installed system's keyring after pacstrap. A dry run on a machine without `/etc/pacman.conf` previews with a built-in stock configuration and says so; a real install needs the live system's file. Highlight a custom repository with ←/→ on **Add custom repository** and press Del or Backspace to remove it.
3. **Disks** — Automatic best-effort layout (ESP or BIOS boot partition, a FAT `/boot` for Limine on BIOS, optional swap, root on the rest of the disk, optional LUKS) with a btrfs (default), ext4 or xfs root, chosen on the "Root Filesystem" row; in every mode the installed system gets the check and repair tools of each filesystem it mounts (`btrfs-progs`, `e2fsprogs`, `xfsprogs`, `f2fs-tools`, `dosfstools`, `exfatprogs`); btrfs subvolume presets (flat / standard / extended) when btrfs is root (with a standard or extended preset, or a pre-mounted root on a subvolume, systemd-boot, Limine, EFISTUB and the UKI `/etc/kernel/cmdline` get `rootflags=subvol=<root subvolume>`; GRUB's `grub-mkconfig` adds it itself; the default subvolume is not changed; a pre-mounted root subvolume name may only use letters, digits and `@ . _ / -`, for every bootloader); pre-mounted mode if targets are already under `/mnt` (`findmnt`); manual selection and filesystem options. Automatic and manual modes both erase the **entire** selected disk: the manual editor lists existing partitions only as "will be deleted" rows, and free space covers the whole disk minus the partitions you create (the first and last MiB stay free for the partition tables, and partitions start on MiB boundaries). Partition types: BOOT (the EFI system partition, FAT), SWAP, ROOT (btrfs, ext2/3/4, f2fs or xfs), OTHER and BIOS_BOOT (1 MiB, no filesystem; GRUB and Limine on a BIOS machine with a GPT disk need one, and the installer refuses those combinations without it). A UEFI machine needs a BOOT partition. Limine on a BIOS machine reads its files and the kernels only from FAT, so the automatic layout adds a 1 GiB FAT32 `/boot` partition after the BIOS boot partition (which `limine bios-install` needs on GPT), and other layouts without a FAT `/boot` are refused. On an msdos label (`[disks] label = "msdos"` in a configuration) every partition is created as a primary partition, so a layout may have at most four, and there is no BIOS boot partition: GRUB and Limine use the gap after the MBR. Keeping or reusing partitions is not supported; mount existing filesystems under `/mnt` and use pre-mounted mode instead. Starting the install in automatic or manual mode asks for confirmation (preselected: No) before anything is written.
4. **Disk encryption** — LUKS2 with one passphrase, asked at boot. Best-effort layout: choose LUKS as the encryption type to encrypt the root. Manual layout: the partition editor asks "Encrypt with LUKS2?" for each ROOT and OTHER partition (never for BOOT, SWAP or BIOS_BOOT; an edit that moves an encrypted partition to `/boot`, `/efi`, `/usr` or `/etc`, or anywhere below them such as `/boot/grub` or `/usr/lib`, turns encryption off and says so; mountpoints may use only letters, digits, `._@+-` and `/`); the Disk Encryption screen then takes the passphrase and lists the marked partitions with their mapper names (`cryptroot` for `/`, `crypt-` plus the mountpoint otherwise, so `/home` is `crypt-home`; two mountpoints that give the same name are refused). Pre-mounted mode: open LUKS1 or LUKS2 volumes yourself (directly on a partition or disk, with the header on the device) before mounting them under `/mnt`; LVM, software RAID, multipath, loop devices (for example a `losetup -P` image with the root on `/dev/loop0p2`), nested encryption, detached headers, encrypted swap and an encrypted ESP are refused. In every mode an encrypted root gets the unlock hook and kernel options, other encrypted volumes get `/etc/crypttab` entries, and `/boot` inside the encrypted root needs GRUB, or a UKI on UEFI with the ESP at `/efi` (then systemd-boot, EFISTUB and Limine never read `/boot`). A separate encrypted `/boot` volume is refused. A volume whose on-disk LUKS UUID does not match its open mapping is refused. Install also refuses when a LUKS or other device-mapper volume that it would not close itself is still open on the target disk; close it with `cryptsetup close <name>` first. On BIOS the boot disk must be partitioned: a whole-disk LUKS volume cannot take the boot loader. Configurations never store the passphrase; enter it again after loading one.
5. **Swap** — Enable/disable, sizing, custom swap.
6. **Bootloader** — systemd-boot (UEFI only; on legacy BIOS Install switches to GRUB); GRUB (UEFI/BIOS); EFISTUB (UEFI only, switched to GRUB on BIOS — direct firmware boot of kernel or UKI); Limine (UEFI/BIOS, `limine.conf` + EFI or BIOS install; on BIOS `/boot` must be a FAT partition). See [Supported boot layouts](#supported-boot-layouts) for where the ESP may be mounted.
7. **Unified kernel images** — Shown only on UEFI firmware with a bootloader other than GRUB; with GRUB or on BIOS the flag has no effect (a configuration that sets it on a BIOS machine loads with a warning, and the install review shows "Set, not used"). When it applies, it adds `systemd-ukify`, adjusts `/etc/mkinitcpio.d/<kernel>.preset` for each selected kernel, writes `/etc/kernel/cmdline`, and switches bootloader entries to one UKI per selected kernel, `/EFI/Linux/arch-<kernel>.efi` (for example `arch-linux.efi`), each built from that kernel's own preset (see [STATUS.md](STATUS.md)).
8. **System** — Hostname, root password, users, sudo.
9. **Experience mode** — Desktop, Minimal, Server or Xorg. Only the active mode's selections are installed and enabled:
   - **Desktop**: desktop environments and their packages (an environment whose package list was never opened, or that a config names without `desktop_env_packages`, gets the list's defaults), the display (login) manager (installed and enabled), polkit for Hyprland/Sway, graphics drivers.
   - **Minimal**: no experience packages, no display manager, no graphics drivers.
   - **Server**: server types and their packages (for example `sshd` installs `openssh` and enables `sshd`), graphics drivers if selected.
   - **Xorg**: Xorg types and their packages, graphics drivers; no display manager.

   Selections made in another mode are kept, so switching back restores them, and they are still saved to the config file, but they have no effect on the install. Choosing Minimal clears the desktop, display-manager and graphics-driver selections after confirmation. Packages added under **Additional packages** are installed in every mode.
10. **Audio** — PipeWire, PulseAudio, or no audio server. With no audio server, programs use the kernel's ALSA drivers directly; no ALSA utilities are installed.
11. **Kernels** — `linux`, `linux-hardened`, `linux-lts` and `linux-zen`; select one or more. Each selected kernel gets its own boot entry (and its own preset and UKI when UKI applies). systemd-boot, EFISTUB and Limine put the first kernel in alphabetical order first, as the default; GRUB's menu comes from `grub-mkconfig`.
12. **Network** — NetworkManager; copy ISO network; manual options. KDE/GNOME paths may prompt for NetworkManager.
13. **Additional packages** — Extra packages or package groups from the repositories of the effective pacman.conf (official, selected optional and custom repositories), matched by exact name. A name that is not found is refused, except when a repository of the effective pacman.conf has no database on the live system yet (testing, multilib when the live system has not enabled it, or a custom repository before the refresh): then it is added with a note, and pacstrap reports it if it does not exist. Selecting AUR under Mirrors & Repositories installs only the helper (yay or paru); install AUR packages with it after the first boot.
14. **Timezone & time sync** — Timezone and NTP-style sync options.

## Supported boot layouts

Automatic mode and the manual editor always mount the ESP (the manual BOOT partition) at `/boot`. Only pre-mounted mode can have it at `/efi`. Kernels and initramfs images are installed to `/boot`: on the ESP when it is mounted there, on the root filesystem when the ESP is at `/efi`. For systemd-boot and Limine the installer sets up no XBOOTLDR partition and no hook that copies kernels to the ESP; EFISTUB without UKI copies them at installation and refreshes them through its own mkinitcpio post hook, but only to an ESP at `/boot`. The Disks screen notes when the layout conflicts with the current Bootloader/UKI selection (those screens come later, so it does not block there); Install refuses the combination before anything is written.

| Bootloader | Firmware | UKI | ESP at `/boot` | ESP at `/efi` |
| --- | --- | --- | --- | --- |
| systemd-boot | UEFI | off | supported | refused: entries would name kernels that are not on the ESP |
| systemd-boot | UEFI | on | supported | supported |
| GRUB | UEFI | (not used) | supported | supported: `grub-install --efi-directory=/efi --boot-directory=/boot`, config in `/boot/grub/grub.cfg` |
| GRUB | BIOS | (not used) | supported | supported: config in `/boot/grub/grub.cfg` |
| EFISTUB | UEFI | off | supported | refused: the firmware loads the kernel from the ESP |
| EFISTUB | UEFI | on | supported | supported |
| Limine | UEFI | off | supported | refused: `boot():` paths point at the ESP |
| Limine | UEFI | on | supported | supported |
| Limine | BIOS | (not used) | supported when `/boot` is a FAT partition (plus a BIOS_BOOT partition on GPT); refused otherwise (Limine's BIOS stage reads only FAT), which includes the best-effort layout, whose `/boot` is on the root | refused: `boot():` paths point at the `/efi` partition; mount it at `/boot` or choose GRUB |

On BIOS firmware, systemd-boot and EFISTUB are not available: Install switches them to GRUB. UKIs are EFI executables, so on BIOS the UKI flag has no effect and Limine gets plain `protocol: linux` entries.

archinstall-rs signs nothing (no bootloader, kernel or UKI), so Install refuses to start while Secure Boot is enforced, for every bootloader; disable Secure Boot in the firmware settings first. Secure Boot is detected again when Install is pressed. Setup Mode (no keys enrolled) and an undetectable state are allowed; the Bootloader info and the install review show the state, and an unknown state carries a warning that enforced Secure Boot would stop the installed system from booting.
