use crate::common::install_cmd::InstallCmd;
use crate::core::repos::{self, PackageLookup};
use crate::core::state::AppState;
use std::collections::BTreeSet;

/// `s` as one single-quoted shell word.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Normalised fingerprints of the custom repositories whose signatures pacman checks. The
/// install gate refuses a signed repository without a valid fingerprint, so none is skipped
/// on a gated install.
fn signed_repo_keys(state: &AppState) -> Vec<String> {
    let mut keys: Vec<String> = state
        .custom_repos
        .iter()
        .filter(|r| repos::needs_key(r.signature))
        .filter_map(|r| repos::normalize_fingerprint(r.key_fingerprint.as_deref()?).ok())
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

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

/// The live keyring's directory, and the target's as the live system sees it.
const LIVE_GNUPG: &str = "/etc/pacman.d/gnupg";
const TARGET_GNUPG: &str = "/mnt/etc/pacman.d/gnupg";

impl SystemService {
    /// Writes the effective pacman.conf (see [`crate::core::repos`]) to its private live path
    /// and imports the keys of signed custom repositories into the live keyring, so the
    /// database refresh and pacstrap that follow can verify them.
    ///
    /// The target's `/etc/pacman.conf` is not touched here: pacstrap installs pacman's own
    /// copy, and [`Self::build_pacstrap_plan`] replaces it afterwards. Creating it earlier
    /// would make pacman leave its version as `pacman.conf.pacnew`.
    ///
    /// The file is written by one shell step whose install-log line is only a short label:
    /// the whole configuration would fill the log pane (the debug log keeps the full step).
    pub fn build_pre_install_plan(state: &AppState) -> Vec<InstallCmd> {
        let mut cmds: Vec<InstallCmd> = Vec::new();
        if state.host_pacman_conf_is_builtin() {
            cmds.push(InstallCmd::shell(format!(
                "echo {}",
                sh_quote(
                    "Dry run: this host has no /etc/pacman.conf, so the preview uses a built-in \
                     stock configuration (core, extra, multilib commented out). A live install \
                     refuses to start without the live system's file."
                )
            )));
        }
        match state.effective_pacman_conf() {
            Ok(conf) => {
                cmds.push(InstallCmd::labeled(
                    format!(
                        "write {} ({} lines)",
                        repos::EFFECTIVE_PACMAN_CONF,
                        conf.lines().count()
                    ),
                    format!(
                        "install -d -m 0700 {dir} && printf '%s' {body} > {path}.tmp && chmod 0600 {path}.tmp && mv -f {path}.tmp {path}",
                        dir = repos::EFFECTIVE_PACMAN_CONF_DIR,
                        body = sh_quote(&conf),
                        path = repos::EFFECTIVE_PACMAN_CONF,
                    ),
                ));
            }
            // The install gate refuses this case; the step fails instead of using another file.
            Err(e) => cmds.push(InstallCmd::shell(format!(
                "echo {} >&2; exit 1",
                sh_quote(&e)
            ))),
        }
        let keys = signed_repo_keys(state);
        for fpr in &keys {
            cmds.push(InstallCmd::shell(format!(
                "pacman-key --recv-keys {fpr} && pacman-key --lsign-key {fpr}"
            )));
        }
        if !keys.is_empty() {
            // gpg keys an agent socket by the hash of its homedir path, under /run/user/0 in
            // the live root's login session. A chroot that saw that directory would hash its
            // own /etc/pacman.d/gnupg to the same socket and talk to this agent, which holds
            // the live keyring's secret key. pacstrap and arch-chroot bind /run without its
            // submounts today, and the target's keys are imported from the live side with
            // --gpgdir, so this is not known to happen; nothing on the live side needs the
            // agent again, so stopping it removes the case outright.
            cmds.push(InstallCmd::shell(format!(
                "gpgconf --homedir {LIVE_GNUPG} --kill all"
            )));
        }

        state.debug_log(&format!(
            "system: pre-install optional_repos=[{}] custom_repos={} keys={}",
            state.optional_repo_names().join(","),
            state.custom_repos.len(),
            signed_repo_keys(state).len()
        ));

        cmds
    }

    /// Every package pacstrap installs from the selections in `state`. `build_pacstrap_plan`
    /// adds the storage plan's filesystem tools, which are fixed names.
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
        if state.uki_applies() {
            package_set.insert("systemd-ukify".into());
        }

        // Network stack
        if state.network_mode_index == 2 {
            package_set.insert("networkmanager".into());
        }
        if crate::core::services::network::NetworkService::copies_wifi(state) {
            package_set.insert("iwd".into());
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

    pub fn build_pacstrap_plan(
        state: &AppState,
        storage_plan: &crate::core::storage::StoragePlan,
    ) -> SystemPlan {
        let mut cmds: Vec<String> = Vec::new();
        let conf = repos::EFFECTIVE_PACMAN_CONF;
        let refresh =
            format!("pacman --config {conf} -Syy --noconfirm --noprogressbar --color never");
        cmds.push(refresh.clone());

        let mut package_set = Self::pacstrap_packages(state);
        package_set.extend(
            storage_plan
                .filesystem_tools_packages()
                .into_iter()
                .map(String::from),
        );
        let profile = state.active_profile();
        let packages: Vec<String> = package_set.into_iter().collect();
        let packages_len = packages.len();
        // A dry run previews exactly what a live install runs. Names the effective
        // configuration cannot resolve on this live system are reported, not dropped.
        let (missing, unverified): (Vec<String>, Vec<String>) = if state.dry_run {
            let names: Vec<&str> = packages.iter().map(String::as_str).collect();
            let found = state.lookup_packages(&names);
            let pick = |want: fn(&PackageLookup) -> bool| {
                packages
                    .iter()
                    .zip(&found)
                    .filter(|(_, r)| want(r))
                    .map(|(p, _)| p.clone())
                    .collect::<Vec<_>>()
            };
            (
                pick(|r| matches!(r, PackageLookup::NotFound)),
                pick(|r| matches!(r, PackageLookup::Unverified { .. })),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        if !missing.is_empty() {
            cmds.push(format!(
                "echo {}",
                sh_quote(&format!(
                    "Not found in the repositories of the effective pacman.conf (pacstrap will fail): {}",
                    missing.join(" ")
                ))
            ));
        }
        if !unverified.is_empty() {
            cmds.push(format!(
                "echo {}",
                sh_quote(&format!(
                    "Not verifiable before the refresh (repositories without a database on this live system): {}",
                    unverified.join(" ")
                ))
            ));
        }
        if !packages.is_empty() {
            let joined = packages.join(" ");
            // One retry after a forced database refresh, for transient mirror errors. The
            // PACMAN flags suppress progress bars, which `script` would otherwise record.
            let pacstrap = format!(
                "PACMAN=\"pacman --noconfirm --noprogressbar --color never\" pacstrap -C {conf} -K /mnt {joined}"
            );
            cmds.push(format!("{pacstrap} || ({refresh} && {pacstrap} )"));
        }

        // The target gets the same repositories and mirrors the install used. Replacing
        // pacman's own copies after pacstrap leaves no .pacnew behind; on a retried install
        // pacstrap may reinstall pacman over an earlier run's files and leave one, so any
        // left is removed.
        cmds.push(format!("install -m 0644 {conf} /mnt/etc/pacman.conf"));
        cmds.push("install -m 0644 /etc/pacman.d/mirrorlist /mnt/etc/pacman.d/mirrorlist".into());
        cmds.push("rm -f /mnt/etc/pacman.conf.pacnew /mnt/etc/pacman.d/mirrorlist.pacnew".into());
        // pacstrap -K gave the target a fresh keyring; it gets the keys from the live keyring,
        // which the pre-install step already fetched, instead of a second keyserver fetch.
        // pacman-key runs on the live side with --gpgdir, as pacstrap's own --init does, so no
        // chroot gpg can meet another keyring's agent. The export goes through a file so an
        // empty or failed export stops the step.
        let keys = signed_repo_keys(state);
        for fpr in &keys {
            let file = format!("{}/key-{fpr}.asc", repos::EFFECTIVE_PACMAN_CONF_DIR);
            cmds.push(format!(
                "(umask 077 && pacman-key --export {fpr} > {file}) && test -s {file} && pacman-key --gpgdir {TARGET_GNUPG} --add {file} && pacman-key --gpgdir {TARGET_GNUPG} --lsign-key {fpr}; rc=$?; rm -f {file}; exit $rc"
            ));
        }
        if !keys.is_empty() {
            // The agent the target keyring started would otherwise outlive the install.
            cmds.push(format!("gpgconf --homedir {TARGET_GNUPG} --kill all"));
        }

        // Debug summary
        state.debug_log(&format!(
            "system: pacstrap packages={} missing={} unverified={} uefi={} bootloader_index={} uki={} nm={} audio={} desktops={} servers={} xorg={} drivers={} addpkgs={}",
            packages_len,
            missing.len(),
            unverified.len(),
            state.is_uefi(),
            state.bootloader_index,
            state.uki_applies(),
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
