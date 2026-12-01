use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    Menu,
    Content,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Screen {
    Overview,
    Locales,
    MirrorsRepos,
    Disks,
    DiskEncryption,
    SwapPartition,
    Bootloader,
    UnifiedKernelImages,
    Hostname,
    RootPassword,
    UserAccount,
    ExperienceMode,
    Audio,
    Kernels,
    NetworkConfiguration,
    AdditionalPackages,
    Timezone,
    AutomaticTimeSync,
    SaveConfiguration,
    Install,
    Abort,
}

/// Firmware Secure Boot state as the installer sees it.
///
/// archinstall-rs signs nothing, so only `Enforced` stops an install; BIOS firmware has no
/// Secure Boot and is always `Disabled`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SecureBootState {
    /// Secure Boot is on and keys are enrolled: unsigned loaders and kernels are refused.
    Enforced,
    /// Secure Boot is off (or the firmware has none).
    Disabled,
    /// No keys are enrolled; the firmware boots unsigned images.
    SetupMode,
    /// No probe gave an answer.
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InstallClickTarget {
    Section(Screen),
    InstallButton,
}

/// The input popup an Info popup returns to when it is confirmed with Enter, after the
/// Info popup reported a problem with what was entered there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InfoReopen {
    ManualPartitionTable,
    /// The mountpoint step of the manual partition editor, with the rejected text.
    ManualPartitionMountpoint,
    AdditionalPackage,
    Hostname,
    Username,
    UserEditUsername,
    NetworkIp,
    NetworkGateway,
    NetworkDns,
    UserPassword,
    UserPasswordConfirm,
    RootPasswordConfirm,
    DiskEncryptionPassword,
    CustomRepoName,
    CustomRepoUrl,
    CustomRepoKey,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PopupKind {
    KeyboardLayout,
    LocaleLanguage,
    LocaleEncoding,
    MirrorsRegions,
    OptionalRepos,
    MirrorsCustomServerInput,
    MirrorsCustomRepoName,
    MirrorsCustomRepoUrl,
    MirrorsCustomRepoSig,
    MirrorsCustomRepoSignOpt,
    MirrorsCustomRepoKey,
    DisksDeviceList,
    DiskEncryptionType,
    DiskEncryptionPassword,
    DiskEncryptionPasswordConfirm,
    DiskEncryptionPartitionList,
    HostnameInput,
    RootPassword,
    RootPasswordConfirm,
    UserAddUsername,
    UserAddPassword,
    UserAddPasswordConfirm,
    UserAddSudo,
    UserSelectEdit,
    UserSelectDelete,
    UserEditUsername,
    DesktopEnvSelect,
    ServerTypeSelect,
    XorgTypeSelect,
    Info,
    AbortConfirm,
    MinimalClearConfirm,
    KernelSelect,
    TimezoneSelect,
    AdditionalPackageInput,
    NetworkInterfaces,
    NetworkMode,
    NetworkIP,
    NetworkGateway,
    NetworkDNS,
    WipeConfirm,
    /// Ctrl+C during an install: stop it or keep going.
    StopInstallConfirm,
    // Prompt: Desktop (KDE/GNOME) requires NetworkManager; allow switching or cancel.
    NetworkManagerSwitchConfirm,
    ManualPartitionTable,
    ManualPartitionCreate,
    ManualPartitionKindSelect,
    ManualPartitionFilesystem,
    /// "Encrypt with LUKS2?" for ROOT and OTHER partitions (No / Yes).
    ManualPartitionEncrypt,
    ManualPartitionMountpoint,
    ManualPartitionEdit,
    // Additional Packages: groups
    AdditionalPackageGroupSelect,
    AdditionalPackageGroupPackages,
    // New: AUR helper selection
    AurHelperSelect,
    BtrfsSubvolumePreset,
    AutoRootFilesystem,
    ConfigLoadSelect,
}

#[derive(Clone)]
pub struct MenuEntry {
    pub label: String,
    pub content: String,
    pub screen: Screen,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RepoSignature {
    Never,
    Optional,
    Required,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RepoSignOption {
    TrustedOnly,
    /// pacman's `TrustAll`. Configurations from earlier releases saved it as `TrustedAll`,
    /// which pacman rejects; loading still accepts that spelling.
    TrustAll,
}

#[derive(Clone)]
pub struct AdditionalPackage {
    pub name: String,
    pub repo: String,
    pub version: String,
    pub description: String,
}

#[derive(Clone)]
pub enum NetworkConfigMode {
    Dhcp,
    Static,
}

#[derive(Clone)]
pub struct NetworkInterfaceConfig {
    pub interface: String,
    pub mode: NetworkConfigMode,
    pub ip_cidr: Option<String>,
    pub gateway: Option<String>,
    pub dns: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CustomRepo {
    pub name: String,
    pub url: String,
    pub signature: RepoSignature,
    pub sign_option: Option<RepoSignOption>,
    /// Full fingerprint of the key that signs the repository, normalised by
    /// [`crate::core::repos::normalize_fingerprint`]. Needed unless `signature` is `Never`.
    pub key_fingerprint: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct UserAccount {
    pub username: String,
    pub password: String,
    pub password_hash: Option<String>,
    pub is_sudo: bool,
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct DiskPartitionSpec {
    pub name: Option<String>,
    pub role: Option<String>,
    pub fs: Option<String>,
    pub start: Option<String>,
    pub size: Option<String>,
    pub flags: Vec<String>,
    pub mountpoint: Option<String>,
    pub mount_options: Option<String>,
    pub encrypt: Option<bool>,
}

#[derive(Clone)]
pub struct ManualPartitionRowMeta {
    pub kind: String,              // "existing" | "created" | "free"
    pub spec_index: Option<usize>, // for created rows
    pub free_start: Option<u64>,   // for free rows
    pub free_end: Option<u64>,     // for free rows
}
