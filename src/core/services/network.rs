use crate::core::state::AppState;
use crate::core::types::{NetworkConfigMode, NetworkInterfaceConfig};

#[derive(Clone, Debug)]
pub struct NetworkPlan {
    pub commands: Vec<String>,
}

impl NetworkPlan {
    pub fn new(commands: Vec<String>) -> Self {
        Self { commands }
    }
}

pub struct NetworkService;

impl NetworkService {
    /// Build network configuration plan based on the selected mode
    pub fn build_plan(state: &AppState) -> NetworkPlan {
        let mut cmds: Vec<String> = Vec::new();

        match state.network_mode_index {
            0 => {
                // Copy ISO network configuration
                Self::build_copy_iso_plan(state, &mut cmds);
            }
            1 => {
                // Manual configuration
                Self::build_manual_plan(state, &mut cmds);
            }
            2 => {
                // NetworkManager: add explicit steps so dry-run shows actions (idempotent in live)
                Self::build_networkmanager_plan(state, &mut cmds);
            }
            _ => {
                // Default to NetworkManager
            }
        }

        NetworkPlan::new(cmds)
    }

    /// Point the target's `/etc/resolv.conf` at systemd-resolved's stub resolver.
    ///
    /// Runs on the host, not through `arch-chroot`: arch-chroot bind-mounts the host's
    /// resolv.conf over the target's, so removing it inside the chroot fails with "Device or
    /// resource busy" and aborts the install. The relative link resolves to `/run/...` once
    /// booted, and later arch-chroot calls still bind the host's resolver onto its target.
    fn link_resolv_conf_cmd() -> String {
        "ln -sfn ../run/systemd/resolve/stub-resolv.conf /mnt/etc/resolv.conf".into()
    }

    /// Where iwd keeps the live system's known Wi-Fi networks and their credentials.
    pub const IWD_STATE_DIR: &'static str = "/var/lib/iwd";

    /// True when Copy ISO network will carry Wi-Fi over: the live system has at least one
    /// known iwd network profile. Package selection and the plan both use this one decision.
    pub fn copies_wifi(state: &AppState) -> bool {
        state.network_mode_index == 0
            && Self::has_known_wifi(std::path::Path::new(Self::IWD_STATE_DIR))
    }

    /// iwd stores each known network as `<name>.psk`, `.open` or `.8021x`. A running iwd also
    /// keeps files such as `.known_network.freq` there without any network being saved.
    pub(crate) fn has_known_wifi(dir: &std::path::Path) -> bool {
        std::fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                let path = e.path();
                path.is_file()
                    && matches!(
                        path.extension().and_then(|x| x.to_str()),
                        Some("psk" | "open" | "8021x")
                    )
            })
        })
    }

    /// Copy ISO network: the target gets the live system's own configuration rather than a
    /// reconstruction of its current addresses, so a DHCP lease stays DHCP (the ISO's files
    /// match interfaces by pattern, such as `Name=en*`). Addresses set by hand with `ip` are
    /// not configuration and are not copied.
    fn build_copy_iso_plan(state: &AppState, cmds: &mut Vec<String>) {
        fn chroot_cmd(inner: &str) -> String {
            let escaped = inner.replace("'", "'\\''");
            format!("arch-chroot /mnt bash -lc '{escaped}'")
        }

        cmds.push("systemctl --root=/mnt enable systemd-networkd".into());
        cmds.push("systemctl --root=/mnt enable systemd-resolved".into());
        cmds.push("install -d /mnt/etc/systemd/network".into());
        // Without any networkd file on the live system, wired interfaces get DHCP, which is
        // what the ISO itself does. `script` runs steps in the live user's shell (zsh on the
        // ISO), so the test for files uses commands rather than shell builtins or globs.
        cmds.push(
            "if find /etc/systemd/network -maxdepth 1 -name '*.network' | grep -q .; then \
             cp -a /etc/systemd/network/. /mnt/etc/systemd/network/; \
             else printf '%s\\n' '[Match]' 'Name=en*' 'Name=eth*' '' '[Network]' 'DHCP=yes' \
             > /mnt/etc/systemd/network/20-wired.network; fi"
                .into(),
        );
        if Self::copies_wifi(state) {
            // iwd authenticates; the copied 20-wlan.network then configures the address.
            cmds.push(format!(
                "install -d -m 700 /mnt{dir} && cp -a {dir}/. /mnt{dir}/",
                dir = Self::IWD_STATE_DIR
            ));
            cmds.push("systemctl --root=/mnt enable iwd".into());
        }

        cmds.push(Self::link_resolv_conf_cmd());

        // Soft network availability check (does not fail install)
        cmds.push("getent hosts archlinux.org >/dev/null 2>&1 && echo 'Network check (host): archlinux.org OK' || echo 'WARN: Network check (host): archlinux.org FAILED'".into());
        cmds.push(chroot_cmd(
            "getent hosts archlinux.org >/dev/null 2>&1 && echo 'Network check (target): archlinux.org OK' || echo 'WARN: Network check (target): archlinux.org FAILED (may be expected before first boot if systemd-resolved is not running)'"
        ));
    }

    /// Build plan for manual network configuration
    fn build_manual_plan(state: &AppState, cmds: &mut Vec<String>) {
        // Helper: wrap a command to run inside the target system via arch-chroot
        fn chroot_cmd(inner: &str) -> String {
            let escaped = inner.replace("'", "'\\''");
            format!("arch-chroot /mnt bash -lc '{escaped}'")
        }

        // Enable systemd-networkd and systemd-resolved
        cmds.push("systemctl --root=/mnt enable systemd-networkd".into());
        cmds.push("systemctl --root=/mnt enable systemd-resolved".into());

        // Ensure networkd configuration directory exists on target
        cmds.push("install -d /mnt/etc/systemd/network".into());

        // Create configuration files for each manually configured interface
        for config in &state.network_configs {
            Self::create_networkd_config(config, cmds);
        }

        cmds.push(Self::link_resolv_conf_cmd());

        // Soft network availability check (does not fail install)
        cmds.push("getent hosts archlinux.org >/dev/null 2>&1 && echo 'Network check (host): archlinux.org OK' || echo 'WARN: Network check (host): archlinux.org FAILED'".into());
        cmds.push(chroot_cmd(
            "getent hosts archlinux.org >/dev/null 2>&1 && echo 'Network check (target): archlinux.org OK' || echo 'WARN: Network check (target): archlinux.org FAILED (may be expected before first boot if systemd-resolved is not running)'"
        ));
    }

    /// Create systemd-networkd configuration file for an interface
    fn create_networkd_config(config: &NetworkInterfaceConfig, cmds: &mut Vec<String>) {
        let config_content = match config.mode {
            NetworkConfigMode::Dhcp => {
                format!(
                    "[Match]\nName={}\n\n[Network]\nDHCP=yes\n",
                    config.interface
                )
            }
            NetworkConfigMode::Static => {
                let mut content = format!("[Match]\nName={}\n\n[Network]\n", config.interface);

                if let Some(ip_cidr) = &config.ip_cidr {
                    content.push_str(&format!("Address={}\n", ip_cidr));
                }

                if let Some(gateway) = &config.gateway {
                    content.push_str(&format!("Gateway={}\n", gateway));
                }

                if let Some(dns) = &config.dns {
                    for dns_server in dns.split(',') {
                        content.push_str(&format!("DNS={}\n", dns_server.trim()));
                    }
                }

                content
            }
        };

        // Each line is a quoted printf argument, never part of the format string, so `%`,
        // `\` and quotes in a value are written as they are.
        let quote = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
        let lines = config_content
            .lines()
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ");
        let config_file = format!("/mnt/etc/systemd/network/20-{}.network", config.interface);
        cmds.push(format!("printf '%s\\n' {lines} > {}", quote(&config_file)));
    }

    /// Build plan for NetworkManager mode (show actions in dry-run; safe in live)
    fn build_networkmanager_plan(_state: &AppState, cmds: &mut Vec<String>) {
        fn chroot_cmd(inner: &str) -> String {
            let escaped = inner.replace("'", "'\\''");
            format!("arch-chroot /mnt bash -lc '{escaped}'")
        }

        // Ensure NetworkManager is enabled on the target (duplicated in sysconfig; idempotent)
        cmds.push("systemctl --root=/mnt enable NetworkManager".into());

        // Informative note for dry-run/logs
        cmds.push("echo 'NetworkManager will manage connections after first boot.'".into());

        // Soft connectivity check inside target environment
        cmds.push(chroot_cmd(
            "getent hosts archlinux.org >/dev/null 2>&1 && echo 'Network check (target): archlinux.org OK' || echo 'WARN: Network check (target): archlinux.org FAILED (may be expected before first boot)'",
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::NetworkService;

    #[test]
    fn known_wifi_means_a_saved_iwd_network_profile() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!NetworkService::has_known_wifi(&dir.path().join("missing")));
        assert!(!NetworkService::has_known_wifi(dir.path()));
        std::fs::write(dir.path().join(".known_network.freq"), "").expect("seed");
        assert!(!NetworkService::has_known_wifi(dir.path()));
        std::fs::write(dir.path().join("Home.psk"), "[Security]\n").expect("seed");
        assert!(NetworkService::has_known_wifi(dir.path()));
    }
}
