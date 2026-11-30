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
            cmds.push(InstallCmd::shell(format!(
                "systemctl --root=/mnt enable {lm}"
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
