//! The single rule deciding which experience-mode selections affect the install.
//!
//! The UI keeps every mode's selections in `AppState` so switching modes and
//! back restores them, and the config file persists them all. Only the active
//! mode's share may reach packages, enabled services, the install review and
//! install validation, so every such reader goes through [`ActiveProfile`].

use std::collections::{BTreeMap, BTreeSet};

use crate::common::env_packages::{get_env_packages, get_server_packages, get_xorg_packages};
use crate::core::state::AppState;

/// Experience type name (desktop environment, server or Xorg type) to its packages.
pub type TypePackages = BTreeMap<String, BTreeSet<String>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExperienceMode {
    Desktop,
    Minimal,
    Server,
    Xorg,
}

impl ExperienceMode {
    /// Maps `AppState::experience_mode_index`; out-of-range values fall back to
    /// Xorg to match `current_experience_mode_label`.
    pub fn from_index(index: usize) -> Self {
        match index {
            0 => Self::Desktop,
            1 => Self::Minimal,
            2 => Self::Server,
            _ => Self::Xorg,
        }
    }
}

/// Experience selections that take effect for the current mode.
///
/// - Desktop: desktop environments with their package sets, login manager,
///   polkit (Hyprland/Sway), graphics drivers.
/// - Minimal: nothing.
/// - Server: server types with their package sets, graphics drivers.
/// - Xorg: Xorg types with their package sets, graphics drivers.
///
/// Package maps hold only the active types. A type without a stored set (its
/// package pane was never shown, or a config omitted it) maps to the pane's
/// defaults from `common::env_packages`; a stored set, even an empty one, is the
/// user's choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveProfile {
    pub mode: ExperienceMode,
    pub desktop_envs: TypePackages,
    /// Normalised: `None` when unset, empty or `"none"`.
    pub login_manager: Option<String>,
    pub needs_polkit: bool,
    pub server_types: TypePackages,
    pub xorg_types: TypePackages,
    pub graphic_drivers: BTreeSet<String>,
}

fn active_types(
    types: &BTreeSet<String>,
    packages: &TypePackages,
    defaults: impl Fn(&str) -> BTreeSet<String>,
) -> TypePackages {
    types
        .iter()
        .map(|t| {
            let set = packages.get(t).cloned().unwrap_or_else(|| defaults(t));
            (t.clone(), set)
        })
        .collect()
}

fn defaults_from(list: fn(&str) -> Vec<&'static str>) -> impl Fn(&str) -> BTreeSet<String> {
    move |name| list(name).into_iter().map(str::to_string).collect()
}

impl ActiveProfile {
    pub fn from_state(state: &AppState) -> Self {
        let mode = ExperienceMode::from_index(state.experience_mode_index);
        let mut profile = Self {
            mode,
            desktop_envs: BTreeMap::new(),
            login_manager: None,
            needs_polkit: false,
            server_types: BTreeMap::new(),
            xorg_types: BTreeMap::new(),
            graphic_drivers: BTreeSet::new(),
        };
        match mode {
            ExperienceMode::Desktop => {
                profile.desktop_envs = active_types(
                    &state.selected_desktop_envs,
                    &state.selected_env_packages,
                    defaults_from(get_env_packages),
                );
                profile.login_manager = state
                    .selected_login_manager
                    .clone()
                    .filter(|lm| !lm.is_empty() && lm != "none");
                profile.needs_polkit = profile
                    .desktop_envs
                    .keys()
                    .any(|e| e == "Hyprland" || e == "Sway");
            }
            ExperienceMode::Minimal => {}
            ExperienceMode::Server => {
                profile.server_types = active_types(
                    &state.selected_server_types,
                    &state.selected_server_packages,
                    defaults_from(get_server_packages),
                );
            }
            ExperienceMode::Xorg => {
                profile.xorg_types = active_types(
                    &state.selected_xorg_types,
                    &state.selected_xorg_packages,
                    defaults_from(get_xorg_packages),
                );
            }
        }
        if mode != ExperienceMode::Minimal {
            profile.graphic_drivers = state.selected_graphic_drivers.clone();
        }
        profile
    }

    /// Every package the experience selection contributes to pacstrap.
    pub fn packages(&self) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = BTreeSet::new();
        if self.needs_polkit {
            out.insert("polkit".into());
        }
        if let Some(lm) = &self.login_manager {
            out.insert(lm.clone());
        }
        for set in self
            .desktop_envs
            .values()
            .chain(self.server_types.values())
            .chain(self.xorg_types.values())
        {
            out.extend(set.iter().cloned());
        }
        out.extend(self.graphic_drivers.iter().cloned());
        out
    }

    pub fn has_server_package(&self, server: &str, package: &str) -> bool {
        self.server_types
            .get(server)
            .is_some_and(|set| set.contains(package))
    }

    /// KDE Plasma and GNOME depend on NetworkManager for their network UI.
    pub fn requires_network_manager(&self) -> bool {
        self.desktop_envs.contains_key("KDE Plasma") || self.desktop_envs.contains_key("GNOME")
    }
}

impl AppState {
    pub fn active_profile(&self) -> ActiveProfile {
        ActiveProfile::from_state(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop_state(env: &str) -> AppState {
        let mut state = AppState::new(true);
        state.experience_mode_index = 0;
        state.selected_desktop_envs = [env.to_string()].into_iter().collect();
        state.selected_env_packages.clear();
        state
    }

    #[test]
    fn desktop_without_a_stored_set_installs_the_pane_defaults() {
        let packages = ActiveProfile::from_state(&desktop_state("Xfce4")).packages();
        for pkg in get_env_packages("Xfce4") {
            assert!(packages.contains(pkg), "missing {pkg}: {packages:?}");
        }
        assert!(packages.contains("xfce4"), "{packages:?}");
    }

    #[test]
    fn server_and_xorg_without_a_stored_set_install_the_pane_defaults() {
        let mut state = AppState::new(true);
        state.experience_mode_index = 2;
        state.selected_server_types = ["Cockpit".to_string()].into_iter().collect();
        state.selected_server_packages.clear();
        let packages = ActiveProfile::from_state(&state).packages();
        for pkg in ["cockpit", "packagekit", "udisks2"] {
            assert!(packages.contains(pkg), "missing {pkg}: {packages:?}");
        }

        state.experience_mode_index = 3;
        state.selected_xorg_types = ["Xorg".to_string()].into_iter().collect();
        state.selected_xorg_packages.clear();
        let packages = ActiveProfile::from_state(&state).packages();
        assert!(packages.contains("xorg-server"), "{packages:?}");
    }

    #[test]
    fn desktop_with_a_stored_set_keeps_the_user_choice() {
        let mut state = desktop_state("Xfce4");
        state
            .selected_env_packages
            .insert("Xfce4".into(), ["xfce4".to_string()].into_iter().collect());
        let profile = ActiveProfile::from_state(&state);
        assert_eq!(
            profile.desktop_envs.get("Xfce4"),
            Some(&["xfce4".to_string()].into_iter().collect())
        );
        state
            .selected_env_packages
            .insert("Xfce4".into(), BTreeSet::new());
        let profile = ActiveProfile::from_state(&state);
        assert_eq!(profile.desktop_envs.get("Xfce4"), Some(&BTreeSet::new()));
    }
}
