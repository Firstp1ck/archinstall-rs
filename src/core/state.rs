use ratatui::layout::Rect;
use ratatui::widgets::ListState;
use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, TryRecvError};

use crate::common::{InstallLogMsg, InstallOutcome};
use crate::core::types::{
    AdditionalPackage, CustomRepo, DiskPartitionSpec, Focus, InfoReopen, InstallClickTarget,
    MenuEntry, NetworkInterfaceConfig, PopupKind, Screen, SecureBootState, UserAccount,
};

pub struct AppState {
    /// True if a real install completed (not dry-run)
    pub install_completed: bool,
    // Reboot prompt state
    pub reboot_prompt_open: bool,
    pub reboot_confirmed: Option<bool>,
    /// For visual indicator: last seen install_log length
    pub last_install_log_len: Option<usize>,
    pub dry_run: bool,
    /// Enable extra debug logging to debug.log
    pub debug_enabled: bool,
    pub menu_entries: Vec<MenuEntry>,
    pub selected_index: usize,
    pub info_message: String,
    pub focus: Focus,
    pub last_menu_rect: Rect,
    pub last_infobox_rect: Rect,
    pub last_content_rect: Rect,
    pub list_state: ListState,

    // Locales screen state
    pub locales_focus_index: usize, // 0: keyboard, 1: language, 2: encoding
    pub keyboard_layout_options: Vec<String>,
    pub keyboard_layout_index: usize,
    pub locale_language_options: Vec<String>,
    pub locale_language_index: usize,
    pub locale_encoding_options: Vec<String>,
    pub locale_encoding_index: usize,
    pub locale_language_to_encoding: std::collections::BTreeMap<String, String>,
    pub locales_loaded: bool,

    // Popup state
    pub popup_open: bool,
    pub popup_kind: Option<PopupKind>,
    pub popup_items: Vec<String>,
    pub popup_visible_indices: Vec<usize>,
    pub popup_selected_visible: usize,
    pub popup_in_search: bool,
    pub popup_search_query: String,

    // Edit session (Locales)
    pub editing_locales: bool,
    pub draft_keyboard_layout_index: usize,
    pub draft_locale_language_index: usize,
    pub draft_locale_encoding_index: usize,

    // Command line (vim-like) in decision menu
    pub cmdline_open: bool,
    pub cmdline_buffer: String,

    // Disk Partitioning screen state
    pub disks_focus_index: usize, // see `crate::app::disks::DISKS_ROW_*`
    pub disks_mode_index: usize,  // selected mode index 0..=2
    pub disks_devices: Vec<crate::app::disks::DiskDevice>,
    pub disks_selected_device: Option<String>,
    // Cached details of the selected device (for partitioning/mounting)
    pub disks_selected_device_model: Option<String>,
    pub disks_selected_device_devtype: Option<String>,
    pub disks_selected_device_size: Option<String>,
    pub disks_selected_device_freespace: Option<String>,
    pub disks_selected_device_sector_size: Option<String>,
    pub disks_selected_device_read_only: Option<bool>,
    // Extended disk configuration
    pub disks_label: Option<String>,
    /// Only read by the legacy partitioning service; the storage planner always wipes.
    pub disks_wipe: bool,
    pub disks_align: Option<String>,
    pub disks_partitions: Vec<DiskPartitionSpec>,
    pub btrfs_subvolume_preset: usize, // 0=Flat, 1=Standard, 2=Extended
    /// Root filesystem of the Best-effort layout; manual mode sets it per partition.
    pub auto_root_filesystem: crate::core::storage::AutoRootFilesystem,
    /// Cached output of findmnt/swapon for pre-mounted mode (avoid subprocesses every render).
    pub pre_mounted_cache_mount_lines: Vec<String>,
    pub pre_mounted_cache_findmnt_failed: bool,
    pub pre_mounted_cache_swap_devices: Vec<String>,
    pub pre_mounted_cache_instant: Option<std::time::Instant>,
    /// Existing partitions of the selected disk for the Manual mode info panel, refreshed by
    /// `maybe_refresh_manual_existing_cache` so rendering does not run lsblk every frame.
    pub manual_existing_cache_lines: Vec<String>,
    /// Device and time of the last refresh of `manual_existing_cache_lines`.
    pub manual_existing_cache_key: Option<(String, std::time::Instant)>,

    // Manual Partitioning: create partition popup state
    pub manual_create_units_index: usize, // 0: B, 1: KiB/KB, 2: MiB/MB, 3: GiB/GB
    pub manual_create_free_start_bytes: u64,
    pub manual_create_free_end_bytes: u64,
    pub manual_create_selected_size_bytes: u64,
    pub manual_create_focus_units: bool,
    pub manual_create_kind_index: usize, // 0: BOOT, 1: SWAP, 2: ROOT, 3: OTHER, 4: BIOS_BOOT
    pub manual_create_fs_options: Vec<String>,
    pub manual_create_fs_index: usize,
    pub manual_create_mountpoint: String,
    pub manual_edit_index: Option<usize>,
    /// Answer of the "Encrypt with LUKS2?" step for the ROOT/OTHER partition being created.
    pub manual_create_encrypt: bool,

    // Manual Partitioning: per-row metadata for the table (selection handling)
    pub manual_partition_row_meta: Vec<crate::core::types::ManualPartitionRowMeta>,

    // Mirrors & Repositories screen state
    pub mirrors_focus_index: usize, // 0..=3 items + 4 Continue
    pub mirrors_regions_options: Vec<String>,
    pub mirrors_regions_selected: BTreeSet<usize>,
    pub mirrors_loaded: bool,
    /// The selected optional repositories; AUR is selected here and nowhere else.
    pub optional_repos: BTreeSet<crate::core::repos::OptionalRepo>,
    pub mirrors_custom_servers: Vec<String>,
    pub custom_input_buffer: String,
    pub custom_repos: Vec<CustomRepo>,
    pub draft_repo_name: String,
    pub draft_repo_url: String,
    pub draft_repo_sig_index: usize,
    pub draft_repo_signopt_index: usize,
    /// Highlighted custom repository in the Mirrors screen (Del/Backspace removes it).
    pub mirrors_custom_repo_index: usize,
    pub aur_helper_index: Option<usize>, // 0: yay, 1: paru
    /// Replaces the live system's pacman (its `/etc/pacman.conf`, its sync databases and
    /// `pacman -Si/-Sg` queries) in tests; `None` uses the host.
    pub pacman_host_override: Option<crate::app::repos::PacmanHostOverride>,

    // Disk Encryption screen state
    pub diskenc_focus_index: usize,        // fields + Continue
    pub disk_encryption_type_index: usize, // 0: None, 1: LUKS
    pub disk_encryption_password: String,
    pub disk_encryption_password_confirm: String,
    /// Input popup that Enter on the open Info popup returns to; any other close clears it.
    pub info_reopen: Option<InfoReopen>,
    pub disk_encryption_selected_partition: Option<String>,

    // Swap Partition state
    pub swap_focus_index: usize, // 0: toggle, 1: Continue
    pub swap_enabled: bool,
    pub detected_ram_mib: u64,
    pub swap_size_mib: u64,

    // Unified Kernel Images state
    pub uki_focus_index: usize, // 0: toggle, 1: Continue
    pub uki_enabled: bool,

    // Bootloader state
    pub bootloader_focus_index: usize, // 0: selector, 1: Continue
    pub bootloader_index: usize,       // 0: systemd-boot, 1: grub, 2: efistub, 3: limine
    /// When `Some`, install code treats the host as UEFI or BIOS without probing `/sys/firmware/efi` (tests).
    pub firmware_uefi_override: Option<bool>,
    /// `lsblk -J -o NAME,PATH,MOUNTPOINTS <disk>` output used instead of running lsblk when
    /// checking whether the target disk is in use (tests only; `None` runs lsblk).
    pub target_lsblk_override: Option<String>,
    /// `findmnt -rn -o SOURCE,TARGET` output used instead of running findmnt in the same check
    /// (tests only; `None` runs findmnt).
    pub mnt_findmnt_override: Option<String>,
    /// Names present in `/dev/mapper` used instead of looking there when checking whether a
    /// planned LUKS mapper name is already taken (tests only; `None` looks in `/dev/mapper`).
    pub existing_mappers_override: Option<Vec<String>>,
    /// Secure Boot state from the last detection (startup and again at the install gate).
    pub secure_boot_detected: SecureBootState,
    /// When `Some`, detection uses this state instead of probing the firmware (tests).
    pub secure_boot_override: Option<SecureBootState>,

    // Kernels state
    pub kernels_focus_index: usize, // 0: select, 1: Continue
    pub selected_kernels: std::collections::BTreeSet<String>,

    // Audio state
    pub audio_focus_index: usize, // 0..=2 choices + 3 Continue
    pub audio_index: usize,       // 0: None, 1: pipewire, 2: pulseaudio

    // Network Configuration state
    pub network_focus_index: usize, // 0..=2 choices + 3 Continue
    pub network_mode_index: usize,  // 0: Copy ISO, 1: Manual, 2: NetworkManager
    pub network_configs: Vec<NetworkInterfaceConfig>,
    pub network_selected_interface: Option<String>,
    pub network_draft_mode_static: bool,
    pub network_draft_ip_cidr: String,
    pub network_draft_gateway: String,
    pub network_draft_dns: String,

    // Experience Mode state
    pub experience_focus_index: usize, // 0..=3 items + 4 Continue
    pub experience_mode_index: usize,  // 0: Desktop, 1: Minimal, 2: Server, 3: Xorg
    pub selected_desktop_envs: std::collections::BTreeSet<String>,
    pub selected_server_types: std::collections::BTreeSet<String>,
    pub selected_server_packages:
        std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    // Xorg popup: selected types and packages (mirrors Server structure)
    pub selected_xorg_types: std::collections::BTreeSet<String>,
    pub selected_xorg_packages:
        std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    // Desktop popup: selected packages per environment
    pub selected_env_packages:
        std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    // Desktop popup: focus and selection within packages list
    pub popup_packages_focus: bool,
    pub popup_packages_selected_index: usize,
    // Graphic Drivers selection shared by Desktop/Xorg popups
    pub selected_graphic_drivers: std::collections::BTreeSet<String>,
    pub popup_drivers_focus: bool,
    pub popup_drivers_selected_index: usize,
    // Desktop popup: globally selected login manager (None means no manager)
    pub selected_login_manager: Option<String>,
    pub login_manager_user_set: bool,
    // Desktop popup: focus and selection within login managers list
    pub popup_login_focus: bool,
    pub popup_login_selected_index: usize,

    // Hostname state
    pub hostname_focus_index: usize, // 0 input, 1 Continue
    pub hostname_value: String,

    // Timezone state
    pub timezone_focus_index: usize, // 0: select, 1: Continue
    pub timezone_value: String,

    // Automatic Time Sync state
    pub ats_focus_index: usize, // 0: Yes, 1: No, 2: Continue
    pub ats_enabled: bool,

    // Root Password state
    pub rootpass_focus_index: usize, // 0 set, 1 confirm, 2 Continue
    pub root_password: String,
    pub root_password_confirm: String,
    pub root_password_hash: Option<String>,

    // User Account state
    pub user_focus_index: usize, // 0: Add user, 1: Continue
    pub users: Vec<UserAccount>,
    pub selected_user_index: usize,
    pub draft_user_username: String,
    pub draft_user_password: String,
    pub draft_user_password_confirm: String,
    pub draft_user_is_sudo: bool,
    /// Set while Edit user walks through the password and sudo popups: the final step then
    /// updates this account instead of adding a new one.
    pub user_edit_index: Option<usize>,

    // Configuration screen state
    pub config_focus_index: usize, // 0: Save, 1: Load, 2: Continue
    pub config_preset_rows: Vec<crate::app::config::presets::ConfigPresetTableRow>,
    pub config_popup_rows: Vec<crate::app::config::presets::ConfigPresetTableRow>,

    // Load feedback
    pub last_load_missing_sections: Vec<String>,
    /// Notes about config values that were accepted but changed on load.
    pub last_load_warnings: Vec<String>,

    // Additional Packages state
    pub addpkgs_focus_index: usize, // 0: Add package, 1: Select groups, 2: Continue
    pub additional_packages: Vec<AdditionalPackage>,
    pub addpkgs_selected_index: usize, // highlighted row in the package list (↑/↓, j/k)
    // Additional Packages: groups
    pub addpkgs_group_focus: bool, // focus within groups vs main
    pub addpkgs_group_names: Vec<String>,
    pub addpkgs_group_index: usize,
    pub addpkgs_group_pkg_index: usize,
    pub addpkgs_group_pkg_selected: std::collections::BTreeSet<String>,
    pub addpkgs_group_accum_selected: std::collections::BTreeSet<String>,
    // Persistent selections per group across popup sessions
    pub addpkgs_group_selected:
        std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,

    // Sections processed
    pub processed_sections: BTreeSet<Screen>,

    // Install flow temp state
    /// Set by answering Yes in WipeConfirm; consumed by the next `start_install`.
    pub pending_wipe_confirm: bool,
    /// Body of the WipeConfirm popup, built when it opens so rendering runs no lsblk.
    pub wipe_confirm_message: String,

    // Live install logging state
    pub install_running: bool,
    pub install_log: Vec<String>,
    pub install_log_rx: Option<Receiver<InstallLogMsg>>,
    // Install progress (for in-TUI progress view)
    pub install_section_titles: Vec<String>,
    pub install_section_done: Vec<bool>,
    pub install_current_section: Option<usize>,

    /// How the last install run ended; `None` while it runs or before the first run.
    pub install_outcome: Option<InstallOutcome>,
    /// Lets the TUI stop the running install step (Ctrl+C, then confirm).
    pub install_control: Option<std::sync::Arc<crate::common::InstallControl>>,

    // Clickable targets in Install decision menu (computed each render)
    pub install_click_targets: Vec<(ratatui::layout::Rect, InstallClickTarget)>,
    // Keyboard selection within Install decision menu (index into install_click_targets)
    pub install_focus_index: usize,

    // Ephemeral toast overlay (bottom-right)
    pub toast_message: Option<String>,
    pub toast_deadline: Option<std::time::Instant>,
}

impl AppState {
    pub fn new(dry_run: bool) -> Self {
        let menu_entries = vec![
            MenuEntry {
                label: "Overview".into(),
                content: "Welcome to archinstall-rs. Use Up/Down, Enter".into(),
                screen: Screen::Overview,
            },
            MenuEntry {
                label: "Locales".into(),
                content: String::new(),
                screen: Screen::Locales,
            },
            MenuEntry {
                label: "Mirrors and Repositories".into(),
                content: String::new(),
                screen: Screen::MirrorsRepos,
            },
            MenuEntry {
                label: "Disk Partitioning".into(),
                content: String::new(),
                screen: Screen::Disks,
            },
            MenuEntry {
                label: "Disk Encryption".into(),
                content: String::new(),
                screen: Screen::DiskEncryption,
            },
            MenuEntry {
                label: "Swap Partition".into(),
                content: String::new(),
                screen: Screen::SwapPartition,
            },
            MenuEntry {
                label: "Bootloader".into(),
                content: String::new(),
                screen: Screen::Bootloader,
            },
            MenuEntry {
                label: "Unified Kernel Images".into(),
                content: String::new(),
                screen: Screen::UnifiedKernelImages,
            },
            MenuEntry {
                label: "Hostname".into(),
                content: String::new(),
                screen: Screen::Hostname,
            },
            MenuEntry {
                label: "Root Password".into(),
                content: String::new(),
                screen: Screen::RootPassword,
            },
            MenuEntry {
                label: "User Account".into(),
                content: String::new(),
                screen: Screen::UserAccount,
            },
            MenuEntry {
                label: "Experience Mode".into(),
                content: String::new(),
                screen: Screen::ExperienceMode,
            },
            MenuEntry {
                label: "Audio".into(),
                content: String::new(),
                screen: Screen::Audio,
            },
            MenuEntry {
                label: "Kernels".into(),
                content: String::new(),
                screen: Screen::Kernels,
            },
            MenuEntry {
                label: "Network Configuration".into(),
                content: "Network setup and status.".into(),
                screen: Screen::NetworkConfiguration,
            },
            MenuEntry {
                label: "Additional Packages".into(),
                content: "Package selection and groups.".into(),
                screen: Screen::AdditionalPackages,
            },
            MenuEntry {
                label: "Timezone".into(),
                content: String::new(),
                screen: Screen::Timezone,
            },
            MenuEntry {
                label: "Automatic Time Sync".into(),
                content: String::new(),
                screen: Screen::AutomaticTimeSync,
            },
            MenuEntry {
                label: "Configuration".into(),
                content: String::new(),
                screen: Screen::SaveConfiguration,
            },
            MenuEntry {
                label: "Install".into(),
                content: "Review and start installation.".into(),
                screen: Screen::Install,
            },
            MenuEntry {
                label: "Abort (Ctrl + C)".into(),
                content: String::new(),
                screen: Screen::Abort,
            },
        ];

        let mut list_state = ListState::default();
        list_state.select(Some(0));

        let detected_ram = crate::common::utils::detect_ram_mib();
        let swap_size = crate::common::utils::compute_swap_size_mib(detected_ram);

        let mut s = Self {
            install_completed: false,
            reboot_prompt_open: false,
            reboot_confirmed: None,
            last_install_log_len: None,
            dry_run,
            debug_enabled: false,
            menu_entries,
            selected_index: 0,
            info_message: String::new(),
            focus: Focus::Menu,
            last_menu_rect: Rect::default(),
            last_infobox_rect: Rect::default(),
            last_content_rect: Rect::default(),
            list_state,

            locales_focus_index: 0,
            keyboard_layout_options: Vec::new(),
            keyboard_layout_index: 0,
            locale_language_options: Vec::new(),
            locale_language_index: 0,
            locale_encoding_options: Vec::new(),
            locale_encoding_index: 0,
            locale_language_to_encoding: std::collections::BTreeMap::new(),
            locales_loaded: false,

            popup_open: false,
            popup_kind: None,
            popup_items: Vec::new(),
            popup_visible_indices: Vec::new(),
            popup_selected_visible: 0,
            popup_in_search: false,
            popup_search_query: String::new(),

            editing_locales: false,
            draft_keyboard_layout_index: 0,
            draft_locale_language_index: 0,
            draft_locale_encoding_index: 0,

            cmdline_open: false,
            cmdline_buffer: String::new(),

            disks_focus_index: 0,
            disks_mode_index: 0,
            disks_devices: Vec::new(),
            disks_selected_device: None,
            disks_selected_device_model: None,
            disks_selected_device_devtype: None,
            disks_selected_device_size: None,
            disks_selected_device_freespace: None,
            disks_selected_device_sector_size: None,
            disks_selected_device_read_only: None,
            disks_label: Some("gpt".into()),
            disks_wipe: true,
            disks_align: Some("1MiB".into()),
            disks_partitions: Vec::new(),
            btrfs_subvolume_preset: 0, // Flat (no subvolumes) by default
            auto_root_filesystem: crate::core::storage::AutoRootFilesystem::default(),
            pre_mounted_cache_mount_lines: Vec::new(),
            pre_mounted_cache_findmnt_failed: false,
            pre_mounted_cache_swap_devices: Vec::new(),
            pre_mounted_cache_instant: None,
            manual_existing_cache_lines: Vec::new(),
            manual_existing_cache_key: None,

            manual_create_units_index: 0,
            manual_create_free_start_bytes: 0,
            manual_create_free_end_bytes: 0,
            manual_create_selected_size_bytes: 0,
            manual_create_focus_units: false,
            manual_create_kind_index: 0,
            manual_create_fs_options: Vec::new(),
            manual_create_fs_index: 0,
            manual_create_mountpoint: String::new(),
            manual_edit_index: None,
            manual_create_encrypt: false,

            manual_partition_row_meta: Vec::new(),

            mirrors_focus_index: 0,
            mirrors_regions_options: Vec::new(),
            mirrors_regions_selected: BTreeSet::new(),
            mirrors_loaded: false,
            optional_repos: BTreeSet::from([crate::core::repos::OptionalRepo::Multilib]),
            mirrors_custom_servers: Vec::new(),
            custom_input_buffer: String::new(),
            custom_repos: Vec::new(),
            draft_repo_name: String::new(),
            draft_repo_url: String::new(),
            draft_repo_sig_index: 2,
            draft_repo_signopt_index: 0,
            mirrors_custom_repo_index: 0,
            aur_helper_index: None,
            pacman_host_override: None,

            diskenc_focus_index: 0,
            disk_encryption_type_index: 0,
            disk_encryption_password: String::new(),
            disk_encryption_password_confirm: String::new(),
            info_reopen: None,
            disk_encryption_selected_partition: None,

            swap_focus_index: 0,
            swap_enabled: true,
            detected_ram_mib: detected_ram,
            swap_size_mib: swap_size,

            uki_focus_index: 0,
            uki_enabled: false,

            bootloader_focus_index: 0,
            bootloader_index: 0,
            firmware_uefi_override: None,
            target_lsblk_override: None,
            mnt_findmnt_override: None,
            existing_mappers_override: None,
            secure_boot_detected: SecureBootState::Unknown,
            secure_boot_override: None,

            kernels_focus_index: 0,
            selected_kernels: {
                let mut s = std::collections::BTreeSet::new();
                s.insert("linux".into());
                s
            },

            audio_focus_index: 0,
            audio_index: 1,

            network_focus_index: 0,
            network_mode_index: 2,
            network_configs: Vec::new(),
            network_selected_interface: None,
            network_draft_mode_static: false,
            network_draft_ip_cidr: String::new(),
            network_draft_gateway: String::new(),
            network_draft_dns: String::new(),

            experience_focus_index: 0,
            experience_mode_index: 0,
            selected_desktop_envs: {
                let mut s = std::collections::BTreeSet::new();
                s.insert("KDE Plasma".into());
                s
            },
            selected_server_types: std::collections::BTreeSet::new(),
            selected_server_packages: std::collections::BTreeMap::new(),
            selected_xorg_types: std::collections::BTreeSet::new(),
            selected_xorg_packages: std::collections::BTreeMap::new(),
            selected_env_packages: std::collections::BTreeMap::new(),
            popup_packages_focus: false,
            popup_packages_selected_index: 0,
            selected_graphic_drivers: {
                let mut s = std::collections::BTreeSet::new();
                s.insert("intel-media-driver".into());
                s.insert("libva-intel-driver".into());
                s.insert("mesa".into());
                s.insert("vulkan-intel".into());
                s.insert("vulkan-nouveau".into());
                s.insert("vulkan-radeon".into());
                s.insert("xf86-video-amdgpu".into());
                s.insert("xf86-video-ati".into());
                s.insert("xf86-video-nouveau".into());
                s.insert("xorg-server".into());
                s.insert("xorg-xinit".into());
                s
            },
            popup_drivers_focus: false,
            popup_drivers_selected_index: 0,
            selected_login_manager: Some("sddm".into()),
            login_manager_user_set: false,
            popup_login_focus: false,
            popup_login_selected_index: 0,

            hostname_focus_index: 0,
            hostname_value: "Archlinux".into(),

            timezone_focus_index: 0,
            timezone_value: "Europe/London".into(),

            ats_focus_index: 0,
            ats_enabled: true,

            rootpass_focus_index: 0,
            root_password: String::new(),
            root_password_confirm: String::new(),
            root_password_hash: None,

            user_focus_index: 0,
            users: Vec::new(),
            selected_user_index: 0,
            draft_user_username: String::new(),
            draft_user_password: String::new(),
            draft_user_password_confirm: String::new(),
            draft_user_is_sudo: false,
            user_edit_index: None,

            config_focus_index: 0,
            config_preset_rows: Vec::new(),
            config_popup_rows: Vec::new(),

            last_load_missing_sections: Vec::new(),
            last_load_warnings: Vec::new(),

            addpkgs_focus_index: 0,
            additional_packages: Vec::new(),
            addpkgs_selected_index: 0,
            addpkgs_group_focus: false,
            addpkgs_group_names: vec![
                "Terminals".into(),
                "Shells".into(),
                "Browsers".into(),
                "Text Editors".into(),
                "dotfile Management".into(),
            ],
            addpkgs_group_index: 0,
            addpkgs_group_pkg_index: 0,
            addpkgs_group_pkg_selected: std::collections::BTreeSet::new(),
            addpkgs_group_accum_selected: std::collections::BTreeSet::new(),
            addpkgs_group_selected: std::collections::BTreeMap::new(),

            processed_sections: BTreeSet::new(),

            pending_wipe_confirm: false,
            wipe_confirm_message: String::new(),

            install_running: false,
            install_log: Vec::new(),
            install_log_rx: None,
            install_section_titles: Vec::new(),
            install_section_done: Vec::new(),
            install_current_section: None,

            install_outcome: None,
            install_control: None,
            install_click_targets: Vec::new(),
            install_focus_index: 0,

            toast_message: None,
            toast_deadline: None,
        };
        // Initialize dynamic option lists and apply startup defaults
        let _ = s.load_locales_options();
        // Keyboard: us
        if let Some(idx) = s.keyboard_layout_options.iter().position(|k| k == "us") {
            s.keyboard_layout_index = idx;
            s.draft_keyboard_layout_index = idx;
        }
        // Locale language: en_US.UTF-8
        if let Some(idx) = s
            .locale_language_options
            .iter()
            .position(|l| l == "en_US.UTF-8")
        {
            s.locale_language_index = idx;
            s.draft_locale_language_index = idx;
        }
        // Encoding: UTF-8
        if let Some(idx) = s
            .locale_encoding_options
            .iter()
            .position(|e| e.eq_ignore_ascii_case("UTF-8"))
        {
            s.locale_encoding_index = idx;
            s.draft_locale_encoding_index = idx;
        }

        let _ = s.load_mirrors_options();
        if s.mirrors_regions_selected.is_empty()
            && let Some(idx) = s
                .mirrors_regions_options
                .iter()
                .position(|c| c == "United States          US   186")
                .or_else(|| {
                    s.mirrors_regions_options
                        .iter()
                        .position(|c| c.contains("United States"))
                })
        {
            s.mirrors_regions_selected.insert(idx);
        }

        s.update_unified_kernel_images_visibility();
        // Seed default Desktop Environment packages for preselected environments
        if s.selected_desktop_envs.contains("KDE Plasma")
            && !s.selected_env_packages.contains_key("KDE Plasma")
        {
            let defaults: Vec<&str> = vec![
                "ark",
                "dolphin",
                "kate",
                "konsole",
                "plasma-meta",
                "plasma-workspace",
                // Common tools
                "htop",
                "iwd",
                "nano",
                "openssh",
                "smartmontools",
                "vim",
                "wget",
                "wireless_tools",
                "wpa_supplicant",
                "xdg-utils",
            ];
            let set: std::collections::BTreeSet<String> =
                defaults.into_iter().map(|s| s.to_string()).collect();
            s.selected_env_packages.insert("KDE Plasma".into(), set);
        }

        // Discover bundled/repo example config presets
        s.config_preset_rows = crate::app::config::presets::list_example_preset_rows();

        s
    }

    pub fn current_screen(&self) -> Screen {
        self.menu_entries[self.selected_index].screen
    }

    fn refresh_install_info_popup_body(&mut self) {
        let info_open = self.popup_open && matches!(self.popup_kind, Some(PopupKind::Info));
        if !info_open {
            return;
        }
        let body = self.install_log.join("\n");
        if self.popup_items.is_empty() {
            self.popup_items.push(body);
        } else {
            self.popup_items[0] = body;
        }
    }

    /// Apply one message from the install thread (line append or in-place progress update).
    pub fn append_install_log_msg(&mut self, msg: InstallLogMsg) {
        match msg {
            InstallLogMsg::Line(line) => {
                // Interpret simple progress markers and update state
                if let Some(rest) = line.strip_prefix("::section_start::") {
                    if let Some(idx) = self.install_section_titles.iter().position(|t| t == rest) {
                        self.install_current_section = Some(idx);
                        self.debug_log(&format!(
                            "append_install_log_msg: section_start '{rest}' idx={idx}"
                        ));
                    }
                    return;
                }
                if let Some(rest) = line.strip_prefix("::section_done::") {
                    if let Some(idx) = self.install_section_titles.iter().position(|t| t == rest)
                        && idx < self.install_section_done.len()
                    {
                        self.install_section_done[idx] = true;
                        self.debug_log(&format!(
                            "append_install_log_msg: section_done '{rest}' idx={idx}"
                        ));
                    }
                    return;
                }

                self.install_log.push(line);
                // No log line limit: allow install_log to grow as needed
                self.refresh_install_info_popup_body();
            }
            InstallLogMsg::Finished(outcome) => self.finish_install(outcome),
            InstallLogMsg::ReplaceLastLine(line) => {
                if line.is_empty() {
                    return;
                }
                if self.install_log.is_empty() {
                    self.install_log.push(line);
                } else {
                    let n = self.install_log.len().saturating_sub(1);
                    self.install_log[n] = line;
                }
                self.refresh_install_info_popup_body();
            }
        }
    }

    /// Title of the install progress pane.
    pub fn install_status_title(&self) -> &'static str {
        match (&self.install_outcome, self.install_running) {
            (_, true) => " Installation in progress ",
            (Some(InstallOutcome::Succeeded), _) => " Installation complete ",
            (Some(InstallOutcome::Failed(_)), _) => " Installation failed ",
            (Some(InstallOutcome::Cancelled), _) => " Installation cancelled ",
            (None, false) => " Installation status ",
        }
    }

    /// Records the install thread's result and ends the log with what it means for the user.
    fn finish_install(&mut self, outcome: InstallOutcome) {
        self.debug_log(&format!("state: install_outcome={outcome:?}"));
        match &outcome {
            InstallOutcome::Succeeded if self.dry_run => {
                self.install_log.push("Dry-run completed.".into());
            }
            InstallOutcome::Succeeded => self.install_log.push("Installation completed.".into()),
            InstallOutcome::Failed(reason) => {
                self.install_log
                    .push(format!("Installation failed: {reason}"));
                self.install_log.push(
                    "The target is incomplete and may still be mounted at /mnt. \
                     The full output is in run.log."
                        .into(),
                );
            }
            InstallOutcome::Cancelled => self.install_log.push(
                "Installation cancelled. The target is incomplete and may still be mounted \
                 at /mnt."
                    .into(),
            ),
        }
        self.install_outcome = Some(outcome);
        // A stop prompt left open when the install ends has nothing left to stop.
        if matches!(self.popup_kind, Some(PopupKind::StopInstallConfirm)) {
            self.close_popup();
        }
        self.refresh_install_info_popup_body();
    }

    /// Ctrl+C while an install runs: the first press asks before stopping it; once a stop
    /// was requested, another press quits even if the running step ignores the stop.
    /// Returns true when the TUI should quit.
    pub fn handle_quit_request(&mut self) -> bool {
        if !self.install_running {
            return true;
        }
        if self
            .install_control
            .as_ref()
            .is_some_and(|c| c.cancel_requested())
        {
            self.debug_log("quit: second Ctrl+C after a stop request, quitting");
            return true;
        }
        self.popup_kind = Some(PopupKind::StopInstallConfirm);
        self.popup_items = vec!["Stop the installation".into(), "Keep installing".into()];
        self.popup_visible_indices = vec![0, 1];
        // Stopping leaves an incomplete target, so the safe answer is preselected.
        self.popup_selected_visible = 1;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
        false
    }

    /// Stops the running install: the current step gets SIGTERM and no further step starts.
    pub fn stop_install(&mut self) {
        let Some(control) = self.install_control.clone() else {
            return;
        };
        if !self.install_running || control.cancel_requested() {
            return;
        }
        self.debug_log("install: stop requested by the user");
        self.install_log
            .push("Stopping the installation after the running step ends...".into());
        control.request_cancel();
    }

    pub fn drain_install_logs(&mut self) {
        let Some(rx) = self.install_log_rx.take() else {
            if self.install_running {
                self.debug_log("drain_install_logs: no install_log_rx");
            }
            return;
        };
        let mut drained: Vec<InstallLogMsg> = Vec::new();
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(msg) => drained.push(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    self.debug_log("drain_install_logs: channel disconnected, will set install_running = false");
                    break;
                }
            }
        }
        let drained_count = drained.len();
        for msg in drained {
            self.append_install_log_msg(msg);
        }
        // Update last_install_log_len for visual indicator
        self.last_install_log_len = Some(self.install_log.len());
        // Summarize this drain cycle
        if drained_count > 0 {
            self.debug_log(&format!(
                "drain_install_logs: drained {} line(s) this cycle (total_log_len={})",
                drained_count,
                self.install_log.len()
            ));
            if self.popup_open && matches!(self.popup_kind, Some(PopupKind::Info)) {
                self.debug_log("drain_install_logs: info popup body updated");
            }
        }
        if disconnected {
            if self.install_outcome.is_none() {
                self.finish_install(InstallOutcome::Failed(
                    "the install thread stopped without reporting a result".into(),
                ));
            }
            self.install_running = false;
            self.install_log_rx = None;
            self.install_control = None;
            self.debug_log("drain_install_logs: install_running set to false");
        } else {
            self.install_log_rx = Some(rx);
        }
    }

    pub(crate) fn debug_log(&self, msg: &str) {
        if !self.debug_enabled {
            return;
        }
        let now = chrono::Local::now();
        let ts = now.format("%Y-%m-%d %H:%M:%S");
        // Load warnings and repository messages quote URLs, which may carry mirror credentials.
        let msg = crate::common::utils::mask_url_userinfo(msg);
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("debug.log")
            .and_then(|mut f| {
                use std::io::Write;
                writeln!(f, "[DEBUG {ts}] {msg}")
            });
    }

    // Helper mutators with debug logging
    pub fn set_selected_index(&mut self, idx: usize) {
        if self.selected_index != idx {
            self.debug_log(&format!(
                "state: selected_index {} -> {} (screen={:?})",
                self.selected_index, idx, self.menu_entries[idx].screen
            ));
            self.selected_index = idx;
            self.list_state.select(Some(idx));
        }
    }

    pub fn set_focus(&mut self, new_focus: Focus) {
        if self.focus != new_focus {
            self.debug_log(&format!("state: focus {:?} -> {:?}", self.focus, new_focus));
            self.focus = new_focus;
        }
    }

    pub fn set_popup_open(&mut self, open: bool) {
        if self.popup_open != open {
            self.debug_log(&format!(
                "state: popup_open {} -> {}",
                self.popup_open, open
            ));
            self.popup_open = open;
        }
    }

    pub fn set_popup_kind(&mut self, kind: Option<PopupKind>) {
        if self.popup_kind != kind {
            self.debug_log(&format!(
                "state: popup_kind {:?} -> {:?}",
                self.popup_kind, kind
            ));
            self.popup_kind = kind;
        }
    }

    pub fn set_popup_in_search(&mut self, in_search: bool) {
        if self.popup_in_search != in_search {
            self.debug_log(&format!(
                "state: popup_in_search {} -> {}",
                self.popup_in_search, in_search
            ));
            self.popup_in_search = in_search;
        }
    }

    pub fn reset_install_progress(&mut self, titles: Vec<String>) {
        self.install_section_titles = titles.clone();
        self.install_section_done = vec![false; titles.len()];
        self.install_current_section = None;
        let summary = titles.join(", ");
        self.debug_log(&format!(
            "state: install_* initialized count={} [{}]",
            titles.len(),
            summary
        ));
    }

    // Open the AUR helper selection popup
    pub fn open_aur_helper_popup(&mut self) {
        self.popup_kind = Some(PopupKind::AurHelperSelect);
        self.popup_items = vec![
            "yay — Yet another yogurt. Pacman wrapper and AUR helper written in go.".into(),
            "paru — Feature packed AUR helper written in Rust".into(),
        ];
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = 0;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }
}
