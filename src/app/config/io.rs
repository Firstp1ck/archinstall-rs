use std::fs;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

use crate::app::{
    AdditionalPackage, AppState, CustomRepo, NetworkConfigMode, NetworkInterfaceConfig,
    RepoSignOption, RepoSignature, UserAccount,
};

use super::types::*;
use crate::core::storage::AutoRootFilesystem;

#[derive(Debug)]
pub enum ConfigLoadError {
    ReadFile,
    ParseToml,
}

impl std::fmt::Display for ConfigLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigLoadError::ReadFile => write!(f, "failed to read config file"),
            ConfigLoadError::ParseToml => write!(f, "failed to parse config file (TOML)"),
        }
    }
}

impl std::error::Error for ConfigLoadError {}

impl AppState {
    fn config_path() -> PathBuf {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("archinstall-rs.config.toml")
    }

    fn build_config(&self) -> AppConfig {
        let locales = ConfigLocales {
            keyboard_layout: self.current_keyboard_layout(),
            locale_language: self.current_locale_language(),
            locale_encoding: self.current_locale_encoding(),
        };
        let mirrors = ConfigMirrors {
            regions: self
                .mirrors_regions_selected
                .iter()
                .filter_map(|&i| self.mirrors_regions_options.get(i))
                .map(|row| region_country(row).to_string())
                .collect(),
            optional_repos: self
                .optional_repos
                .iter()
                .map(|r| r.name().to_string())
                .collect(),
            aur_helper: self
                .aur_helper_index
                .map(|i| if i == 1 { "paru".into() } else { "yay".into() }),
            custom_servers: self.mirrors_custom_servers.clone(),
            custom_repos: self
                .custom_repos
                .iter()
                .map(|r: &CustomRepo| CustomRepoConfig {
                    name: r.name.clone(),
                    url: r.url.clone(),
                    signature: crate::core::repos::signature_name(r.signature).into(),
                    sign_option: r
                        .sign_option
                        .map(|s| crate::core::repos::sign_option_name(s).into()),
                    key_fingerprint: r.key_fingerprint.clone(),
                })
                .collect(),
        };
        let disks_mode = match self.disks_mode_index {
            0 => "Best-effort partition layout",
            1 => "Manual Partitioning",
            _ => "Pre-mounted configuration",
        };
        let disks = ConfigDisks {
            mode: disks_mode.into(),
            selected_device: self.disks_selected_device.clone(),
            selected_device_model: self.disks_selected_device_model.clone(),
            selected_device_devtype: self.disks_selected_device_devtype.clone(),
            selected_device_size: self.disks_selected_device_size.clone(),
            selected_device_freespace: self.disks_selected_device_freespace.clone(),
            selected_device_sector_size: self.disks_selected_device_sector_size.clone(),
            selected_device_read_only: self.disks_selected_device_read_only,
            label: self.disks_label.clone(),
            // Older releases read this key; partitioning always replaces the whole disk.
            wipe: Some(true),
            align: self.disks_align.clone(),
            partitions: self
                .disks_partitions
                .iter()
                .map(|p| ConfigPartition {
                    name: p.name.clone(),
                    role: p.role.clone(),
                    fs: p.fs.clone(),
                    start: p.start.clone(),
                    size: p.size.clone(),
                    flags: p.flags.clone(),
                    mountpoint: p.mountpoint.clone(),
                    mount_options: p.mount_options.clone(),
                    encrypt: p.encrypt,
                })
                .collect(),
            btrfs_subvolume_preset: Some(
                match self.btrfs_subvolume_preset {
                    1 => "standard",
                    2 => "extended",
                    _ => "flat",
                }
                .into(),
            ),
            root_filesystem: Some(self.auto_root_filesystem.name().into()),
        };
        let encryption_type = match self.disk_encryption_type_index {
            0 => "None",
            _ => "LUKS",
        }
        .to_string();
        let password_hash =
            if self.disk_encryption_type_index == 1 && !self.disk_encryption_password.is_empty() {
                let mut hasher = Sha256::new();
                hasher.update(self.disk_encryption_password.as_bytes());
                let result = hasher.finalize();
                Some(format!("{result:x}"))
            } else {
                None
            };
        let disk_encryption = ConfigDiskEncryption {
            encryption_type,
            partition: self.disk_encryption_selected_partition.clone(),
            password_hash,
        };
        let swap = ConfigSwap {
            enabled: self.swap_enabled,
        };
        let bootloader = ConfigBootloader {
            kind: match self.bootloader_index {
                0 => "systemd-boot".into(),
                1 => "grub".into(),
                2 => "efistub".into(),
                _ => "limine".into(),
            },
        };
        let system = ConfigSystem {
            hostname: self.hostname_value.clone(),
            root_password_hash: self.root_password_hash.clone().or_else(|| {
                if !self.root_password.is_empty()
                    && !self.root_password_confirm.is_empty()
                    && self.root_password == self.root_password_confirm
                {
                    let mut hasher = Sha256::new();
                    hasher.update(self.root_password.as_bytes());
                    let result = hasher.finalize();
                    Some(format!("{result:x}"))
                } else {
                    None
                }
            }),
            automatic_time_sync: self.ats_enabled,
            timezone: self.timezone_value.clone(),
        };
        let unified_kernel_images = ConfigUnifiedKernelImages {
            enabled: self.uki_enabled,
        };

        let experience_mode = match self.experience_mode_index {
            0 => "Desktop",
            1 => "Minimal",
            2 => "Server",
            3 => "Xorg",
            _ => "Desktop",
        }
        .to_string();

        let map_set_to_vec_filtered =
            |m: &std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
             allowed: &std::collections::BTreeSet<String>| {
                let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for (k, set) in m.iter() {
                    if !allowed.contains(k) {
                        continue;
                    }
                    let mut v: Vec<String> = set.iter().cloned().collect();
                    v.sort();
                    out.insert(k.clone(), v);
                }
                out
            };

        let experience = ConfigExperience {
            mode: experience_mode,
            desktop_envs: {
                let mut v: Vec<String> = self.selected_desktop_envs.iter().cloned().collect();
                v.sort();
                v
            },
            server_types: {
                let mut v: Vec<String> = self.selected_server_types.iter().cloned().collect();
                v.sort();
                v
            },
            xorg_types: {
                let mut v: Vec<String> = self.selected_xorg_types.iter().cloned().collect();
                v.sort();
                v
            },
            desktop_env_packages: map_set_to_vec_filtered(
                &self.selected_env_packages,
                &self.selected_desktop_envs,
            ),
            server_packages: map_set_to_vec_filtered(
                &self.selected_server_packages,
                &self.selected_server_types,
            ),
            xorg_packages: map_set_to_vec_filtered(
                &self.selected_xorg_packages,
                &self.selected_xorg_types,
            ),
            login_manager: self.selected_login_manager.clone(),
            login_manager_user_set: self.login_manager_user_set,
            graphic_drivers: {
                // Save no drivers only for Minimal; otherwise persist selection
                if self.experience_mode_index == 1 {
                    Vec::new()
                } else {
                    let mut v: Vec<String> =
                        self.selected_graphic_drivers.iter().cloned().collect();
                    v.sort();
                    v
                }
            },
        };
        let users: Vec<ConfigUser> = self
            .users
            .iter()
            .map(|u: &UserAccount| {
                let hash = if let Some(h) = &u.password_hash {
                    h.clone()
                } else if !u.password.is_empty() {
                    let mut hasher = Sha256::new();
                    hasher.update(u.password.as_bytes());
                    let result = hasher.finalize();
                    format!("{result:x}")
                } else {
                    String::new()
                };
                ConfigUser {
                    username: u.username.clone(),
                    password_hash: hash,
                    is_sudo: u.is_sudo,
                }
            })
            .collect();
        let kernels = ConfigKernels {
            selected: {
                let mut v: Vec<String> = self.selected_kernels.iter().cloned().collect();
                v.sort();
                v
            },
        };
        let audio = ConfigAudio {
            kind: match self.audio_index {
                0 => "None",
                1 => "pipewire",
                _ => "pulseaudio",
            }
            .to_string(),
        };
        let additional_packages: Vec<ConfigAdditionalPackage> = self
            .additional_packages
            .iter()
            .map(|p: &AdditionalPackage| ConfigAdditionalPackage {
                repo: p.repo.clone(),
                name: p.name.clone(),
                version: p.version.clone(),
                description: p.description.clone(),
            })
            .collect();

        AppConfig {
            locales,
            mirrors,
            disks,
            disk_encryption,
            swap,
            bootloader,
            system,
            unified_kernel_images,
            kernels,
            audio,
            experience,
            users,
            network: ConfigNetwork {
                mode: match self.network_mode_index {
                    0 => "CopyISO".into(),
                    1 => "Manual".into(),
                    _ => "NetworkManager".into(),
                },
                interfaces: self
                    .network_configs
                    .iter()
                    .map(|c| ConfigNetworkInterface {
                        name: c.interface.clone(),
                        mode: match c.mode {
                            NetworkConfigMode::Dhcp => "DHCP".into(),
                            NetworkConfigMode::Static => "Static".into(),
                        },
                        address: c.ip_cidr.clone(),
                        gateway: c.gateway.clone(),
                        dns: c
                            .dns
                            .iter()
                            .flat_map(|d| d.split(','))
                            .map(|d| d.trim().to_string())
                            .filter(|d| !d.is_empty())
                            .collect(),
                    })
                    .collect(),
            },
            additional_packages,
        }
    }

    /// Writes the configuration to `archinstall-rs.config.toml` in the working directory.
    ///
    /// Returns the written path, or a message naming the path and the failure. The file is
    /// replaced through a temporary file and a rename, so a failed write keeps the old one.
    pub fn save_config(&self) -> Result<PathBuf, String> {
        let path = Self::config_path();
        self.save_config_to(&path)?;
        Ok(path)
    }

    pub(crate) fn save_config_to(&self, path: &std::path::Path) -> Result<(), String> {
        let cfg = self.build_config();
        // Summary without secrets
        let regions_count = self.mirrors_regions_selected.len();
        let repos_count = self.optional_repos.len();
        let custom_servers = self.mirrors_custom_servers.len();
        let custom_repos = self.custom_repos.len();
        let users_count = self.users.len();
        let sudo_count = self.users.iter().filter(|u| u.is_sudo).count();
        let addpkgs_count = self.additional_packages.len();
        let experience_mode = match self.experience_mode_index {
            0 => "Desktop",
            1 => "Minimal",
            2 => "Server",
            3 => "Xorg",
            _ => "Desktop",
        };
        let bootloader_kind = match self.bootloader_index {
            0 => "systemd-boot",
            1 => "grub",
            2 => "efistub",
            _ => "limine",
        };
        let has_root_hash = self.root_password_hash.is_some()
            || (!self.root_password.is_empty()
                && !self.root_password_confirm.is_empty()
                && self.root_password == self.root_password_confirm);
        let has_diskenc_hash =
            self.disk_encryption_type_index == 1 && !self.disk_encryption_password.is_empty();
        self.debug_log(&format!(
            "save_config: path={} regions={} repos={} custom_servers={} custom_repos={} users={} (sudo={}) addpkgs={} experience={} bootloader={} hashes: root={} diskenc={}",
            path.display(),
            regions_count,
            repos_count,
            custom_servers,
            custom_repos,
            users_count,
            sudo_count,
            addpkgs_count,
            experience_mode,
            bootloader_kind,
            has_root_hash,
            has_diskenc_hash
        ));
        let toml = toml::to_string_pretty(&cfg)
            .map_err(|e| format!("could not serialize the configuration: {e}"))?;
        let tmp = path.with_extension(format!("toml.tmp-{}", std::process::id()));
        let written = fs::write(&tmp, toml).and_then(|()| fs::rename(&tmp, path));
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            self.debug_log(&format!(
                "save_config: write failed for {}: {e}",
                path.display()
            ));
            return Err(format!("could not write {}: {e}", path.display()));
        }
        self.debug_log(&format!("save_config: wrote config to {}", path.display()));
        Ok(())
    }

    /// Maps a saved name to its index in `names`. An empty value is reported as a missing
    /// section and an unknown one as a warning; both use `default`, the fresh-session value.
    fn load_named_option(
        &mut self,
        section: &str,
        value: &str,
        names: &[&str],
        default: usize,
    ) -> usize {
        if value.is_empty() {
            self.last_load_missing_sections.push(section.into());
            return default;
        }
        names.iter().position(|n| *n == value).unwrap_or_else(|| {
            self.last_load_warnings.push(format!(
                "{section} '{value}' is not known; using '{}'.",
                names[default]
            ));
            default
        })
    }

    /// Like [`Self::load_named_option`] for lists discovered on this machine (keymaps,
    /// locales). Returns the index and whether the saved value was found.
    fn load_listed_option(
        &mut self,
        section: &str,
        value: &str,
        options: &[String],
        default: usize,
    ) -> (usize, bool) {
        if value.is_empty() {
            self.last_load_missing_sections.push(section.into());
            return (default, false);
        }
        match options.iter().position(|o| o == value) {
            Some(idx) => (idx, true),
            None => {
                let fallback = options.get(default).map_or("<none>", String::as_str);
                self.last_load_warnings.push(format!(
                    "{section} '{value}' is not available here; using '{fallback}'."
                ));
                (default, false)
            }
        }
    }

    pub fn load_config(&mut self) -> Result<(), ConfigLoadError> {
        self.load_config_from_path(&Self::config_path())
    }

    pub fn load_config_from_path(&mut self, path: &std::path::Path) -> Result<(), ConfigLoadError> {
        // Ensure option lists are available before mapping names back to indices
        let _ = self.load_locales_options();
        let _ = self.load_mirrors_options();

        self.debug_log(&format!("load_config: path={}", path.display()));
        let text = std::fs::read_to_string(path).map_err(|e| {
            self.debug_log(&format!("load_config: read error: {e}"));
            ConfigLoadError::ReadFile
        })?;
        let cfg: AppConfig = toml::from_str(&text).map_err(|e| {
            self.debug_log(&format!("load_config: parse error: {e}"));
            ConfigLoadError::ParseToml
        })?;
        self.debug_log("load_config: parse ok");
        self.last_load_missing_sections.clear();
        self.last_load_warnings.clear();

        // Locales. An empty or unavailable value falls back to the fresh-session default, so
        // the result never depends on what an earlier load left behind.
        let keyboard_default = default_index(&self.keyboard_layout_options, |k| k == "us");
        let (idx, applied) = self.load_listed_option(
            "Locales: keyboard_layout",
            &cfg.locales.keyboard_layout,
            &self.keyboard_layout_options.clone(),
            keyboard_default,
        );
        self.keyboard_layout_index = idx;
        if applied && let Some(layout) = self.keyboard_layout_options.get(idx).cloned() {
            self.apply_live_keyboard_layout(&layout);
        }
        let language_default = default_index(&self.locale_language_options, |l| l == "en_US.UTF-8");
        self.locale_language_index = self
            .load_listed_option(
                "Locales: locale_language",
                &cfg.locales.locale_language,
                &self.locale_language_options.clone(),
                language_default,
            )
            .0;
        let encoding_default = default_index(&self.locale_encoding_options, |e| {
            e.eq_ignore_ascii_case("UTF-8")
        });
        self.locale_encoding_index = self
            .load_listed_option(
                "Locales: locale_encoding",
                &cfg.locales.locale_encoding,
                &self.locale_encoding_options.clone(),
                encoding_default,
            )
            .0;
        self.draft_keyboard_layout_index = self.keyboard_layout_index;
        self.draft_locale_language_index = self.locale_language_index;
        self.draft_locale_encoding_index = self.locale_encoding_index;

        // Mirrors (best effort)
        self.mirrors_regions_selected.clear();
        if cfg.mirrors.regions.is_empty() {
            self.last_load_missing_sections
                .push("Mirrors: regions".into());
        }
        // Regions are matched by country name: the rows also carry a mirror count that
        // changes over time. Older configurations stored the whole row.
        for name in cfg.mirrors.regions {
            let country = region_country(&name);
            match self
                .mirrors_regions_options
                .iter()
                .position(|row| region_country(row) == country)
            {
                Some(idx) => {
                    self.mirrors_regions_selected.insert(idx);
                }
                None => self.last_load_warnings.push(format!(
                    "Mirrors: region '{country}' is not in the mirror list; skipped."
                )),
            }
        }
        if !self.mirrors_regions_selected.is_empty() {
            self.last_load_missing_sections
                .retain(|s| s != "Mirrors: regions");
        }
        self.optional_repos.clear();
        if cfg.mirrors.optional_repos.is_empty() {
            self.last_load_missing_sections
                .push("Mirrors: optional_repos".into());
        }
        for name in cfg.mirrors.optional_repos {
            match crate::core::repos::OptionalRepo::from_name(&name) {
                Some(repo) => {
                    self.optional_repos.insert(repo);
                }
                None => self.last_load_warnings.push(format!(
                    "Mirrors: optional repository '{name}' is not offered; skipped."
                )),
            }
        }
        // AUR state comes only from this file. A helper without the AUR entry (files written
        // by hand) still selects AUR, so the next save lists it.
        self.aur_helper_index = cfg.mirrors.aur_helper.as_deref().map(|helper| {
            match helper.to_ascii_lowercase().as_str() {
                "yay" => 0,
                "paru" => 1,
                _ => {
                    self.last_load_warnings.push(format!(
                        "Mirrors: AUR helper '{helper}' is not known; using 'yay'."
                    ));
                    0
                }
            }
        });
        if self.aur_helper_index.is_some() {
            self.optional_repos
                .insert(crate::core::repos::OptionalRepo::Aur);
        }
        if !self.optional_repos.is_empty() {
            self.last_load_missing_sections
                .retain(|s| s != "Mirrors: optional_repos");
        }
        if cfg.mirrors.custom_servers.is_empty() {
            self.last_load_missing_sections
                .push("Mirrors: custom_servers".into());
        }
        self.mirrors_custom_servers = cfg.mirrors.custom_servers;
        self.custom_repos = cfg
            .mirrors
            .custom_repos
            .into_iter()
            .map(|r| CustomRepo {
                signature: match r.signature.as_str() {
                    "Never" => RepoSignature::Never,
                    "Optional" => RepoSignature::Optional,
                    "Required" => RepoSignature::Required,
                    other => {
                        self.last_load_warnings.push(format!(
                            "Mirrors: custom repository '{}' signature '{other}' is not \
                             known; using 'Required'.",
                            r.name
                        ));
                        RepoSignature::Required
                    }
                },
                sign_option: r.sign_option.as_deref().map(|s| match s {
                    "TrustedOnly" => RepoSignOption::TrustedOnly,
                    // "TrustedAll" is what earlier releases saved for pacman's TrustAll.
                    "TrustAll" | "TrustedAll" => RepoSignOption::TrustAll,
                    // The strictest option: an unreadable value must not widen trust.
                    other => {
                        self.last_load_warnings.push(format!(
                            "Mirrors: custom repository '{}' sign option '{other}' is not \
                             known; using 'TrustedOnly'.",
                            r.name
                        ));
                        RepoSignOption::TrustedOnly
                    }
                }),
                // Kept as written when it is malformed, so the install gate names the problem.
                key_fingerprint: r
                    .key_fingerprint
                    .map(|k| crate::core::repos::normalize_fingerprint(&k).unwrap_or(k)),
                name: r.name,
                url: r.url,
            })
            .collect();
        // A shorter list must not leave the highlight past its end, or Delete does nothing.
        self.mirrors_custom_repo_index = 0;
        for problem in crate::core::repos::custom_repos_errors(&self.custom_repos) {
            self.last_load_warnings.push(format!("Mirrors: {problem}"));
        }
        if self.custom_repos.is_empty() {
            self.last_load_missing_sections
                .push("Mirrors: custom_repos".into());
        }
        if !self.custom_repos.is_empty() {
            self.last_load_missing_sections
                .retain(|s| s != "Mirrors: custom_repos");
        }

        // Disks
        self.load_disks_devices();
        let loaded_selected_device = cfg.disks.selected_device.clone();
        self.disks_mode_index = self.load_named_option(
            "Disks: mode",
            &cfg.disks.mode,
            &[
                "Best-effort partition layout",
                "Manual Partitioning",
                "Pre-mounted configuration",
            ],
            0,
        );
        self.pre_mounted_cache_instant = None;
        self.disks_selected_device =
            loaded_selected_device.filter(|p| self.disks_devices.iter().any(|d| &d.path == p));
        // Populate cached disk details by matching the path
        if let Some(ref sel_path) = self.disks_selected_device {
            if let Some(dev) = self.disks_devices.iter().find(|d| &d.path == sel_path) {
                self.disks_selected_device_model = Some(dev.model.clone());
                self.disks_selected_device_devtype = Some(dev.devtype.clone());
                self.disks_selected_device_size = Some(dev.size.clone());
                self.disks_selected_device_freespace = Some(dev.freespace.clone());
                self.disks_selected_device_sector_size = Some(dev.sector_size.clone());
                self.disks_selected_device_read_only = Some(dev.read_only);
            }
        } else {
            self.disks_selected_device_model = None;
            self.disks_selected_device_devtype = None;
            self.disks_selected_device_size = None;
            self.disks_selected_device_freespace = None;
            self.disks_selected_device_sector_size = None;
            self.disks_selected_device_read_only = None;
        }
        if self.disks_selected_device.is_none() {
            self.last_load_missing_sections
                .push("Disks: selected_device".into());
        }
        // Extended disk configuration
        if let Some(l) = cfg.disks.label.clone() {
            self.disks_label = Some(l);
        }
        // Pre-mounted mode partitions nothing, so the ignored value changes nothing there.
        if cfg.disks.wipe == Some(false) && self.disks_mode_index != 2 {
            self.last_load_warnings.push(
                "Disks: wipe = false ignored. Partition preservation is not supported; the \
                 selected disk will be fully erased (all partitions and data deleted)."
                    .into(),
            );
        }
        self.disks_wipe = true;
        if let Some(a) = cfg.disks.align.clone() {
            self.disks_align = Some(a);
        }
        self.btrfs_subvolume_preset = match cfg.disks.btrfs_subvolume_preset.as_deref() {
            None => 0,
            Some(preset) => self.load_named_option(
                "Disks: btrfs_subvolume_preset",
                preset,
                &["flat", "standard", "extended"],
                0,
            ),
        };
        self.auto_root_filesystem = match cfg.disks.root_filesystem.as_deref() {
            None => AutoRootFilesystem::default(),
            Some(fs) => {
                let names = AutoRootFilesystem::ALL.map(AutoRootFilesystem::name);
                let default_idx = AutoRootFilesystem::ALL
                    .iter()
                    .position(|f| *f == AutoRootFilesystem::default())
                    .unwrap_or(0);
                AutoRootFilesystem::ALL
                    [self.load_named_option("Disks: root_filesystem", fs, &names, default_idx)]
            }
        };
        self.disks_partitions = cfg
            .disks
            .partitions
            .into_iter()
            .map(|p| crate::app::DiskPartitionSpec {
                name: p.name,
                role: p.role,
                fs: p.fs,
                start: p.start,
                size: p.size,
                flags: p.flags,
                mountpoint: p.mountpoint,
                mount_options: p.mount_options,
                encrypt: p.encrypt,
            })
            .collect();
        // Safety: require the user to re-confirm partitioning on every load.
        // Ignore device selection and partitions from the config; force a fresh setup.
        self.disks_selected_device = None;
        self.disks_partitions.clear();
        self.last_load_missing_sections
            .push("Disks: reconfigure partitioning (safety)".into());

        // Disk encryption
        self.disk_encryption_type_index = self.load_named_option(
            "DiskEncryption: encryption_type",
            &cfg.disk_encryption.encryption_type,
            &["None", "LUKS"],
            0,
        );
        self.disk_encryption_selected_partition = cfg.disk_encryption.partition;
        if self.disk_encryption_selected_partition.is_none() {
            self.last_load_missing_sections
                .push("DiskEncryption: partition".into());
        } else {
            self.last_load_missing_sections
                .retain(|s| s != "DiskEncryption: partition");
        }
        // do not load plaintext password; hash in config is not converted back

        // Swap
        self.swap_enabled = cfg.swap.enabled;

        // Bootloader
        self.bootloader_index = self.load_named_option(
            "Bootloader: kind",
            &cfg.bootloader.kind,
            &["systemd-boot", "grub", "efistub", "limine"],
            0,
        );

        // System
        if cfg.system.hostname.is_empty() {
            self.last_load_missing_sections
                .push("System: hostname".into());
        } else {
            self.last_load_missing_sections
                .retain(|s| s != "System: hostname");
        }
        self.hostname_value = cfg.system.hostname;
        // Hash is optional in presets: install still requires plaintext root password in the TUI.
        self.root_password_hash = cfg.system.root_password_hash;
        self.last_load_missing_sections
            .retain(|s| s != "System: root_password_hash");
        self.ats_enabled = cfg.system.automatic_time_sync;
        if cfg.system.timezone.is_empty() {
            self.last_load_missing_sections
                .push("System: timezone".into());
        } else {
            self.last_load_missing_sections
                .retain(|s| s != "System: timezone");
        }
        self.timezone_value = cfg.system.timezone;

        // Unified Kernel Images
        self.uki_enabled = cfg.unified_kernel_images.enabled;
        self.update_unified_kernel_images_visibility();
        if self.uki_enabled && !self.is_uefi() {
            self.last_load_warnings.push(
                "Unified Kernel Images: enabled = true has no effect. UKI applies to UEFI \
                 firmware only, and this machine boots in BIOS mode."
                    .into(),
            );
        }

        // Kernels
        self.selected_kernels = cfg.kernels.selected.into_iter().collect();
        if self.selected_kernels.is_empty() {
            self.last_load_missing_sections
                .push("Kernels: selected".into());
        } else {
            self.last_load_missing_sections
                .retain(|s| s != "Kernels: selected");
        }

        // Audio
        self.audio_index = self.load_named_option(
            "Audio: kind",
            &cfg.audio.kind,
            &["None", "pipewire", "pulseaudio"],
            1,
        );

        // Experience
        self.experience_mode_index = self.load_named_option(
            "Experience: mode",
            &cfg.experience.mode,
            &["Desktop", "Minimal", "Server", "Xorg"],
            0,
        );
        self.selected_desktop_envs = cfg.experience.desktop_envs.into_iter().collect();
        self.selected_server_types = cfg.experience.server_types.into_iter().collect();
        self.selected_xorg_types = cfg.experience.xorg_types.into_iter().collect();
        self.selected_env_packages = cfg
            .experience
            .desktop_env_packages
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect();
        self.selected_server_packages = cfg
            .experience
            .server_packages
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect();
        self.selected_xorg_packages = cfg
            .experience
            .xorg_packages
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect();
        self.selected_login_manager = cfg.experience.login_manager;
        self.login_manager_user_set = cfg.experience.login_manager_user_set;
        self.selected_graphic_drivers = if self.experience_mode_index == 1 {
            // Minimal mode: do not load any graphics drivers from config
            std::collections::BTreeSet::new()
        } else {
            cfg.experience.graphic_drivers.into_iter().collect()
        };

        // Users
        self.users = cfg
            .users
            .into_iter()
            .map(|u| UserAccount {
                username: u.username,
                password: String::new(), // do not load plaintext
                password_hash: if u.password_hash.is_empty() {
                    None
                } else {
                    Some(u.password_hash)
                },
                is_sudo: u.is_sudo,
            })
            .collect();
        if self.users.is_empty() {
            self.last_load_missing_sections.push("Users: list".into());
        }

        // Network
        self.network_mode_index = self.load_named_option(
            "Network: mode",
            &cfg.network.mode,
            &["CopyISO", "Manual", "NetworkManager"],
            2,
        );
        // The interface list is replaced, never merged with an earlier load's.
        self.network_configs.clear();
        for iface in cfg.network.interfaces {
            let mode = match iface.mode.as_str() {
                "DHCP" => NetworkConfigMode::Dhcp,
                "Static" => NetworkConfigMode::Static,
                other => {
                    self.last_load_warnings.push(format!(
                        "Network: interface '{}' mode '{other}' is not known; skipped.",
                        iface.name
                    ));
                    continue;
                }
            };
            let dns = iface.dns.join(",");
            self.network_configs.push(NetworkInterfaceConfig {
                interface: iface.name,
                mode,
                ip_cidr: iface.address.filter(|a| !a.is_empty()),
                gateway: iface.gateway.filter(|g| !g.is_empty()),
                dns: (!dns.is_empty()).then_some(dns),
            });
        }
        if self.network_mode_index == 1 {
            if self.network_configs.is_empty() {
                self.last_load_missing_sections
                    .push("Network: interfaces".into());
            } else if let Some(e) =
                crate::core::network_input::manual_configs_error(&self.network_configs)
            {
                self.last_load_warnings.push(e);
            }
        }

        // Additional packages
        self.additional_packages = cfg
            .additional_packages
            .into_iter()
            .map(|p| AdditionalPackage {
                name: p.name,
                repo: p.repo,
                version: p.version,
                description: p.description,
            })
            .collect();

        // Final summary
        self.debug_log(&format!(
            "load_config: summary regions={} repos={} custom_servers={} custom_repos={} users={} addpkgs={} missing_sections={}",
            self.mirrors_regions_selected.len(),
            self.optional_repos.len(),
            self.mirrors_custom_servers.len(),
            self.custom_repos.len(),
            self.users.len(),
            self.additional_packages.len(),
            self.last_load_missing_sections.len()
        ));
        if !self.last_load_missing_sections.is_empty() {
            self.debug_log(&format!(
                "load_config: missing sections -> [{}]",
                self.last_load_missing_sections.join(", ")
            ));
        }
        for warning in self.last_load_warnings.clone() {
            self.debug_log(&format!("load_config: warning -> {warning}"));
        }

        Ok(())
    }
}

/// The country name of a `reflector --list-countries` row such as
/// `United States          US   186`: the text before the column gap. A bare name is
/// returned unchanged.
pub(crate) fn region_country(row: &str) -> &str {
    row.split("  ").next().unwrap_or(row).trim()
}

fn default_index(options: &[String], is_default: impl Fn(&str) -> bool) -> usize {
    options.iter().position(|o| is_default(o)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use crate::core::storage::AutoRootFilesystem;

    /// A dry-run state with fixed option lists, so loads do not depend on the host's
    /// keymaps, locale.gen or reflector.
    fn state_with_fixed_options() -> AppState {
        let mut app = AppState::new(true);
        app.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        app.keyboard_layout_options = vec!["de".into(), "us".into()];
        app.locale_language_options = vec!["de_DE.UTF-8".into(), "en_US.UTF-8".into()];
        app.locale_encoding_options = vec!["ISO-8859-1".into(), "UTF-8".into()];
        app.locales_loaded = true;
        app.keyboard_layout_index = 1;
        app.locale_language_index = 1;
        app.locale_encoding_index = 1;
        app.mirrors_regions_options = vec![
            "Germany                DE   120".into(),
            "United States          US   186".into(),
        ];
        app.mirrors_loaded = true;
        app
    }

    fn load(app: &mut AppState, text: &str) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("archinstall-rs.config.toml");
        std::fs::write(&path, text).expect("write config");
        app.load_config_from_path(&path).expect("load config");
    }

    const FULL: &str = r#"
[locales]
keyboard_layout = "de"
locale_language = "de_DE.UTF-8"
locale_encoding = "ISO-8859-1"

[mirrors]
regions = ["Germany                DE   99"]
optional_repos = ["AUR"]
aur_helper = "paru"

[disks]
mode = "Manual Partitioning"
root_filesystem = "xfs"

[disk_encryption]
encryption_type = "LUKS"

[bootloader]
kind = "grub"

[audio]
kind = "pulseaudio"

[experience]
mode = "Server"

[network]
mode = "CopyISO"
"#;

    const UNKNOWN: &str = r#"
[locales]
keyboard_layout = "dvorak-xx"
locale_language = "xx_XX.UTF-8"
locale_encoding = "UTF-8"

[mirrors]
regions = ["Atlantis"]
optional_repos = ["community"]

[disks]
mode = "Whole disk"
root_filesystem = "zfs"

[disk_encryption]
encryption_type = "VeraCrypt"

[bootloader]
kind = "refind"

[audio]
kind = "jack"

[experience]
mode = "Kiosk"

[network]
mode = "iwd"
"#;

    #[test]
    fn a_second_load_keeps_nothing_from_the_first() {
        let mut app = state_with_fixed_options();
        load(&mut app, FULL);
        assert!(
            app.last_load_warnings.is_empty(),
            "{:?}",
            app.last_load_warnings
        );
        assert_eq!(app.keyboard_layout_index, 0);
        assert_eq!(app.locale_language_index, 0);
        assert_eq!(app.locale_encoding_index, 0);
        assert_eq!(
            app.mirrors_regions_selected
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [0]
        );
        assert!(app.aur_selected());
        assert_eq!(app.aur_helper_index, Some(1));
        assert_eq!(app.disks_mode_index, 1);
        assert_eq!(app.auto_root_filesystem, AutoRootFilesystem::Xfs);
        assert_eq!(app.disk_encryption_type_index, 1);
        assert_eq!(app.bootloader_index, 1);
        assert_eq!(app.audio_index, 2);
        assert_eq!(app.experience_mode_index, 2);
        assert_eq!(app.network_mode_index, 0);

        load(&mut app, UNKNOWN);
        let fresh = state_with_fixed_options();
        assert_eq!(app.keyboard_layout_index, 1, "keymap falls back to us");
        assert_eq!(
            app.locale_language_index, 1,
            "language falls back to en_US.UTF-8"
        );
        assert_eq!(app.locale_encoding_index, 1);
        assert!(app.mirrors_regions_selected.is_empty());
        assert!(app.optional_repos.is_empty());
        assert!(!app.aur_selected(), "AUR came only from the first file");
        assert_eq!(app.aur_helper_index, None);
        assert_eq!(app.disks_mode_index, fresh.disks_mode_index);
        assert_eq!(app.auto_root_filesystem, fresh.auto_root_filesystem);
        assert_eq!(
            app.disk_encryption_type_index,
            fresh.disk_encryption_type_index
        );
        assert_eq!(app.bootloader_index, fresh.bootloader_index);
        assert_eq!(app.audio_index, fresh.audio_index);
        assert_eq!(app.experience_mode_index, fresh.experience_mode_index);
        assert_eq!(app.network_mode_index, fresh.network_mode_index);
        for needle in [
            "Locales: keyboard_layout 'dvorak-xx'",
            "Locales: locale_language 'xx_XX.UTF-8'",
            "region 'Atlantis'",
            "optional repository 'community'",
            "Disks: mode 'Whole disk'",
            "Disks: root_filesystem 'zfs' is not known; using 'btrfs'",
            "DiskEncryption: encryption_type 'VeraCrypt'",
            "Bootloader: kind 'refind'",
            "Audio: kind 'jack'",
            "Experience: mode 'Kiosk'",
            "Network: mode 'iwd'",
        ] {
            assert!(
                app.last_load_warnings.iter().any(|w| w.contains(needle)),
                "no warning for {needle}: {:?}",
                app.last_load_warnings
            );
        }
    }

    #[test]
    fn empty_modes_are_reported_missing_and_use_the_session_defaults() {
        let mut app = state_with_fixed_options();
        load(&mut app, FULL);
        load(
            &mut app,
            "[disks]\nmode = \"\"\n[bootloader]\nkind = \"\"\n[disk_encryption]\nencryption_type = \"\"\n",
        );
        let fresh = state_with_fixed_options();
        assert_eq!(app.disks_mode_index, fresh.disks_mode_index);
        assert_eq!(app.bootloader_index, fresh.bootloader_index);
        assert_eq!(
            app.disk_encryption_type_index,
            fresh.disk_encryption_type_index
        );
        for section in [
            "Disks: mode",
            "Bootloader: kind",
            "DiskEncryption: encryption_type",
        ] {
            assert!(
                app.last_load_missing_sections.iter().any(|s| s == section),
                "{section} not reported: {:?}",
                app.last_load_missing_sections
            );
        }
    }

    #[test]
    fn manual_interfaces_round_trip_and_replace_earlier_ones() {
        use crate::app::{NetworkConfigMode, NetworkInterfaceConfig};
        let mut app = state_with_fixed_options();
        app.network_mode_index = 1;
        app.network_configs = vec![
            NetworkInterfaceConfig {
                interface: "ens3".into(),
                mode: NetworkConfigMode::Static,
                ip_cidr: Some("10.0.2.15/24".into()),
                gateway: Some("10.0.2.2".into()),
                dns: Some("10.0.2.3,1.0.0.1".into()),
            },
            NetworkInterfaceConfig {
                interface: "ens4".into(),
                mode: NetworkConfigMode::Dhcp,
                ip_cidr: None,
                gateway: None,
                dns: None,
            },
        ];
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("archinstall-rs.config.toml");
        app.save_config_to(&path).expect("save");

        let mut loaded = state_with_fixed_options();
        loaded.network_configs.push(NetworkInterfaceConfig {
            interface: "stale0".into(),
            mode: NetworkConfigMode::Dhcp,
            ip_cidr: None,
            gateway: None,
            dns: None,
        });
        loaded.load_config_from_path(&path).expect("load");
        assert!(
            loaded.last_load_warnings.is_empty(),
            "{:?}",
            loaded.last_load_warnings
        );
        assert_eq!(loaded.network_mode_index, 1);
        let summary: Vec<_> = loaded
            .network_configs
            .iter()
            .map(|c| {
                (
                    c.interface.as_str(),
                    matches!(c.mode, NetworkConfigMode::Static),
                    c.ip_cidr.as_deref(),
                    c.gateway.as_deref(),
                    c.dns.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "ens3",
                    true,
                    Some("10.0.2.15/24"),
                    Some("10.0.2.2"),
                    Some("10.0.2.3,1.0.0.1")
                ),
                ("ens4", false, None, None, None),
            ]
        );

        load(&mut loaded, "[network]\nmode = \"Manual\"\n");
        assert!(loaded.network_configs.is_empty());
        assert!(
            loaded
                .last_load_missing_sections
                .iter()
                .any(|s| s == "Network: interfaces")
        );
        load(
            &mut loaded,
            "[network]\nmode = \"Manual\"\n[[network.interfaces]]\nname = \"../x\"\nmode = \"DHCP\"\n",
        );
        assert!(
            loaded
                .last_load_warnings
                .iter()
                .any(|w| w.contains("interface name")),
            "{:?}",
            loaded.last_load_warnings
        );
    }

    #[test]
    fn regions_are_saved_by_country_and_found_whatever_the_mirror_count() {
        let mut app = state_with_fixed_options();
        load(
            &mut app,
            "[mirrors]\nregions = [\"United States\", \"Germany   DE   7\"]\n",
        );
        assert!(
            app.last_load_warnings.is_empty(),
            "{:?}",
            app.last_load_warnings
        );
        let mut selected: Vec<_> = app.mirrors_regions_selected.iter().copied().collect();
        selected.sort();
        assert_eq!(selected, [0, 1]);

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("archinstall-rs.config.toml");
        app.save_config_to(&path).expect("save");
        let saved: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
        let mut regions: Vec<_> = saved["mirrors"]["regions"]
            .as_array()
            .expect("regions")
            .iter()
            .map(|v| v.as_str().expect("string"))
            .collect();
        regions.sort();
        assert_eq!(regions, ["Germany", "United States"]);
    }

    #[test]
    fn save_reports_a_write_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir
            .path()
            .join("missing-dir")
            .join("archinstall-rs.config.toml");
        let err = AppState::new(true)
            .save_config_to(&path)
            .expect_err("writing into a missing directory must fail");
        assert!(err.contains(&path.display().to_string()), "{err}");
    }

    #[test]
    fn save_replaces_the_file_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("archinstall-rs.config.toml");
        std::fs::write(&path, "old").expect("seed");
        AppState::new(true).save_config_to(&path).expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("[bootloader]"), "{text}");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("list")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(
            names,
            vec![std::ffi::OsString::from("archinstall-rs.config.toml")]
        );
    }

    fn load_toml(text: &str) -> (AppState, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("archinstall-rs.config.toml");
        std::fs::write(&path, text).expect("write config");
        let mut state = AppState::new(true);
        let msg = state.load_config_and_message(&path);
        (state, msg)
    }

    #[test]
    fn wipe_false_is_normalised_with_a_warning() {
        for (mode, index) in [
            ("Best-effort partition layout", 0),
            ("Manual Partitioning", 1),
        ] {
            let (state, msg) = load_toml(&format!("[disks]\nmode = \"{mode}\"\nwipe = false\n"));
            assert!(msg.starts_with("Configuration loaded"), "{msg}");
            assert_eq!(state.disks_mode_index, index, "{mode}");
            assert!(state.disks_wipe, "wipe=false must be normalised to true");
            assert!(
                msg.contains("preservation is not supported") && msg.contains("fully erased"),
                "load message must warn that the disk is erased in {mode}: {msg}"
            );
        }
    }

    #[test]
    fn wipe_false_in_pre_mounted_mode_does_not_claim_an_erase() {
        let (state, msg) =
            load_toml("[disks]\nmode = \"Pre-mounted configuration\"\nwipe = false\n");
        assert_eq!(state.disks_mode_index, 2);
        assert!(state.disks_wipe);
        assert!(!msg.contains("erased"), "{msg}");
    }

    #[test]
    fn wipe_true_or_absent_loads_without_wipe_warning() {
        for text in [
            "[disks]\nmode = \"Manual Partitioning\"\nwipe = true\n",
            "[disks]\nmode = \"Manual Partitioning\"\n",
        ] {
            let (state, msg) = load_toml(text);
            assert_eq!(state.disks_mode_index, 1);
            assert!(state.disks_wipe);
            assert!(!msg.contains("preservation is not supported"), "{msg}");
        }
    }

    #[test]
    fn saved_config_keeps_writing_wipe_true() {
        let mut state = AppState::new(true);
        state.disks_wipe = false;
        let text = toml::to_string(&state.build_config()).expect("serialize");
        assert!(text.contains("wipe = true"), "{text}");
    }

    #[test]
    fn auto_root_filesystem_round_trips_and_old_files_load_as_btrfs() {
        for fs in AutoRootFilesystem::ALL {
            let mut app = state_with_fixed_options();
            app.auto_root_filesystem = fs;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("archinstall-rs.config.toml");
            app.save_config_to(&path).expect("save");
            let text = std::fs::read_to_string(&path).expect("read");
            assert!(
                text.contains(&format!("root_filesystem = \"{}\"", fs.name())),
                "{text}"
            );

            let mut loaded = state_with_fixed_options();
            loaded.auto_root_filesystem = AutoRootFilesystem::Xfs;
            loaded.load_config_from_path(&path).expect("load");
            assert_eq!(loaded.auto_root_filesystem, fs);
            assert!(
                loaded.last_load_warnings.is_empty(),
                "{:?}",
                loaded.last_load_warnings
            );
        }

        // A file from before the key existed: the layout those releases built, no warning and
        // nothing reported missing.
        let mut app = state_with_fixed_options();
        app.auto_root_filesystem = AutoRootFilesystem::Ext4;
        load(
            &mut app,
            "[disks]\nmode = \"Best-effort partition layout\"\nbtrfs_subvolume_preset = \"standard\"\n",
        );
        assert_eq!(app.auto_root_filesystem, AutoRootFilesystem::Btrfs);
        assert_eq!(app.btrfs_subvolume_preset, 1);
        assert!(
            app.last_load_warnings.is_empty(),
            "{:?}",
            app.last_load_warnings
        );
        assert!(
            !app.last_load_missing_sections
                .iter()
                .any(|s| s.contains("root_filesystem")),
            "{:?}",
            app.last_load_missing_sections
        );
    }

    const SIGNED_REPO_WITHOUT_KEY: &str = r#"
[mirrors]
optional_repos = ["multilib"]

[[mirrors.custom_repos]]
name = "vendor"
url = "https://vendor.example/$repo/$arch"
signature = "Required"
sign_option = "TrustedAll"
"#;

    #[test]
    fn a_config_from_an_earlier_release_loads_and_the_missing_key_is_reported() {
        let mut app = state_with_fixed_options();
        app.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        load(&mut app, SIGNED_REPO_WITHOUT_KEY);
        let repo = &app.custom_repos[0];
        assert_eq!(
            repo.sign_option,
            Some(crate::core::types::RepoSignOption::TrustAll)
        );
        assert_eq!(repo.key_fingerprint, None);
        assert!(
            !app.last_load_warnings
                .iter()
                .any(|w| w.contains("sign option")),
            "TrustedAll is an accepted alias: {:?}",
            app.last_load_warnings
        );
        assert!(
            app.last_load_warnings
                .iter()
                .any(|w| w.starts_with("Mirrors: ") && w.contains("vendor")),
            "{:?}",
            app.last_load_warnings
        );
        let gate = app.repository_errors();
        assert_eq!(gate.len(), 1, "{gate:?}");
        assert!(
            gate[0].contains("add it again with its key fingerprint")
                && gate[0].contains("key_fingerprint"),
            "the error names both fixes: {}",
            gate[0]
        );
    }

    #[test]
    fn custom_repositories_save_pacman_keywords_and_the_fingerprint() {
        let mut app = state_with_fixed_options();
        app.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        load(&mut app, SIGNED_REPO_WITHOUT_KEY);
        app.custom_repos[0].key_fingerprint =
            Some("0123456789ABCDEF0123456789ABCDEF01234567".into());
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("archinstall-rs.config.toml");
        app.save_config_to(&path).expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("sign_option = \"TrustAll\""), "{text}");
        assert!(!text.contains("TrustedAll"), "{text}");
        assert!(
            text.contains("key_fingerprint = \"0123456789ABCDEF0123456789ABCDEF01234567\""),
            "{text}"
        );

        let mut again = state_with_fixed_options();
        again.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        load(&mut again, &text);
        assert!(
            again.last_load_warnings.is_empty(),
            "{:?}",
            again.last_load_warnings
        );
        assert!(again.repository_errors().is_empty());
    }

    #[test]
    fn a_fingerprint_with_spaces_is_normalised_on_load() {
        let mut app = state_with_fixed_options();
        app.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        let text = SIGNED_REPO_WITHOUT_KEY.replace(
            "sign_option = \"TrustedAll\"",
            "key_fingerprint = \"0123 4567 89ab cdef 0123 4567 89ab cdef 0123 4567\"",
        );
        load(&mut app, &text);
        assert_eq!(
            app.custom_repos[0].key_fingerprint.as_deref(),
            Some("0123456789ABCDEF0123456789ABCDEF01234567")
        );
        assert!(app.repository_errors().is_empty());
    }

    #[test]
    fn an_unknown_sign_option_loads_as_the_strictest_one() {
        let mut app = state_with_fixed_options();
        let text = SIGNED_REPO_WITHOUT_KEY.replace("\"TrustedAll\"", "\"TrustEverything\"");
        load(&mut app, &text);
        assert_eq!(
            app.custom_repos[0].sign_option,
            Some(crate::core::types::RepoSignOption::TrustedOnly)
        );
        assert!(
            app.last_load_warnings
                .iter()
                .any(|w| w.contains("TrustEverything") && w.contains("using 'TrustedOnly'")),
            "{:?}",
            app.last_load_warnings
        );
    }

    #[test]
    fn loading_fewer_custom_repositories_resets_the_highlight() {
        let mut app = state_with_fixed_options();
        for name in ["a", "b", "c"] {
            app.custom_repos.push(crate::core::types::CustomRepo {
                name: name.into(),
                url: "https://repo.example.org/x".into(),
                signature: crate::core::types::RepoSignature::Never,
                sign_option: None,
                key_fingerprint: None,
            });
        }
        app.mirrors_custom_repo_index = 2;
        load(&mut app, SIGNED_REPO_WITHOUT_KEY);
        assert_eq!(app.custom_repos.len(), 1);
        assert_eq!(app.mirrors_custom_repo_index, 0);
        app.remove_selected_custom_repo();
        assert!(app.custom_repos.is_empty(), "the first Delete removes it");
    }

    #[test]
    fn an_aur_helper_selects_aur_and_the_next_save_lists_it() {
        let mut app = state_with_fixed_options();
        load(
            &mut app,
            "[mirrors]\noptional_repos = [\"multilib\"]\naur_helper = \"yay\"\n",
        );
        assert!(app.aur_selected());
        assert_eq!(app.optional_repo_names(), ["multilib", "AUR"]);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("archinstall-rs.config.toml");
        app.save_config_to(&path).expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(
            text.contains("optional_repos = [\n    \"multilib\",\n    \"AUR\",\n]")
                || text.contains("optional_repos = [\"multilib\", \"AUR\"]"),
            "{text}"
        );
    }
}
