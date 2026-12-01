use crate::common::install_cmd::InstallCmd;
use crate::core::state::AppState;

#[derive(Clone, Debug)]
pub struct UserSetupPlan {
    pub commands: Vec<InstallCmd>,
}

impl UserSetupPlan {
    pub fn new(commands: Vec<InstallCmd>) -> Self {
        Self { commands }
    }
}

pub struct UserSetupService;

/// systemd unit of a login-manager package. The LightDM greeters are packages that depend
/// on `lightdm`, which owns the service; the other choices ship a unit named after the package.
fn display_manager_service(login_manager: &str) -> &str {
    match login_manager {
        "lightdm-gtk-greeter" | "lightdm-slick-greeter" => "lightdm",
        other => other,
    }
}

impl UserSetupService {
    pub fn build_plan(state: &AppState) -> UserSetupPlan {
        let mut cmds: Vec<InstallCmd> = Vec::new();
        // TODO: Support zsh/fish shells and user groups selection in UI (v0.3.0).

        fn chroot_cmd(inner: &str) -> InstallCmd {
            let escaped = inner.replace("'", "'\\''");
            InstallCmd::shell(format!("arch-chroot /mnt bash -lc '{escaped}'"))
        }

        // Create users and set passwords
        for user in state.users.iter() {
            if user.username.trim().is_empty() {
                continue;
            }
            let mut add_args = String::from("-m -s /bin/bash");
            if user.is_sudo {
                add_args.push_str(" -G wheel");
            }
            cmds.push(chroot_cmd(&format!(
                "id -u {0} >/dev/null 2>&1 || useradd {1} {0}",
                user.username, add_args
            )));

            // Dry-run plans the same step; only the runner decides whether to execute it.
            if !user.password.is_empty() {
                cmds.push(InstallCmd::Chpasswd {
                    target_root: "/mnt".into(),
                    entries: vec![(user.username.clone(), user.password.clone())],
                });
            }
        }

        // Configure sudoers: uncomment wheel and sudo groups
        cmds.push(chroot_cmd(
            r"sed -i 's/^#\s*%wheel ALL=(ALL:ALL) ALL/%wheel ALL=(ALL:ALL) ALL/' /etc/sudoers",
        ));
        cmds.push(chroot_cmd(
            r"sed -i 's/^#\s*%sudo ALL=(ALL:ALL) ALL/%sudo ALL=(ALL:ALL) ALL/' /etc/sudoers",
        ));

        // Only the active profile installs a login manager, so only it may enable one.
        let login_manager = state.active_profile().login_manager;
        if let Some(lm) = &login_manager {
            if lm == "lightdm-slick-greeter" {
                // LightDM starts lightdm-gtk-greeter unless told otherwise.
                cmds.push(InstallCmd::shell(
                    "install -d /mnt/etc/lightdm/lightdm.conf.d && printf '[Seat:*]\\n\
                     greeter-session=lightdm-slick-greeter\\n' \
                     > /mnt/etc/lightdm/lightdm.conf.d/50-greeter.conf",
                ));
            }
            cmds.push(InstallCmd::shell(format!(
                "systemctl --root=/mnt enable {}",
                display_manager_service(lm)
            )));
        }

        // Debug summary
        let sudo_users: Vec<String> = state
            .users
            .iter()
            .filter(|u| u.is_sudo)
            .map(|u| u.username.clone())
            .collect();
        state.debug_log(&format!(
            "usersetup: users={} sudo=[{}] login_manager={}",
            state.users.len(),
            sudo_users.join(", "),
            login_manager.as_deref().unwrap_or("none")
        ));

        UserSetupPlan::new(cmds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_for(login_manager: &str) -> Vec<String> {
        let mut state = AppState::new(true);
        state.experience_mode_index = 0;
        state.selected_desktop_envs = ["Xfce4".to_string()].into_iter().collect();
        state.selected_login_manager = Some(login_manager.into());
        UserSetupService::build_plan(&state)
            .commands
            .iter()
            .map(|c| c.for_log())
            .collect()
    }

    #[test]
    fn lightdm_greeters_enable_the_lightdm_service() {
        for greeter in ["lightdm-gtk-greeter", "lightdm-slick-greeter"] {
            let cmds = plan_for(greeter);
            assert!(
                cmds.iter()
                    .any(|c| c == "systemctl --root=/mnt enable lightdm"),
                "{greeter}: {cmds:?}"
            );
            assert!(
                !cmds
                    .iter()
                    .any(|c| c.contains(&format!("enable {greeter}"))),
                "{greeter}: {cmds:?}"
            );
        }
    }

    #[test]
    fn slick_greeter_is_selected_in_lightdm_config() {
        let slick = plan_for("lightdm-slick-greeter").join("\n");
        assert!(
            slick.contains("greeter-session=lightdm-slick-greeter"),
            "{slick}"
        );
        // Run the generated command against a scratch root to check the file it writes.
        let cmd = plan_for("lightdm-slick-greeter")
            .into_iter()
            .find(|c| c.contains("lightdm.conf.d"))
            .expect("drop-in command");
        let root = std::env::temp_dir().join(format!("ai-lightdm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(cmd.replace("/mnt/", &format!("{}/", root.display())))
            .status()
            .unwrap();
        assert!(status.success());
        let written =
            std::fs::read_to_string(root.join("etc/lightdm/lightdm.conf.d/50-greeter.conf"))
                .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(written, "[Seat:*]\ngreeter-session=lightdm-slick-greeter\n");
        let gtk = plan_for("lightdm-gtk-greeter").join("\n");
        assert!(!gtk.contains("greeter-session"), "{gtk}");
    }

    #[test]
    fn other_login_managers_enable_their_own_unit() {
        for lm in ["gdm", "sddm", "ly"] {
            let cmds = plan_for(lm);
            assert!(
                cmds.iter()
                    .any(|c| c == &format!("systemctl --root=/mnt enable {lm}")),
                "{lm}: {cmds:?}"
            );
        }
    }
}
