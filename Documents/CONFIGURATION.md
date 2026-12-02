# Configuration file (TOML)

The installer can save and load configuration as TOML for reproducible installs, sharing presets, and automation-oriented workflows.

- **In-app**: Save and load from the TUI works today.
- **CLI**: The `--config` flag is not implemented yet; loading from the command line and unattended installs are planned for v0.4.0 (see [ROADMAP.md](ROADMAP.md)).

Repository examples:

- [`configs/examples/`](../configs/examples/) — portable presets (no chosen disk). The Load Configuration table uses [`manifest.toml`](../configs/examples/manifest.toml) (`[[preset]]`: `file`, `country`, `language`, `desktop`, `additional`); files without an entry use `—` and a short fallback from the preset’s first comment line.
  - **Popular stacks** (roughly aligned with [Arch pkgstats](https://pkgstats.archlinux.de/) desktop rankings and recurring r/archlinux survey write-ups such as [Linuxiac’s summary](https://linuxiac.com/arch-linux-community-survey-results)): [KDE Plasma (US)](../configs/examples/popular-kde-plasma-us.toml), [GNOME (Germany)](../configs/examples/popular-gnome-de.toml), [Hyprland (US)](../configs/examples/popular-hyprland-us.toml), [Xfce4 (UK)](../configs/examples/popular-xfce4-gb.toml).
  - **Locale / region**: [Japan + KDE](../configs/examples/locale-jp-kde.toml), [Brazil + GNOME](../configs/examples/locale-br-gnome.toml), [France + GNOME](../configs/examples/locale-fr-gnome.toml), [Switzerland + KDE](../configs/examples/locale-ch-kde.toml) (longer package list than the minimal locale presets).

`[mirrors].regions` entries must match a line from `reflector --list-countries` exactly (including spacing); mirror counts change when the upstream list changes, so re-copy that line from the ISO if a preset no longer loads a region.

`[disks].wipe` is kept for compatibility only. Automatic and manual partitioning always replace the whole selected disk: the disk is wiped (`wipefs -a`), a new partition table is created and every existing partition and its data are deleted. Keeping or reusing existing partitions is not supported. A config with `wipe = false` still loads, but the value is ignored; in automatic and manual mode the load message warns that the selected disk will be fully erased. Saving always writes `wipe = true`. Pre-mounted mode does not partition anything, so the key has no effect there.

Minimal illustrative schema (may omit fields your build defaults). For a working desktop install, include `[experience.desktop_env_packages]` for each selected desktop (see the `configs/examples` files); otherwise the saved package list for that environment may be empty after load.

```toml
additional_packages = []

[locales]
keyboard_layout = "us"
locale_language = "en_US.UTF-8"
locale_encoding = "UTF-8"

[mirrors]
regions = ["United States          US   189"]
optional_repos = ["multilib"]
custom_servers = []
custom_repos = []
# optional_repos: any of "multilib", "testing", "AUR". An aur_helper ("yay" or "paru") also
# selects AUR.
# Custom repositories end up last in the installed /etc/pacman.conf:
# [[mirrors.custom_repos]]
# name = "vendor"                                   # not options, local or an official repo
# url = "https://vendor.example/$repo/os/$arch"     # http, https or ftp; not file://
# signature = "Required"                            # "Never" | "Optional" | "Required"
# sign_option = "TrustedOnly"                       # optional: "TrustedOnly" | "TrustAll"
# key_fingerprint = "0123456789ABCDEF0123456789ABCDEF01234567"
# signature is written as pacman's SigLevel keyword: "Optional" accepts unsigned packages and
# databases and checks signatures that are present. Releases up to 0.2.3 wrote "Optional" as
# "PackageRequired DatabaseOptional"; use "Required" if you relied on signed packages.
# key_fingerprint is required unless signature = "Never" (spaces are allowed). Files from
# earlier releases load: sign_option "TrustedAll" is read as pacman's "TrustAll" (an unknown
# sign_option loads as "TrustedOnly" with a warning), and a signed
# repository without key_fingerprint loads with a warning and blocks the install until you
# remove it and add it again with its fingerprint, or add key_fingerprint here.

[disks]
mode = "Best-effort partition layout"
# Optional: "btrfs" | "ext4" | "xfs" — root filesystem of the Best-effort layout (defaults to
# btrfs if omitted; manual mode sets it per partition). Releases before this key ignore it and
# create btrfs.
# root_filesystem = "btrfs"
# Optional: "flat" | "standard" | "extended" — btrfs subvolumes for automatic btrfs root (defaults to flat if omitted; ignored for ext4 and xfs)
# btrfs_subvolume_preset = "flat"
# wipe = true  # saved for older releases; always true (see the [disks].wipe note above)

[disk_encryption]
# "LUKS" encrypts the root of the Best-effort layout. Manual layouts mark partitions instead
# (`encrypt = true` on a ROOT or OTHER entry of the saved partition list); pre-mounted mode
# uses the LUKS volumes you opened. The passphrase is never saved.
encryption_type = "None"

[swap]
enabled = true

[bootloader]
kind = "systemd-boot"

[system]
hostname = "archlinux"
automatic_time_sync = true
timezone = "Europe/London"

[experience]
mode = "Desktop"
desktop_envs = ["KDE Plasma"]
# login_manager = "sddm"
# login_manager_user_set = false

[audio]
kind = "pipewire"

[kernels]
selected = ["linux", "linux-lts"]

[network]
mode = "NetworkManager"

[unified_kernel_images]
enabled = false

# Optional: define users (password_hash optional — see note below)
[[users]]
username = "myuser"
is_sudo = true

# Optional: additional packages
#[[additional_packages]]
#repo = "extra"
#name = "firefox"
#version = ""
#description = "Web browser"
```

Field names and sections follow the types in `src/app/config/types.rs` and I/O in `src/app/config/io.rs`.

**Passwords:** Install validation uses the **plaintext** root password and user passwords from the TUI, not hashes. Optional `system.root_password_hash` and `[[users]].password_hash` (SHA256 hex) are produced when you **Save** so the file avoids storing raw passwords; shared presets can omit them entirely.

## Loading example presets in the TUI

When you select **Load Configuration** in the TUI, a popup lists the current `archinstall-rs.config.toml` plus all bundled example presets. Select one and press Enter to apply it.

The installer discovers example `.toml` files using these directories (first match wins):

| Source | Path |
|--------|------|
| `ARCHINSTALL_RS_EXAMPLES` env var | directory of `.toml` files |
| `ARCHINSTALL_RS_REPO` env var | `{value}/configs/examples` |
| Next to binary | `{parent(current_exe)}/configs/examples` |
| Walk up from cwd | ancestor `configs/examples` directory |

When installed via `install.sh`, the script extracts the bundled `config-examples.tar.gz` next to the binary so presets are discovered automatically. When running from a cloned repository (`cargo run` or the binary anywhere inside the repo tree), the cwd ancestor walk finds `configs/examples` at the repo root.
