use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigLocales {
    pub keyboard_layout: String,
    pub locale_language: String,
    pub locale_encoding: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigMirrors {
    pub regions: Vec<String>,
    pub optional_repos: Vec<String>,
    pub aur_helper: Option<String>,
    pub custom_servers: Vec<String>,
    pub custom_repos: Vec<CustomRepoConfig>,
}

#[derive(Serialize, Deserialize)]
pub struct CustomRepoConfig {
    pub name: String,
    pub url: String,
    pub signature: String,
    /// "TrustedOnly" or "TrustAll"; files from earlier releases may say "TrustedAll".
    pub sign_option: Option<String>,
    /// Full fingerprint of the signing key; needed when `signature` is not "Never". Missing
    /// in files written before this key existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigDisks {
    pub mode: String,
    pub selected_device: Option<String>,
    pub selected_device_model: Option<String>,
    pub selected_device_devtype: Option<String>,
    pub selected_device_size: Option<String>,
    pub selected_device_freespace: Option<String>,
    pub selected_device_sector_size: Option<String>,
    pub selected_device_read_only: Option<bool>,
    // Extended disk configuration for explicit partitioning
    pub label: Option<String>, // "gpt" | "msdos"
    pub wipe: Option<bool>,    // compatibility only: ignored on load, always saved as true
    pub align: Option<String>, // e.g. "1MiB"
    pub partitions: Vec<ConfigPartition>,
    pub btrfs_subvolume_preset: Option<String>, // "flat", "standard", "extended"
    /// Best-effort layout only: "btrfs", "ext4" or "xfs". Missing in files written before this
    /// key existed, which load as btrfs, the layout those releases always created.
    pub root_filesystem: Option<String>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct ConfigPartition {
    pub name: Option<String>,
    pub role: Option<String>, // e.g. efi, bios_boot, root, swap, home, var, ...
    pub fs: Option<String>,   // fat32, ext4, btrfs, xfs, swap, ...
    pub start: Option<String>, // e.g. 1MiB, 513MiB
    pub size: Option<String>, // e.g. 512MiB, 8GiB, 100%
    pub flags: Vec<String>,   // esp, boot, legacy_boot, ...
    pub mountpoint: Option<String>,
    pub mount_options: Option<String>,
    pub encrypt: Option<bool>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigDiskEncryption {
    pub encryption_type: String,
    pub partition: Option<String>,
    pub password_hash: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigSwap {
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigBootloader {
    pub kind: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigSystem {
    pub hostname: String,
    pub root_password_hash: Option<String>,
    pub automatic_time_sync: bool,
    pub timezone: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigUnifiedKernelImages {
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigNetwork {
    pub mode: String, // "CopyISO" | "Manual" | "NetworkManager"
    /// The interfaces of Manual mode; other modes ignore them.
    pub interfaces: Vec<ConfigNetworkInterface>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigNetworkInterface {
    pub name: String,
    pub mode: String, // "DHCP" | "Static"
    /// Static only: IPv4 address with prefix length, such as `192.168.1.10/24`.
    pub address: Option<String>,
    pub gateway: Option<String>,
    pub dns: Vec<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigAudio {
    pub kind: String, // "None" | "pipewire" | "pulseaudio"
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigExperience {
    pub mode: String, // "Desktop" | "Minimal" | "Server" | "Xorg"
    pub desktop_envs: Vec<String>,
    pub server_types: Vec<String>,
    pub xorg_types: Vec<String>,
    pub desktop_env_packages: BTreeMap<String, Vec<String>>, // env -> packages
    pub server_packages: BTreeMap<String, Vec<String>>,      // type -> packages
    pub xorg_packages: BTreeMap<String, Vec<String>>,        // type -> packages
    pub login_manager: Option<String>,
    pub login_manager_user_set: bool,
    pub graphic_drivers: Vec<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub locales: ConfigLocales,
    pub mirrors: ConfigMirrors,
    pub disks: ConfigDisks,
    pub disk_encryption: ConfigDiskEncryption,
    pub swap: ConfigSwap,
    pub bootloader: ConfigBootloader,
    pub system: ConfigSystem,
    pub unified_kernel_images: ConfigUnifiedKernelImages,
    pub kernels: ConfigKernels,
    pub audio: ConfigAudio,
    pub experience: ConfigExperience,
    pub users: Vec<ConfigUser>,
    pub network: ConfigNetwork,
    pub additional_packages: Vec<ConfigAdditionalPackage>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigUser {
    pub username: String,
    pub password_hash: String,
    pub is_sudo: bool,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigKernels {
    pub selected: Vec<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConfigAdditionalPackage {
    pub repo: String,
    pub name: String,
    pub version: String,
    pub description: String,
}
