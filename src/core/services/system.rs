use crate::core::state::AppState;
use std::collections::BTreeSet;

#[derive(Clone, Debug)]
pub struct SystemPlan {
    pub commands: Vec<String>,
}

impl SystemPlan {
    pub fn new(commands: Vec<String>) -> Self {
        Self { commands }
    }
}

pub struct SystemService;

impl SystemService {
    pub fn build_pre_install_plan(state: &AppState) -> SystemPlan {
        let mut cmds: Vec<String> = Vec::new();
        // Ensure pacman.conf exists in target
        cmds.push(
            "test -f /mnt/etc/pacman.conf || install -Dm644 /etc/pacman.conf /mnt/etc/pacman.conf"
                .into(),
        );

        // Optional repos from UI state
        let enable_multilib = state.optional_repos_selected.contains(&0); // index 0 used earlier
        let enable_testing = state.optional_repos_selected.contains(&1); // index 1 used earlier
        let _enable_aur = state
            .optional_repos_options
            .iter()
            .position(|s| s == "AUR")
            .map(|idx| state.optional_repos_selected.contains(&idx))
            .unwrap_or(false);

        if enable_multilib {
            // Uncomment [multilib] block
            cmds.push(
                r"sed -i '/^#\s*\[multilib\]/,/^#\s*Include/s/^#\s*//' /mnt/etc/pacman.conf".into(),
            );
        }
        if enable_testing {
            // Uncomment [testing] and [community-testing] if present
            cmds.push(
                r"sed -i '/^#\s*\[testing\]/,/^#\s*Include/s/^#\s*//' /mnt/etc/pacman.conf".into(),
            );
            cmds.push(r"sed -i '/^#\s*\[community-testing\]/,/^#\s*Include/s/^#\s*//' /mnt/etc/pacman.conf".into());
        }

        // Append any custom repositories specified by the user
        if !state.custom_repos.is_empty() {
            // Ensure final newline
            cmds.push("printf '\n' >> /mnt/etc/pacman.conf".into());
            for repo in state.custom_repos.iter() {
                let name_safe = repo.name.replace('\n', " ").replace('\'', "'\\''");
                let url_safe = repo.url.replace('\n', " ").replace('\'', "'\\''");
                cmds.push(format!(
                    "printf '%s\\n' '[{name_safe}]' >> /mnt/etc/pacman.conf"
                ));
                cmds.push(format!(
                    "printf '%s\\n' 'Server = {url_safe}' >> /mnt/etc/pacman.conf"
                ));
                match repo.signature {
                    crate::app::RepoSignature::Never => {
                        cmds.push(
                            "printf '%s\\n' 'SigLevel = Never' >> /mnt/etc/pacman.conf".into(),
                        );
                    }
                    crate::app::RepoSignature::Optional => {
                        // Default optional; include sign option if provided
                        if let Some(opt) = repo.sign_option {
                            match opt {
                                crate::app::RepoSignOption::TrustedOnly => cmds.push("printf '%s\\n' 'SigLevel = PackageRequired DatabaseOptional TrustedOnly' >> /mnt/etc/pacman.conf".into()),
                                crate::app::RepoSignOption::TrustedAll => cmds.push("printf '%s\\n' 'SigLevel = PackageRequired DatabaseOptional TrustedAll' >> /mnt/etc/pacman.conf".into()),
                            }
                        } else {
                            cmds.push("printf '%s\\n' 'SigLevel = PackageRequired DatabaseOptional' >> /mnt/etc/pacman.conf".into());
                        }
                    }
                    crate::app::RepoSignature::Required => {
                        if let Some(opt) = repo.sign_option {
                            match opt {
                                crate::app::RepoSignOption::TrustedOnly => cmds.push("printf '%s\\n' 'SigLevel = Required TrustedOnly' >> /mnt/etc/pacman.conf".into()),
                                crate::app::RepoSignOption::TrustedAll => cmds.push("printf '%s\\n' 'SigLevel = Required TrustedAll' >> /mnt/etc/pacman.conf".into()),
                            }
                        } else {
                            cmds.push(
                                "printf '%s\\n' 'SigLevel = Required' >> /mnt/etc/pacman.conf"
                                    .into(),
                            );
                        }
                    }
                }
                // Add a blank line after each repo block
                cmds.push("printf '\n' >> /mnt/etc/pacman.conf".into());
            }
        }

        // Debug summary
        state.debug_log(&format!(
            "system: pre-install multilib={} testing={} custom_repos={}",
            enable_multilib,
            enable_testing,
            state.custom_repos.len()
        ));

        SystemPlan::new(cmds)
    }

    /// Every package pacstrap installs, from the selections in `state`.
    ///
    /// The install gate checks these names before anything runs, because they are joined
    /// into the pacstrap command line.
    pub fn pacstrap_packages(state: &AppState) -> BTreeSet<String> {
        let mut package_set: BTreeSet<String> = BTreeSet::new();

        // Essentials
        for p in [
            "base",
            "linux-firmware",
            "base-devel",
            "sudo",
            "pam",
            "curl",
            "git",
            "man-db",
            "man-pages",
            "xdg-user-dirs",
        ] {
            package_set.insert(p.into());
        }

        // Kernels
        for k in state.selected_kernels.iter() {
            package_set.insert(k.clone());
        }

        // Bootloader and EFI tools
        if state.is_uefi() {
            package_set.insert("efibootmgr".into());
        }
        match state.bootloader_index {
            1 => {
                package_set.insert("grub".into());
            }
            3 => {
                package_set.insert("limine".into());
            }
            _ => {}
        }
        if state.uki_enabled && state.bootloader_index != 1 {
            package_set.insert("systemd-ukify".into());
        }

        // Network stack
        if state.network_mode_index == 2 {
            package_set.insert("networkmanager".into());
        }

        // Audio
        match state.audio_index {
            1 => {
                package_set.insert("pipewire".into());
                package_set.insert("pipewire-pulse".into());
                package_set.insert("wireplumber".into());
            }
            2 => {
                package_set.insert("pulseaudio".into());
                package_set.insert("pulseaudio-alsa".into());
            }
            _ => {}
        }

        let profile = state.active_profile();
        package_set.extend(profile.packages());

        // CPU microcode (detect via /proc/cpuinfo)
        // Prefer exact vendor markers when available; fall back to substring match
        if let Ok(cpuinfo) = std::fs::read_to_string("/proc/cpuinfo") {
            let lower = cpuinfo.to_lowercase();
            let is_intel = cpuinfo.contains("GenuineIntel") || lower.contains("intel");
            let is_amd = cpuinfo.contains("AuthenticAMD") || lower.contains("amd");
            if is_intel {
                package_set.insert("intel-ucode".into());
            } else if is_amd {
                package_set.insert("amd-ucode".into());
            }
        }

        // User Additional Packages
        for ap in state.additional_packages.iter() {
            package_set.insert(ap.name.clone());
        }

        package_set
    }

    pub fn build_pacstrap_plan(state: &AppState) -> SystemPlan {
        let mut cmds: Vec<String> = Vec::new();
        // TODO(v0.3.0+): Add AUR helper support.
        // Update DB to use new mirrors (force refresh)
        cmds.push("pacman -Syy --noconfirm --noprogressbar --color never".into());

        let package_set = Self::pacstrap_packages(state);
        let profile = state.active_profile();
        let mut missing: Vec<String> = Vec::new();

        // Convert to vec for validation
        let packages: Vec<String> = package_set.into_iter().collect();
        let packages_len = packages.len();

        if state.dry_run {
            // Validate packages in dry-run to show accurate preview and missing ones
            let mut final_pkgs: Vec<String> = Vec::new();
            for p in packages {
                if let Some((_repo, name, _ver, _desc)) = state.validate_package(&p) {
                    final_pkgs.push(name);
                } else {
                    missing.push(p);
                }
            }

            if !missing.is_empty() {
                let mut echo = String::from("echo 'Missing packages (skipped):");
                for m in &missing {
                    echo.push(' ');
                    echo.push('"');
                    echo.push_str(m);
                    echo.push('"');
                }
                echo.push('\'');
                cmds.push(echo);
            }

            if !final_pkgs.is_empty() {
                let joined = final_pkgs.join(" ");
                // Retry pacstrap up to 2 times on transient fetch errors using different mirrors
                // Apply PACMAN flags inline (safe under `script`) to suppress progress bar output
                cmds.push(format!(
                    "PACMAN=\"pacman --noconfirm --noprogressbar --color never\" pacstrap -K /mnt {joined} || (pacman -Syy --noconfirm --noprogressbar --color never && PACMAN=\"pacman --noconfirm --noprogressbar --color never\" pacstrap -K /mnt {joined} )"
                ));
            }
        } else {
            // In non-dry-run mode, skip pre-validation to reduce TUI lag; let pacstrap handle errors
            if !packages.is_empty() {
                let joined = packages.join(" ");
                // Apply PACMAN flags inline (safe under `script`) to suppress progress bar output
                cmds.push(format!(
                    "PACMAN=\"pacman --noconfirm --noprogressbar --color never\" pacstrap -K /mnt {joined} || (pacman -Syy --noconfirm --noprogressbar --color never && PACMAN=\"pacman --noconfirm --noprogressbar --color never\" pacstrap -K /mnt {joined} )"
                ));
            }
        }

        // Debug summary
        state.debug_log(&format!(
            "system: pacstrap packages={} missing={} uefi={} bootloader_index={} uki={} nm={} audio={} desktops={} servers={} xorg={} drivers={} addpkgs={}",
            packages_len,
            missing.len(),
            state.is_uefi(),
            state.bootloader_index,
            state.uki_enabled && state.bootloader_index != 1,
            state.network_mode_index == 2,
            state.audio_index,
            profile.desktop_envs.len(),
            profile.server_types.len(),
            profile.xorg_types.len(),
            profile.graphic_drivers.len(),
            state.additional_packages.len()
        ));

        SystemPlan::new(cmds)
    }
}
