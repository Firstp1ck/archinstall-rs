//! The single rule deciding which experience-mode selections affect the install.
//!
//! The UI keeps every mode's selections in `AppState` so switching modes and
//! back restores them, and the config file persists them all. Only the active
//! mode's share may reach packages, enabled services, the install review and
//! install validation, so every such reader goes through [`ActiveProfile`].

use std::collections::{BTreeMap, BTreeSet};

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
/// Package maps hold only the active types; a type without a stored set maps
/// to an empty set, which is what the install has always used for it.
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

fn active_types(types: &BTreeSet<String>, packages: &TypePackages) -> TypePackages {
    types
        .iter()
        .map(|t| (t.clone(), packages.get(t).cloned().unwrap_or_default()))
        .collect()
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
                profile.desktop_envs =
                    active_types(&state.selected_desktop_envs, &state.selected_env_packages);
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
                );
            }
            ExperienceMode::Xorg => {
                profile.xorg_types =
                    active_types(&state.selected_xorg_types, &state.selected_xorg_packages);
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
