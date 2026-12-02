use crate::app::{AppState, PopupKind};
use crate::core::types::InfoReopen;

fn finalize_manual_partition(app: &mut AppState) {
    // Compute size in bytes from stored selection (preferred) or current input
    let computed_size = {
        let qty = app.custom_input_buffer.trim().parse::<u64>().unwrap_or(0);
        let unit_multiplier: u64 = match app.manual_create_units_index {
            0 => 1,
            1 => 1024,               // KiB/KB
            2 => 1024 * 1024,        // MiB/MB
            3 => 1024 * 1024 * 1024, // GiB/GB
            _ => 1024 * 1024 * 1024,
        };
        qty.saturating_mul(unit_multiplier)
    };
    let size_bytes = if app.manual_create_selected_size_bytes != 0 {
        app.manual_create_selected_size_bytes
    } else {
        computed_size
    };
    let start_b = app.manual_create_free_start_bytes;
    let end_b = app.manual_create_free_end_bytes;
    let max_bytes = end_b.saturating_sub(start_b);
    let final_size = size_bytes.min(max_bytes);

    // Map kind index back to role string (strip any (created) suffix)
    let role = match app.manual_create_kind_index {
        0 => "BOOT",
        1 => "SWAP",
        2 => "ROOT",
        4 => "BIOS_BOOT",
        _ => "OTHER",
    };

    // Filesystem selection
    let fs = if app.manual_create_kind_index == 1 {
        Some("linux-swap".to_string())
    } else if app.manual_create_kind_index == 4 {
        None
    } else {
        app.manual_create_fs_options
            .get(app.manual_create_fs_index)
            .cloned()
    };

    // Mountpoint — required for all non-swap partitions
    let mountpoint = if matches!(app.manual_create_kind_index, 1 | 4) {
        // SWAP and BIOS boot have no mountpoint
        None
    } else {
        let mp = match app.manual_create_kind_index {
            0 => "/boot".to_string(),
            2 => "/".to_string(),
            _ => {
                let raw = app.manual_create_mountpoint.trim();
                let checked = if raw.is_empty() {
                    Err("Mountpoint is required for this partition.".to_string())
                } else {
                    crate::core::storage::validate_mountpoint(raw).map_err(|e| {
                        let mut e = e;
                        if let Some(first) = e.get_mut(..1) {
                            first.make_ascii_uppercase();
                        }
                        format!("{e}.")
                    })
                };
                match checked {
                    Ok(mp) => mp,
                    Err(message) => {
                        // Back to the mountpoint with the rejected text, still editing the
                        // same partition; Esc on this popup abandons the edit.
                        app.info_reopen = Some(InfoReopen::ManualPartitionMountpoint);
                        app.open_info_popup(message);
                        return;
                    }
                }
            }
        };
        Some(mp)
    };

    // An edit starts from the stored spec, so fields this flow does not ask for
    // (mount_options, flags) survive. Kinds without the encryption step are never
    // encrypted, so an edit that turns ROOT into SWAP drops the flag instead of keeping a
    // layout the planner refuses.
    let mut spec = app.edited_partition().cloned().unwrap_or_default();
    spec.name = app.disks_selected_device.clone();
    spec.role = Some(role.to_string());
    spec.fs = fs;
    spec.start = Some(format!("{start_b}"));
    spec.size = Some(format!("{final_size}"));
    spec.mountpoint = mountpoint;
    // The planner refuses a LUKS volume of its own at /boot, /efi, /usr, /etc and below; the
    // encryption step comes before the mountpoint, so the choice is dropped here instead of
    // keeping a layout that cannot be installed.
    let refused_mountpoint = spec
        .mountpoint
        .as_deref()
        .filter(|mp| crate::core::storage::mountpoint_refuses_own_luks(mp))
        .map(str::to_string);
    let mut encryption_dropped = None;
    if AppState::manual_kind_offers_encryption(app.manual_create_kind_index) {
        let encrypt = app.manual_create_encrypt;
        match &refused_mountpoint {
            Some(mp) if encrypt => {
                spec.encrypt = Some(false);
                encryption_dropped = Some(mp.clone());
            }
            _ => spec.encrypt = Some(encrypt),
        }
    } else {
        spec.encrypt = None;
    }
    app.manual_create_encrypt = false;
    if let Some(edit_idx) = app.manual_edit_index.take() {
        if let Some(existing) = app.disks_partitions.get_mut(edit_idx) {
            *existing = spec;
        } else {
            app.disks_partitions.push(spec);
        }
    } else {
        app.disks_partitions.push(spec);
    }

    // After creation, reset selection and go back to the ManualPartitionTable for the selected device
    app.manual_create_selected_size_bytes = 0;
    if let Some(mp) = encryption_dropped {
        app.info_reopen = Some(InfoReopen::ManualPartitionTable);
        app.open_info_popup(format!(
            "Encryption was turned off for the partition at {mp}: it is needed before \
             encrypted volumes are unlocked, so it cannot be a LUKS volume of its own. Keep it \
             unencrypted, or encrypt the root filesystem and leave {mp} on it."
        ));
        return;
    }
    app.open_manual_partition_table_for_selected();
}

/// `(units index, quantity)` for the size popup: the largest of GiB, MiB, KiB and bytes that
/// expresses `bytes` exactly.
fn exact_size_units(bytes: u64) -> (usize, u64) {
    const UNITS: [(usize, u64); 3] = [(3, 1 << 30), (2, 1 << 20), (1, 1 << 10)];
    UNITS
        .iter()
        .find(|(_, mult)| bytes != 0 && bytes.is_multiple_of(*mult))
        .map(|&(idx, mult)| (idx, bytes / mult))
        .unwrap_or((0, bytes))
}

pub(crate) fn handle_enter(app: &mut AppState) -> bool {
    match app.popup_kind {
        Some(PopupKind::Info) => {
            let reopen = app.info_reopen.take();
            app.close_popup();
            match reopen {
                None => {}
                Some(InfoReopen::ManualPartitionTable) => {
                    app.open_manual_partition_table_for_selected()
                }
                Some(InfoReopen::AdditionalPackage) => app.open_additional_package_input(),
                Some(InfoReopen::Hostname) => app.open_hostname_input(),
                Some(InfoReopen::Username) => app.open_user_username_input(),
                Some(InfoReopen::UserEditUsername) => {
                    app.popup_kind = Some(PopupKind::UserEditUsername);
                    app.popup_open = true;
                    app.popup_items.clear();
                    app.popup_visible_indices.clear();
                    app.popup_selected_visible = 0;
                    app.popup_in_search = false;
                    app.popup_search_query.clear();
                }
                Some(InfoReopen::NetworkIp) => app.open_network_ip_input(),
                Some(InfoReopen::NetworkGateway) => app.open_network_gateway_input(),
                Some(InfoReopen::NetworkDns) => app.open_network_dns_input(),
                Some(InfoReopen::UserPassword) => app.open_user_password_input(),
                Some(InfoReopen::UserPasswordConfirm) => app.open_user_password_confirm_input(),
                Some(InfoReopen::RootPasswordConfirm) => app.open_root_password_confirm_input(),
                // The rejected text stays in the field so it can be corrected.
                Some(InfoReopen::CustomRepoName) => {
                    app.show_custom_repo_text(PopupKind::MirrorsCustomRepoName)
                }
                Some(InfoReopen::CustomRepoUrl) => {
                    app.show_custom_repo_text(PopupKind::MirrorsCustomRepoUrl)
                }
                Some(InfoReopen::CustomRepoKey) => {
                    app.show_custom_repo_text(PopupKind::MirrorsCustomRepoKey)
                }
                Some(InfoReopen::DiskEncryptionPassword) => {
                    app.open_disk_encryption_password_input()
                }
                Some(InfoReopen::ManualPartitionMountpoint) => {
                    let rejected = app.manual_create_mountpoint.clone();
                    app.open_manual_partition_mountpoint();
                    app.manual_create_mountpoint = rejected.clone();
                    app.custom_input_buffer = rejected;
                }
            }
            return false;
        }
        Some(PopupKind::KeyboardLayout)
        | Some(PopupKind::LocaleLanguage)
        | Some(PopupKind::LocaleEncoding) => {
            app.apply_popup_selection();
        }
        Some(PopupKind::OptionalRepos) => {
            // Only close; do not open AUR helper popup on Enter
            app.close_popup();
        }
        Some(PopupKind::AurHelperSelect) => {
            if let Some(&gi) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.aur_helper_index = Some(gi);
            }
            app.close_popup();
            // Return to Optional repositories
            app.open_optional_repos_popup();
        }
        Some(PopupKind::NetworkInterfaces) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible)
                && let Some(name) = app.popup_items.get(global_idx)
            {
                app.network_selected_interface = Some(name.clone());
                app.close_popup();
                app.open_network_mode_popup();
            }
        }
        Some(PopupKind::NetworkMode) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.network_draft_mode_static = global_idx == 1; // 0 DHCP, 1 Static
                app.close_popup();
                if app.network_draft_mode_static {
                    app.open_network_ip_input();
                } else if let Some(iface) = app.network_selected_interface.clone() {
                    // Configuring an interface again replaces its earlier entry.
                    app.network_configs.retain(|c| c.interface != iface);
                    app.network_configs
                        .push(crate::app::NetworkInterfaceConfig {
                            interface: iface,
                            mode: crate::app::NetworkConfigMode::Dhcp,
                            ip_cidr: None,
                            gateway: None,
                            dns: None,
                        });
                    let has_dhcp = app
                        .additional_packages
                        .iter()
                        .any(|p| p.name.eq_ignore_ascii_case("dhcp"));
                    if !has_dhcp {
                        let lookup = app.lookup_package("dhcp");
                        app.additional_packages.push(
                            crate::app::additional_packages::additional_package_from(
                                "dhcp",
                                &lookup,
                                "DHCP client",
                            ),
                        );
                    }
                    app.open_info_popup("Interface added with DHCP".into());
                }
            }
        }
        Some(PopupKind::NetworkIP) => {
            let val = app.custom_input_buffer.trim().to_string();
            app.custom_input_buffer.clear();
            match crate::core::network_input::parse_ipv4_cidr(&val) {
                Err(e) => {
                    app.info_reopen = Some(InfoReopen::NetworkIp);
                    app.open_info_popup(e);
                }
                Ok((addr, prefix)) => {
                    app.network_draft_ip_cidr = format!("{addr}/{prefix}");
                    app.close_popup();
                    app.open_network_gateway_input();
                }
            }
        }
        Some(PopupKind::NetworkGateway) => {
            let val = app.custom_input_buffer.trim().to_string();
            app.custom_input_buffer.clear();
            let error = crate::core::network_input::parse_ipv4_cidr(&app.network_draft_ip_cidr)
                .map_or_else(Some, |(addr, prefix)| {
                    crate::core::network_input::gateway_error(&val, addr, prefix)
                });
            if let Some(e) = error {
                app.info_reopen = Some(InfoReopen::NetworkGateway);
                app.open_info_popup(e);
            } else {
                app.network_draft_gateway = val;
                app.close_popup();
                app.open_network_dns_input();
            }
        }
        Some(PopupKind::NetworkDNS) => {
            let val = app.custom_input_buffer.trim().to_string();
            app.custom_input_buffer.clear();
            match crate::core::network_input::parse_dns_list(&val) {
                Err(e) => {
                    app.info_reopen = Some(InfoReopen::NetworkDns);
                    app.open_info_popup(e);
                }
                Ok(servers) => {
                    let val = servers
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(",");
                    app.network_draft_dns = val;
                    app.close_popup();
                    if let Some(iface) = app.network_selected_interface.clone() {
                        app.network_configs.retain(|c| c.interface != iface);
                        app.network_configs
                            .push(crate::app::NetworkInterfaceConfig {
                                interface: iface,
                                mode: crate::app::NetworkConfigMode::Static,
                                ip_cidr: Some(app.network_draft_ip_cidr.clone()),
                                gateway: if app.network_draft_gateway.is_empty() {
                                    None
                                } else {
                                    Some(app.network_draft_gateway.clone())
                                },
                                dns: if app.network_draft_dns.is_empty() {
                                    None
                                } else {
                                    Some(app.network_draft_dns.clone())
                                },
                            });
                        app.open_info_popup("Interface added with Static IP".into());
                    }
                }
            }
        }
        Some(PopupKind::UserSelectEdit) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.selected_user_index = global_idx;
                app.user_edit_index = None;
                app.close_popup();
                app.popup_kind = Some(PopupKind::UserEditUsername);
                app.custom_input_buffer = app
                    .users
                    .get(app.selected_user_index)
                    .map(|u| u.username.clone())
                    .unwrap_or_default();
                app.popup_open = true;
                app.popup_items.clear();
                app.popup_visible_indices.clear();
                app.popup_selected_visible = 0;
                app.popup_in_search = false;
                app.popup_search_query.clear();
            }
        }
        Some(PopupKind::UserSelectDelete) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                let username = app
                    .users
                    .get(global_idx)
                    .map(|u| u.username.clone())
                    .unwrap_or_default();
                if global_idx < app.users.len() {
                    app.users.remove(global_idx);
                    app.info_message = format!("Deleted user '{username}'.");
                }
                app.close_popup();
            }
        }
        Some(PopupKind::UserEditUsername) => {
            let value = app.custom_input_buffer.trim().to_string();
            let index = app.selected_user_index;
            let invalid = if value.is_empty() {
                Some("Username must not be empty; use Delete user to remove the account".into())
            } else {
                crate::core::credentials::username_error(&value)
                    .or_else(|| duplicate_username_error(app, &value, Some(index)))
            };
            if let Some(e) = invalid {
                app.info_reopen = Some(InfoReopen::UserEditUsername);
                app.open_info_popup(e);
            } else if index < app.users.len() {
                app.users[index].username = value.clone();
                // Passwords are never loaded from a saved configuration, so editing continues
                // with the password and sudo choice; the final popup updates this account.
                app.draft_user_username = value;
                app.user_edit_index = Some(index);
                app.custom_input_buffer.clear();
                app.close_popup();
                app.open_user_password_input();
            } else {
                app.close_popup();
            }
        }
        Some(PopupKind::KernelSelect) => {
            if app.selected_kernels.is_empty() {
                app.selected_kernels.insert("linux".into());
            }
            app.close_popup();
        }
        Some(PopupKind::TimezoneSelect) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible)
                && let Some(name) = app.popup_items.get(global_idx)
            {
                app.timezone_value = name.clone();
            }
            app.close_popup();
        }
        Some(PopupKind::HostnameInput) => {
            let value = app.custom_input_buffer.trim().to_string();
            let invalid = if value.is_empty() {
                None
            } else {
                crate::core::identifiers::hostname_error(&value)
            };
            if let Some(e) = invalid {
                app.info_reopen = Some(InfoReopen::Hostname);
                app.open_info_popup(e);
            } else {
                app.hostname_value = value;
                app.custom_input_buffer.clear();
                app.close_popup();
            }
        }
        Some(PopupKind::AdditionalPackageInput) => {
            let name = app.custom_input_buffer.trim().to_string();
            app.custom_input_buffer.clear();
            if name.is_empty() {
                return false;
            }
            let refuse = |app: &mut AppState, msg: String| {
                app.info_reopen = Some(InfoReopen::AdditionalPackage);
                app.open_info_popup(msg);
            };
            if let Some(e) = crate::core::identifiers::package_name_error(&name) {
                refuse(app, format!("{e}."));
                return false;
            }
            if app.additional_packages.iter().any(|p| p.name == name) {
                refuse(app, format!("Package '{name}' is already in the list."));
                return false;
            }
            if let Some(reason) = app.check_additional_pkg_conflicts(&name) {
                refuse(app, format!("Package '{name}' not added: {reason}."));
                return false;
            }
            let lookup = app.lookup_package(&name);
            if !lookup.is_accepted() {
                refuse(
                    app,
                    format!(
                        "No package or group named '{name}' in the repositories of the \
                         effective pacman.conf (the live system's databases and the selected \
                         repositories)."
                    ),
                );
                return false;
            }
            app.additional_packages
                .push(crate::app::additional_packages::additional_package_from(
                    &name, &lookup, "",
                ));
            app.addpkgs_selected_index = app.additional_packages.len().saturating_sub(1);
            app.info_message.clear();
            if let crate::core::repos::PackageLookup::Unverified { note } = lookup {
                app.info_reopen = Some(InfoReopen::AdditionalPackage);
                app.open_info_popup(format!("Package '{name}' added, {note}."));
            }
        }
        Some(PopupKind::AdditionalPackageGroupSelect) => {
            if app.popup_packages_focus {
                // Continue or Confirm depending on last group
                let is_last_group =
                    if let Some(&gi) = app.popup_visible_indices.get(app.popup_selected_visible) {
                        gi + 1 == app.popup_items.len()
                    } else {
                        false
                    };
                if is_last_group {
                    // Move set into accumulated and apply once
                    app.addpkgs_group_accum_selected
                        .extend(app.addpkgs_group_pkg_selected.iter().cloned());
                    app.addpkgs_group_pkg_selected.clear();
                    // Apply accumulated
                    let to_apply: Vec<String> =
                        app.addpkgs_group_accum_selected.iter().cloned().collect();
                    app.addpkgs_group_pkg_selected = to_apply.iter().cloned().collect();
                    app.apply_additional_package_group_selection(true);
                    app.addpkgs_group_accum_selected.clear();
                    // Close after confirm
                    app.close_popup();
                } else {
                    // Accumulate current selections and move to next group
                    app.addpkgs_group_accum_selected
                        .extend(app.addpkgs_group_pkg_selected.iter().cloned());
                    // Apply immediately so Info box reflects intermediate selections
                    let to_apply: Vec<String> =
                        app.addpkgs_group_pkg_selected.iter().cloned().collect();
                    app.addpkgs_group_pkg_selected = to_apply.iter().cloned().collect();
                    app.apply_additional_package_group_selection(false);
                    if let Some(&gi) = app.popup_visible_indices.get(app.popup_selected_visible)
                        && let Some(_name) = app.popup_items.get(gi)
                    {
                        // Move selection to next visible index
                        let next_vis =
                            (app.popup_selected_visible + 1) % app.popup_visible_indices.len();
                        app.popup_selected_visible = next_vis;
                        app.addpkgs_group_pkg_selected.clear();
                        app.addpkgs_group_pkg_index = 0;
                    }
                }
            } else {
                // Enter from left pane goes into the right pane selection
                app.popup_packages_focus = true;
                app.addpkgs_group_pkg_index = 0;
            }
        }
        Some(PopupKind::AdditionalPackageGroupPackages) => {}
        Some(PopupKind::MirrorsRegions) => {
            app.close_popup();
        }
        Some(PopupKind::RootPassword) => {
            app.root_password = app.custom_input_buffer.clone();
            app.custom_input_buffer.clear();
            app.close_popup();
            app.open_root_password_confirm_input();
        }
        Some(PopupKind::RootPasswordConfirm) => {
            app.root_password_confirm = app.custom_input_buffer.clone();
            app.custom_input_buffer.clear();
            if app.root_password != app.root_password_confirm {
                app.info_reopen = Some(InfoReopen::RootPasswordConfirm);
                app.open_info_popup("Root passwords do not match".into());
            } else if let Some(e) = crate::core::credentials::password_error(&app.root_password) {
                app.root_password.clear();
                app.root_password_confirm.clear();
                app.open_info_popup(e);
            } else {
                app.info_message.clear();
                app.close_popup();
            }
        }
        Some(PopupKind::UserAddUsername) => {
            let value = app.custom_input_buffer.trim().to_string();
            let invalid = if value.is_empty() {
                None
            } else {
                crate::core::credentials::username_error(&value)
                    .or_else(|| duplicate_username_error(app, &value, None))
            };
            if let Some(e) = invalid {
                app.info_reopen = Some(InfoReopen::Username);
                app.open_info_popup(e);
            } else {
                app.draft_user_username = value;
                app.custom_input_buffer.clear();
                app.close_popup();
                if !app.draft_user_username.is_empty() {
                    app.open_user_password_input();
                }
            }
        }
        Some(PopupKind::UserAddPassword) => {
            app.draft_user_password = app.custom_input_buffer.clone();
            app.custom_input_buffer.clear();
            app.close_popup();
            if app.draft_user_password.is_empty() {
                // useradd leaves such an account locked: it could not log in or use sudo.
                app.info_reopen = Some(InfoReopen::UserPassword);
                app.open_info_popup("User password must not be empty".into());
            } else {
                app.open_user_password_confirm_input();
            }
        }
        Some(PopupKind::UserAddPasswordConfirm) => {
            app.draft_user_password_confirm = app.custom_input_buffer.clone();
            app.custom_input_buffer.clear();
            if app.draft_user_password != app.draft_user_password_confirm {
                app.info_reopen = Some(InfoReopen::UserPasswordConfirm);
                app.open_info_popup("User passwords do not match".into());
            } else if let Some(e) =
                crate::core::credentials::password_error(&app.draft_user_password)
            {
                app.open_info_popup(e);
            } else {
                app.info_message.clear();
                app.close_popup();
                app.open_user_sudo_select();
            }
        }
        Some(PopupKind::UserAddSudo) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.draft_user_is_sudo = global_idx == 0;
                let account = crate::app::UserAccount {
                    username: app.draft_user_username.clone(),
                    password: app.draft_user_password.clone(),
                    password_hash: None,
                    is_sudo: app.draft_user_is_sudo,
                };
                match app.user_edit_index.take() {
                    Some(i) if i < app.users.len() => app.users[i] = account,
                    _ => app.users.push(account),
                }
            }
            app.close_popup();
        }
        Some(PopupKind::MirrorsCustomServerInput) => {
            if !app.custom_input_buffer.trim().is_empty() {
                app.mirrors_custom_servers
                    .push(app.custom_input_buffer.trim().to_string());
            }
            app.custom_input_buffer.clear();
        }
        Some(PopupKind::MirrorsCustomRepoName) => {
            let name = app.custom_input_buffer.trim().to_string();
            let earlier: Vec<&str> = app.custom_repos.iter().map(|r| r.name.as_str()).collect();
            match crate::core::repos::custom_repo_name_error(&name, &earlier) {
                Some(e) => {
                    app.info_reopen = Some(InfoReopen::CustomRepoName);
                    app.open_info_popup(format!("{e}."));
                }
                None => {
                    app.draft_repo_name = name;
                    app.open_mirrors_custom_repo_url();
                }
            }
        }
        Some(PopupKind::MirrorsCustomRepoUrl) => {
            let url = app.custom_input_buffer.trim().to_string();
            match crate::core::repos::custom_repo_url_error(&url) {
                Some(e) => {
                    app.info_reopen = Some(InfoReopen::CustomRepoUrl);
                    app.open_info_popup(format!("{e}."));
                }
                None => {
                    app.draft_repo_url = url;
                    app.open_mirrors_custom_repo_sig();
                }
            }
        }
        Some(PopupKind::MirrorsCustomRepoSig) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.draft_repo_sig_index = global_idx;
                if app.draft_repo_sig_index == 0 {
                    app.finalize_custom_repo(None);
                } else {
                    app.open_mirrors_custom_repo_signopt();
                }
            }
        }
        Some(PopupKind::MirrorsCustomRepoSignOpt) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.draft_repo_signopt_index = global_idx;
                app.open_mirrors_custom_repo_key();
            }
        }
        Some(PopupKind::MirrorsCustomRepoKey) => {
            match crate::core::repos::normalize_fingerprint(&app.custom_input_buffer) {
                Err(e) => {
                    app.info_reopen = Some(InfoReopen::CustomRepoKey);
                    app.open_info_popup(format!("{e}."));
                }
                Ok(fpr) => app.finalize_custom_repo(Some(fpr)),
            }
        }
        Some(PopupKind::DisksDeviceList) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible)
                && let Some(line) = app.popup_items.get(global_idx)
            {
                let parts: Vec<&str> = line.split("|").map(|s| s.trim()).collect();
                if parts.len() >= 7 {
                    let model_col = parts[0];
                    let path_col = parts[1];
                    let devtype_col = parts[2];
                    let size_col = parts[3];
                    let freespace_col = parts[4];
                    let sector_size_col = parts[5];
                    let read_only_col = parts[6];
                    if !path_col.is_empty() {
                        app.disks_selected_device = Some(path_col.to_string());
                        app.disks_selected_device_model = Some(model_col.to_string());
                        app.disks_selected_device_devtype = Some(devtype_col.to_string());
                        app.disks_selected_device_size = Some(size_col.to_string());
                        app.disks_selected_device_freespace = Some(freespace_col.to_string());
                        app.disks_selected_device_sector_size = Some(sector_size_col.to_string());
                        app.disks_selected_device_read_only =
                            Some(read_only_col.eq_ignore_ascii_case("true"));
                    }
                }
            }
            // If Manual mode is active, open the follow-up manual partition table
            let manual_mode = app.disks_mode_index == 1;
            app.close_popup();
            if manual_mode {
                app.open_manual_partition_table_for_selected();
            }
        }
        Some(PopupKind::ManualPartitionTable) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible)
                && let Some(line) = app.popup_items.get(global_idx)
            {
                let part_name = line
                    .split('|')
                    .nth(1)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                if global_idx < app.manual_partition_row_meta.len() {
                    let m = &app.manual_partition_row_meta[global_idx];
                    if m.kind.eq_ignore_ascii_case("existing") {
                        let dev = app.disks_selected_device.clone().unwrap_or_default();
                        app.close_popup();
                        app.info_reopen = Some(InfoReopen::ManualPartitionTable);
                        app.open_info_popup(format!(
                            "Manual partitioning replaces the whole disk.\n\n\
                             Existing partition {part_name} and every other partition on {dev} \
                             will be deleted when the installation starts; keeping or reusing \
                             partitions is not supported.\n\n\
                             Select a free-space row to add partitions to the new layout."
                        ));
                        return false;
                    } else if m.kind.eq_ignore_ascii_case("free") {
                        let used_b = m.free_start.unwrap_or(0);
                        let total_b = m.free_end.unwrap_or(0);
                        app.close_popup();
                        app.open_manual_partition_create(used_b, total_b);
                        return false;
                    } else if m.kind.eq_ignore_ascii_case("created") {
                        let idx = m.spec_index.unwrap_or(0);
                        app.close_popup();
                        app.popup_kind = Some(PopupKind::ManualPartitionEdit);
                        app.popup_items = vec!["Modify".into(), "Delete".into()];
                        app.popup_visible_indices = vec![0, 1];
                        app.popup_selected_visible = 0;
                        app.popup_in_search = false;
                        app.popup_search_query.clear();
                        app.info_message = format!("__EDIT_INDEX__{idx}");
                        app.popup_open = true;
                        return false;
                    }
                }
            }
            app.close_popup();
        }
        Some(PopupKind::ManualPartitionEdit) => {
            // Retrieve the stashed index from info_message
            let idx = app
                .info_message
                .strip_prefix("__EDIT_INDEX__")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                if global_idx == 0 {
                    // Modify: preload current spec into creation flow
                    if let Some(spec) = app.disks_partitions.get(idx).cloned() {
                        // Mark which partition we are editing so finalize updates instead of appending
                        app.manual_edit_index = Some(idx);
                        app.close_popup();
                        // Map role back to kind index
                        app.manual_create_kind_index = match spec.role.as_deref().unwrap_or("") {
                            "BOOT" => 0,
                            "SWAP" => 1,
                            "ROOT" => 2,
                            "BIOS_BOOT" => 4,
                            _ => 3,
                        };
                        // Preload the size in the largest unit that holds it exactly, so
                        // confirming unchanged keeps the size (512 MiB is not 0 GiB).
                        if let (Some(start), Some(size)) = (spec.start, spec.size)
                            && let (Ok(st), Ok(sz)) = (start.parse::<u64>(), size.parse::<u64>())
                        {
                            app.manual_create_free_start_bytes = st;
                            app.manual_create_free_end_bytes = st.saturating_add(sz);
                            app.manual_create_selected_size_bytes = sz;
                            let (units, qty) = exact_size_units(sz);
                            app.manual_create_units_index = units;
                            app.custom_input_buffer = qty.to_string();
                        }
                        // The filesystem, encryption and mountpoint steps preselect the
                        // edited spec's values (`AppState::edited_partition`).
                        app.open_manual_partition_size_units();
                    }
                } else {
                    // Delete
                    if idx < app.disks_partitions.len() {
                        app.disks_partitions.remove(idx);
                    }
                    app.close_popup();
                    app.open_manual_partition_table_for_selected();
                }
            }
        }
        Some(PopupKind::ManualPartitionKindSelect) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.manual_create_kind_index = global_idx;
                // For SWAP, no mountpoint; for BOOT/ROOT/OTHER, ask FS then mountpoint (except SWAP)
                app.close_popup();
                // Size + units first for all kinds
                app.open_manual_partition_size_units();
            }
        }
        Some(PopupKind::ManualPartitionCreate) => {
            // First Enter switches focus from size to units; next Enter proceeds
            if !app.manual_create_focus_units {
                app.manual_create_focus_units = true;
                return false;
            }
            // Persist the chosen size in bytes for subsequent steps
            let qty = app.custom_input_buffer.trim().parse::<u64>().unwrap_or(0);
            let unit_multiplier: u64 = match app.manual_create_units_index {
                0 => 1,
                1 => 1024,
                2 => 1024 * 1024,
                3 => 1024 * 1024 * 1024,
                _ => 1024 * 1024 * 1024,
            };
            let size_bytes = qty.saturating_mul(unit_multiplier);
            let start_b = app.manual_create_free_start_bytes;
            let end_b = app.manual_create_free_end_bytes;
            let max_bytes = end_b.saturating_sub(start_b);
            app.manual_create_selected_size_bytes = size_bytes.min(max_bytes);
            // After size+unit, go to FS selection if needed, then mountpoint
            // SWAP has a fixed filesystem; BIOS boot has none.
            let needs_fs = !matches!(app.manual_create_kind_index, 1 | 4);
            app.close_popup();
            if needs_fs {
                app.open_manual_partition_fs_select();
            } else {
                // SWAP done (no fs mountpoint questions) -> finalize and reopen table
                finalize_manual_partition(app);
            }
        }
        Some(PopupKind::ManualPartitionFilesystem) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.manual_create_fs_index = global_idx;
                app.close_popup();
                if AppState::manual_kind_offers_encryption(app.manual_create_kind_index) {
                    // ROOT/OTHER: encryption first, then the mountpoint.
                    app.open_manual_partition_encrypt();
                } else if app.manual_create_kind_index == 0 {
                    app.open_manual_partition_mountpoint();
                }
                // If SWAP or BOOT without mountpoint step, finalize
                if app.manual_create_kind_index == 1 {
                    // finalize directly
                    finalize_manual_partition(app);
                }
            }
        }
        Some(PopupKind::ManualPartitionEncrypt) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.manual_create_encrypt = global_idx == 1;
                app.close_popup();
                app.open_manual_partition_mountpoint();
            }
        }
        Some(PopupKind::ManualPartitionMountpoint) => {
            app.manual_create_mountpoint = app.custom_input_buffer.clone();
            app.custom_input_buffer.clear();
            app.close_popup();
            finalize_manual_partition(app);
        }
        Some(PopupKind::DiskEncryptionType) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.disk_encryption_type_index = if global_idx == 0 { 0 } else { 1 };
                if app.disk_encryption_type_index == 1 && app.disks_mode_index == 0 {
                    app.disk_encryption_selected_partition =
                        Some("Root partition (automatic)".into());
                } else if app.disk_encryption_type_index == 0 {
                    app.disk_encryption_selected_partition = None;
                }
            }
            app.close_popup();
        }
        Some(PopupKind::DiskEncryptionPassword) => {
            if app.custom_input_buffer.is_empty() {
                app.info_reopen = Some(InfoReopen::DiskEncryptionPassword);
                app.open_info_popup("Disk encryption passphrase cannot be empty".into());
            } else {
                app.disk_encryption_password = app.custom_input_buffer.clone();
                app.custom_input_buffer.clear();
                app.close_popup();
                app.open_disk_encryption_password_confirm_input();
            }
        }
        Some(PopupKind::DiskEncryptionPasswordConfirm)
            if app.disk_encryption_password.is_empty() =>
        {
            // Confirming nothing would close the popup as a silent "match".
            app.custom_input_buffer.clear();
            app.info_reopen = Some(InfoReopen::DiskEncryptionPassword);
            app.open_info_popup("Disk encryption passphrase cannot be empty".into());
        }
        Some(PopupKind::DiskEncryptionPasswordConfirm) => {
            app.disk_encryption_password_confirm = app.custom_input_buffer.clone();
            app.custom_input_buffer.clear();
            if app.disk_encryption_password != app.disk_encryption_password_confirm {
                // Keeping the first entry would leave an unconfirmed passphrase in state.
                app.disk_encryption_password.clear();
                app.disk_encryption_password_confirm.clear();
                app.info_reopen = Some(InfoReopen::DiskEncryptionPassword);
                app.open_info_popup(
                    "Disk encryption passwords do not match. Enter the passphrase again.".into(),
                );
            } else {
                app.info_message.clear();
                app.close_popup();
                // Manual mode encrypts the partitions marked in the partition editor; there is
                // nothing to pick here.
                if app.disks_mode_index == 0 {
                    app.disk_encryption_selected_partition =
                        Some("Root partition (automatic)".into());
                }
            }
        }
        Some(PopupKind::DiskEncryptionPartitionList) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible)
                && let Some(line) = app.popup_items.get(global_idx)
            {
                let parts: Vec<&str> = line.split("|").map(|s| s.trim()).collect();
                if parts.len() >= 2 {
                    let path_col = parts[1];
                    if !path_col.is_empty() {
                        app.disk_encryption_selected_partition = Some(path_col.to_string());
                    }
                }
            }
            app.close_popup();
        }
        Some(PopupKind::AbortConfirm) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                if global_idx == 0
                    && let Err(e) = app.save_config()
                {
                    // Exiting now would drop the choices the user asked to keep.
                    app.close_popup();
                    app.open_info_popup(format!(
                        "Configuration not saved: {e}. Abort again and choose No to exit without saving."
                    ));
                    return false;
                }
                app.close_popup();
                return true;
            }
            app.close_popup();
            return true;
        }
        Some(PopupKind::MinimalClearConfirm) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                if global_idx == 0 {
                    app.experience_mode_index = 1;
                    app.selected_desktop_envs.clear();
                    app.selected_env_packages.clear();
                    app.selected_login_manager = None;
                    app.login_manager_user_set = false;
                    // Match the no-popup Minimal path so both leave the same state.
                    app.selected_graphic_drivers.clear();
                }
                app.close_popup();
            }
        }
        Some(PopupKind::NetworkManagerSwitchConfirm) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                let yes = global_idx == 0;
                app.close_popup();
                if yes {
                    // Switch to NetworkManager mode (index 2)
                    app.network_mode_index = 2;
                    app.info_message = "Network configuration set to NetworkManager".into();
                }
            }
        }
        Some(PopupKind::StopInstallConfirm) => {
            let stop = app.popup_visible_indices.get(app.popup_selected_visible) == Some(&0);
            app.close_popup();
            if stop {
                app.stop_install();
            }
        }
        Some(PopupKind::WipeConfirm) => {
            if let Some(&global_idx) = app.popup_visible_indices.get(app.popup_selected_visible) {
                let yes = global_idx == 0;
                app.close_popup();
                if yes {
                    app.pending_wipe_confirm = true;
                    app.start_install();
                }
            }
        }
        Some(PopupKind::DesktopEnvSelect)
        | Some(PopupKind::ServerTypeSelect)
        | Some(PopupKind::XorgTypeSelect) => {
            app.close_popup();
        }
        Some(PopupKind::BtrfsSubvolumePreset) => {
            if let Some(&gi) = app.popup_visible_indices.get(app.popup_selected_visible) {
                app.btrfs_subvolume_preset = gi;
            }
            app.close_popup();
        }
        Some(PopupKind::AutoRootFilesystem) => {
            if let Some(&fs) = app
                .popup_visible_indices
                .get(app.popup_selected_visible)
                .and_then(|&gi| crate::core::storage::AutoRootFilesystem::ALL.get(gi))
            {
                app.auto_root_filesystem = fs;
            }
            app.close_popup();
        }
        Some(PopupKind::ConfigLoadSelect) => {
            if let Some(&gi) = app.popup_visible_indices.get(app.popup_selected_visible)
                && let Some(row) = app.config_popup_rows.get(gi)
            {
                let path = row.path.clone();
                app.close_popup();
                let msg = app.load_config_and_message(&path);
                app.open_info_popup(msg);
            }
        }
        None => app.apply_popup_selection(),
    }
    false
}

/// Two accounts with one name would make `useradd` skip the second and `chpasswd` set the
/// password twice. `editing` is the index of the account being renamed, which may keep its name.
fn duplicate_username_error(app: &AppState, name: &str, editing: Option<usize>) -> Option<String> {
    app.users
        .iter()
        .enumerate()
        .any(|(i, u)| Some(i) != editing && u.username == name)
        .then(|| format!("A user named '{name}' already exists"))
}

#[cfg(test)]
mod tests {
    use super::handle_enter;
    use crate::app::{AppState, PopupKind};

    fn submit(app: &mut AppState, kind: PopupKind, input: &str) {
        app.popup_kind = Some(kind);
        app.popup_open = true;
        app.custom_input_buffer = input.into();
        handle_enter(app);
    }

    #[test]
    fn static_network_popups_take_zero_octets_and_several_dns_servers() {
        let mut app = AppState::new(true);
        app.network_selected_interface = Some("eth0".into());
        submit(&mut app, PopupKind::NetworkIP, "10.0.0.2");
        assert_eq!(
            app.popup_kind,
            Some(PopupKind::Info),
            "a prefix length is required"
        );
        submit(&mut app, PopupKind::NetworkIP, "10.0.0.2/8");
        assert_eq!(app.popup_kind, Some(PopupKind::NetworkGateway));
        submit(&mut app, PopupKind::NetworkGateway, "11.0.0.1");
        assert_eq!(
            app.popup_kind,
            Some(PopupKind::Info),
            "gateway outside the subnet"
        );
        submit(&mut app, PopupKind::NetworkGateway, "10.0.0.1");
        assert_eq!(app.popup_kind, Some(PopupKind::NetworkDNS));
        submit(&mut app, PopupKind::NetworkDNS, "1.0.0.1, 9.9.9.9");
        let config = app.network_configs.last().expect("interface added");
        assert_eq!(config.ip_cidr.as_deref(), Some("10.0.0.2/8"));
        assert_eq!(config.gateway.as_deref(), Some("10.0.0.1"));
        assert_eq!(config.dns.as_deref(), Some("1.0.0.1,9.9.9.9"));

        submit(&mut app, PopupKind::NetworkIP, "10.0.0.3/8");
        submit(&mut app, PopupKind::NetworkGateway, "");
        submit(&mut app, PopupKind::NetworkDNS, "");
        assert_eq!(
            app.network_configs.len(),
            1,
            "configuring eth0 again replaces it"
        );
        assert_eq!(
            app.network_configs[0].ip_cidr.as_deref(),
            Some("10.0.0.3/8")
        );
    }

    #[test]
    fn enter_on_existing_partition_row_explains_whole_disk_erase() {
        let mut app = AppState::new(true);
        app.disks_selected_device = Some("/dev/sda".into());
        app.popup_kind = Some(PopupKind::ManualPartitionTable);
        app.popup_open = true;
        app.popup_items = vec!["existing | sda1".into()];
        app.popup_visible_indices = vec![0];
        app.popup_selected_visible = 0;
        app.manual_partition_row_meta = vec![crate::core::types::ManualPartitionRowMeta {
            kind: "existing".into(),
            spec_index: None,
            free_start: None,
            free_end: None,
        }];
        handle_enter(&mut app);
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        let msg = app.popup_items.join("\n");
        assert!(
            msg.contains("/dev/sda") && msg.contains("whole disk") && msg.contains("deleted"),
            "{msg}"
        );
    }

    /// Enter on the highlighted entry of the open list popup.
    fn choose_in(app: &mut AppState, kind: PopupKind, visible: usize) {
        assert_eq!(app.popup_kind, Some(kind), "{:?}", app.popup_items);
        app.popup_selected_visible = visible;
        handle_enter(app);
    }

    /// The manual editor with one created partition and its table row open.
    fn editor_with(spec: crate::core::types::DiskPartitionSpec) -> AppState {
        let mut app = AppState::new(true);
        app.disks_mode_index = 1;
        app.disks_selected_device = Some("/dev/archinstall-rs-test-disk".into());
        app.disks_partitions = vec![spec];
        app.popup_kind = Some(PopupKind::ManualPartitionTable);
        app.popup_open = true;
        app.popup_items = vec!["created | x".into()];
        app.popup_visible_indices = vec![0];
        app.manual_partition_row_meta = vec![crate::core::types::ManualPartitionRowMeta {
            kind: "created".into(),
            spec_index: Some(0),
            free_start: None,
            free_end: None,
        }];
        app
    }

    fn srv_spec() -> crate::core::types::DiskPartitionSpec {
        crate::core::types::DiskPartitionSpec {
            name: Some("/dev/archinstall-rs-test-disk".into()),
            role: Some("OTHER".into()),
            fs: Some("xfs".into()),
            start: Some((1u64 << 30).to_string()),
            size: Some((512u64 << 20).to_string()),
            mountpoint: Some("/srv".into()),
            mount_options: Some("noatime".into()),
            flags: vec!["msftdata".into()],
            encrypt: Some(true),
        }
    }

    fn fields(
        p: &crate::core::types::DiskPartitionSpec,
    ) -> ([Option<String>; 7], Vec<String>, Option<bool>) {
        (
            [
                p.name.clone(),
                p.role.clone(),
                p.fs.clone(),
                p.start.clone(),
                p.size.clone(),
                p.mountpoint.clone(),
                p.mount_options.clone(),
            ],
            p.flags.clone(),
            p.encrypt,
        )
    }

    #[test]
    fn modifying_a_partition_unchanged_keeps_every_field() {
        let mut app = editor_with(srv_spec());
        choose_in(&mut app, PopupKind::ManualPartitionTable, 0);
        choose_in(&mut app, PopupKind::ManualPartitionEdit, 0);
        // 512 MiB is offered as 512 MiB, not truncated to 0 GiB.
        assert_eq!(app.popup_kind, Some(PopupKind::ManualPartitionCreate));
        assert_eq!(app.manual_create_units_index, 2);
        assert_eq!(app.custom_input_buffer, "512");
        handle_enter(&mut app);
        handle_enter(&mut app);
        let fs_row = app.popup_selected_visible;
        assert_eq!(app.popup_items[fs_row], "xfs");
        choose_in(&mut app, PopupKind::ManualPartitionFilesystem, fs_row);
        assert_eq!(app.popup_selected_visible, 1, "encryption preselects Yes");
        choose_in(&mut app, PopupKind::ManualPartitionEncrypt, 1);
        assert_eq!(app.popup_kind, Some(PopupKind::ManualPartitionMountpoint));
        assert_eq!(app.custom_input_buffer, "/srv");
        handle_enter(&mut app);
        assert_eq!(app.disks_partitions.len(), 1);
        assert_eq!(fields(&app.disks_partitions[0]), fields(&srv_spec()));
        assert_eq!(app.manual_edit_index, None);
    }

    #[test]
    fn creating_root_and_other_asks_whether_to_encrypt() {
        for (kind, answer) in [(2, 1), (3, 0)] {
            let mut app = AppState::new(true);
            app.disks_mode_index = 1;
            app.disks_selected_device = Some("/dev/archinstall-rs-test-disk".into());
            app.open_manual_partition_create(1 << 20, 9 << 30);
            choose_in(&mut app, PopupKind::ManualPartitionKindSelect, kind);
            handle_enter(&mut app);
            handle_enter(&mut app);
            choose_in(&mut app, PopupKind::ManualPartitionFilesystem, 0);
            assert_eq!(
                app.popup_selected_visible, 0,
                "a new partition defaults to No"
            );
            choose_in(&mut app, PopupKind::ManualPartitionEncrypt, answer);
            app.custom_input_buffer = "/data".into();
            handle_enter(&mut app);
            assert_eq!(app.disks_partitions.len(), 1);
            assert_eq!(
                app.disks_partitions[0].encrypt,
                Some(answer == 1),
                "kind {kind}"
            );
        }

        // The ESP goes straight to its mountpoint.
        let mut app = AppState::new(true);
        app.disks_selected_device = Some("/dev/archinstall-rs-test-disk".into());
        app.open_manual_partition_create(1 << 20, 9 << 30);
        choose_in(&mut app, PopupKind::ManualPartitionKindSelect, 0);
        handle_enter(&mut app);
        handle_enter(&mut app);
        choose_in(&mut app, PopupKind::ManualPartitionFilesystem, 0);
        assert_eq!(app.popup_kind, Some(PopupKind::ManualPartitionMountpoint));
    }

    #[test]
    fn turning_an_encrypted_partition_into_swap_drops_the_flag() {
        let mut app = editor_with(srv_spec());
        choose_in(&mut app, PopupKind::ManualPartitionTable, 0);
        choose_in(&mut app, PopupKind::ManualPartitionEdit, 0);
        app.manual_create_kind_index = 1;
        handle_enter(&mut app);
        handle_enter(&mut app);
        assert_eq!(app.disks_partitions[0].role.as_deref(), Some("SWAP"));
        assert_eq!(app.disks_partitions[0].encrypt, None);
    }

    #[test]
    fn escape_cancels_an_edit_so_the_next_create_appends() {
        let mut app = editor_with(srv_spec());
        choose_in(&mut app, PopupKind::ManualPartitionTable, 0);
        choose_in(&mut app, PopupKind::ManualPartitionEdit, 0);
        assert_eq!(app.manual_edit_index, Some(0));
        crate::input::popup::handle_popup_keys(&mut app, crossterm::event::KeyCode::Esc);
        assert_eq!(app.manual_edit_index, None);
    }

    /// Modify the one created partition and walk to its mountpoint step unchanged.
    fn edit_to_mountpoint(app: &mut AppState) {
        choose_in(app, PopupKind::ManualPartitionTable, 0);
        choose_in(app, PopupKind::ManualPartitionEdit, 0);
        handle_enter(app);
        handle_enter(app);
        let fs_row = app.popup_selected_visible;
        choose_in(app, PopupKind::ManualPartitionFilesystem, fs_row);
        let encrypt_row = app.popup_selected_visible;
        choose_in(app, PopupKind::ManualPartitionEncrypt, encrypt_row);
        assert_eq!(app.popup_kind, Some(PopupKind::ManualPartitionMountpoint));
    }

    #[test]
    fn a_mountpoint_with_whitespace_or_shell_syntax_is_refused_in_the_editor() {
        let mut app = editor_with(srv_spec());
        edit_to_mountpoint(&mut app);
        app.custom_input_buffer = "/my disk".into();
        handle_enter(&mut app);
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        let msg = app.popup_items.join("\n");
        assert!(msg.contains("contains ' '"), "{msg}");
        assert_eq!(fields(&app.disks_partitions[0]), fields(&srv_spec()));

        // Enter returns to the mountpoint with the rejected text, still editing partition 0.
        handle_enter(&mut app);
        assert_eq!(app.popup_kind, Some(PopupKind::ManualPartitionMountpoint));
        assert_eq!(app.custom_input_buffer, "/my disk");
        assert_eq!(app.manual_edit_index, Some(0));
        app.custom_input_buffer = "/srv/data".into();
        handle_enter(&mut app);
        assert_eq!(app.disks_partitions.len(), 1);
        assert_eq!(
            app.disks_partitions[0].mountpoint.as_deref(),
            Some("/srv/data")
        );
    }

    #[test]
    fn an_abandoned_mountpoint_ends_the_edit() {
        // Earlier the Info popup left the edit index set, so the next finished create flow
        // replaced the partition that had been edited.
        let mut app = editor_with(srv_spec());
        edit_to_mountpoint(&mut app);
        app.custom_input_buffer = "  ".into();
        handle_enter(&mut app);
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        assert!(
            app.popup_items
                .join("\n")
                .contains("Mountpoint is required")
        );
        crate::input::popup::handle_popup_keys(&mut app, crossterm::event::KeyCode::Esc);
        assert_eq!(app.manual_edit_index, None);
        assert_eq!(fields(&app.disks_partitions[0]), fields(&srv_spec()));
    }

    #[test]
    fn an_edit_to_a_mountpoint_that_cannot_be_encrypted_drops_the_flag() {
        for mp in [
            "/boot",
            "/efi",
            "/usr",
            "/etc",
            "/usr/",
            "/boot/grub",
            "/usr/lib",
        ] {
            let mut app = editor_with(srv_spec());
            edit_to_mountpoint(&mut app);
            app.custom_input_buffer = mp.into();
            handle_enter(&mut app);
            assert_eq!(app.disks_partitions[0].encrypt, Some(false), "{mp}");
            assert_eq!(app.popup_kind, Some(PopupKind::Info), "{mp}");
            let msg = app.popup_items.join("\n");
            assert!(msg.contains("Encryption was turned off"), "{mp}: {msg}");
            // Enter returns to the partition table.
            handle_enter(&mut app);
            assert_eq!(app.popup_kind, Some(PopupKind::ManualPartitionTable));
        }
        // An unencrypted partition there needs no notice.
        let mut spec = srv_spec();
        spec.encrypt = Some(false);
        let mut app = editor_with(spec);
        edit_to_mountpoint(&mut app);
        app.custom_input_buffer = "/usr".into();
        handle_enter(&mut app);
        assert_eq!(app.popup_kind, Some(PopupKind::ManualPartitionTable));
    }

    #[test]
    fn exact_size_units_never_rounds() {
        use super::exact_size_units;
        assert_eq!(exact_size_units(8 << 30), (3, 8));
        assert_eq!(exact_size_units(512 << 20), (2, 512));
        assert_eq!(exact_size_units(1536 << 10), (1, 1536));
        assert_eq!(exact_size_units(3 << 10), (1, 3));
        assert_eq!(exact_size_units(1000), (0, 1000));
    }

    #[test]
    fn confirming_the_manual_passphrase_does_not_open_a_partition_picker() {
        let mut app = AppState::new(true);
        app.disks_mode_index = 1;
        submit(&mut app, PopupKind::DiskEncryptionPassword, "pass");
        submit(&mut app, PopupKind::DiskEncryptionPasswordConfirm, "pass");
        assert!(!app.popup_open, "{:?}", app.popup_kind);
        assert_eq!(app.disk_encryption_password_confirm, "pass");
    }

    #[test]
    fn empty_disk_encryption_passphrase_is_rejected() {
        let mut app = AppState::new(true);
        app.disk_encryption_type_index = 1;
        submit(&mut app, PopupKind::DiskEncryptionPassword, "");
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        assert!(app.disk_encryption_password.is_empty());

        handle_enter(&mut app);
        assert_eq!(
            app.popup_kind,
            Some(PopupKind::DiskEncryptionPassword),
            "dismissing the info popup must re-prompt for the passphrase"
        );
    }

    #[test]
    fn confirming_without_a_passphrase_is_rejected() {
        let mut app = AppState::new(true);
        app.disk_encryption_type_index = 1;
        submit(&mut app, PopupKind::DiskEncryptionPasswordConfirm, "");
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        assert!(app.disk_encryption_selected_partition.is_none());

        handle_enter(&mut app);
        assert_eq!(app.popup_kind, Some(PopupKind::DiskEncryptionPassword));
    }

    #[test]
    fn mismatched_disk_encryption_confirmation_clears_both_entries() {
        let mut app = AppState::new(true);
        app.disk_encryption_type_index = 1;
        submit(&mut app, PopupKind::DiskEncryptionPassword, "first");
        assert_eq!(
            app.popup_kind,
            Some(PopupKind::DiskEncryptionPasswordConfirm)
        );
        submit(&mut app, PopupKind::DiskEncryptionPasswordConfirm, "second");
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        assert!(app.disk_encryption_password.is_empty());
        assert!(app.disk_encryption_password_confirm.is_empty());

        handle_enter(&mut app);
        assert_eq!(app.popup_kind, Some(PopupKind::DiskEncryptionPassword));
    }

    #[test]
    fn esc_on_an_error_popup_does_not_reopen_its_input_later() {
        let mut app = AppState::new(true);
        submit(&mut app, PopupKind::HostnameInput, "bad host");
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        crate::input::popup::handle_popup_keys(&mut app, crossterm::event::KeyCode::Esc);
        assert!(!app.popup_open);

        // An unrelated notice confirmed later must not bring the hostname input back.
        app.open_info_popup("Saved.".into());
        handle_enter(&mut app);
        assert!(!app.popup_open, "reopened {:?}", app.popup_kind);
    }

    #[test]
    fn enter_on_an_error_popup_returns_to_its_input() {
        let mut app = AppState::new(true);
        submit(&mut app, PopupKind::HostnameInput, "bad host");
        handle_enter(&mut app);
        assert_eq!(app.popup_kind, Some(PopupKind::HostnameInput));
        assert_eq!(app.info_reopen, None);
    }

    #[test]
    fn matching_disk_encryption_confirmation_is_kept() {
        let mut app = AppState::new(true);
        app.disk_encryption_type_index = 1;
        submit(&mut app, PopupKind::DiskEncryptionPassword, "same");
        submit(&mut app, PopupKind::DiskEncryptionPasswordConfirm, "same");
        assert_eq!(app.disk_encryption_password, "same");
        assert_eq!(app.disk_encryption_password_confirm, "same");
        assert_eq!(app.info_reopen, None);
    }

    #[test]
    fn username_input_accepts_portable_names_and_rejects_others() {
        let mut app = AppState::new(true);
        submit(&mut app, PopupKind::UserAddUsername, "build-bot2");
        assert_eq!(app.draft_user_username, "build-bot2");
        assert_eq!(app.popup_kind, Some(PopupKind::UserAddPassword));

        let mut app = AppState::new(true);
        submit(&mut app, PopupKind::UserAddUsername, "eve:x");
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        assert!(app.draft_user_username.is_empty());
    }

    fn account(name: &str, sudo: bool) -> crate::app::UserAccount {
        crate::app::UserAccount {
            username: name.into(),
            password: String::new(),
            password_hash: Some("fingerprint".into()),
            is_sudo: sudo,
        }
    }

    fn choose(app: &mut AppState, item: usize) {
        app.popup_selected_visible = item;
        handle_enter(app);
    }

    #[test]
    fn edit_user_sets_the_password_and_sudo_of_that_account() {
        // As after loading a configuration: names and sudo flags, no passwords.
        let mut app = AppState::new(true);
        app.users = vec![account("eve", true), account("bob", false)];
        app.popup_kind = Some(PopupKind::UserSelectEdit);
        app.popup_open = true;
        app.popup_items = vec!["eve".into(), "bob".into()];
        app.popup_visible_indices = vec![0, 1];
        choose(&mut app, 1);
        assert_eq!(app.popup_kind, Some(PopupKind::UserEditUsername));
        assert_eq!(app.custom_input_buffer, "bob");
        submit(&mut app, PopupKind::UserEditUsername, "robert");
        assert_eq!(app.popup_kind, Some(PopupKind::UserAddPassword));
        submit(&mut app, PopupKind::UserAddPassword, "pw q/1");
        submit(&mut app, PopupKind::UserAddPasswordConfirm, "pw q/1");
        assert_eq!(app.popup_kind, Some(PopupKind::UserAddSudo));
        assert_eq!(
            app.popup_selected_visible, 1,
            "starts on the current choice (No)"
        );
        choose(&mut app, 0);
        assert_eq!(app.users.len(), 2, "edit must not add an account");
        assert_eq!(app.users[0].username, "eve");
        assert!(app.users[0].password.is_empty());
        let bob = &app.users[1];
        assert_eq!(
            (bob.username.as_str(), bob.password.as_str()),
            ("robert", "pw q/1")
        );
        assert!(bob.is_sudo);
        assert_eq!(bob.password_hash, None);

        // The next Add user adds again.
        app.open_user_username_input();
        submit(&mut app, PopupKind::UserAddUsername, "carol");
        submit(&mut app, PopupKind::UserAddPassword, "c");
        submit(&mut app, PopupKind::UserAddPasswordConfirm, "c");
        choose(&mut app, 1);
        assert_eq!(app.users.len(), 3);
        assert_eq!(app.users[2].username, "carol");
    }

    #[test]
    fn user_popups_reject_empty_passwords_empty_edits_and_duplicates() {
        let mut app = AppState::new(true);
        app.users = vec![account("eve", true), account("bob", false)];
        submit(&mut app, PopupKind::UserAddUsername, "eve");
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        assert!(
            app.popup_items[0].contains("already exists"),
            "{:?}",
            app.popup_items
        );

        handle_enter(&mut app);
        app.selected_user_index = 1;
        submit(&mut app, PopupKind::UserEditUsername, "eve");
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        handle_enter(&mut app);
        submit(&mut app, PopupKind::UserEditUsername, "");
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        assert_eq!(app.users[1].username, "bob");
        handle_enter(&mut app);
        // Keeping its own name is allowed.
        submit(&mut app, PopupKind::UserEditUsername, "bob");
        assert_eq!(app.popup_kind, Some(PopupKind::UserAddPassword));

        submit(&mut app, PopupKind::UserAddPassword, "");
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        handle_enter(&mut app);
        assert_eq!(app.popup_kind, Some(PopupKind::UserAddPassword));
    }

    #[test]
    fn root_password_with_shell_metacharacters_is_kept_verbatim() {
        let pw = "a$ `id` $(x) \\ \" ' :b";
        let mut app = AppState::new(true);
        submit(&mut app, PopupKind::RootPassword, pw);
        submit(&mut app, PopupKind::RootPasswordConfirm, pw);
        assert_eq!(app.root_password, pw);
        assert_eq!(app.root_password_confirm, pw);
        assert!(!app.popup_open);
    }

    #[test]
    fn root_password_with_line_break_is_rejected_at_confirm() {
        let pw = "x\nroot:y";
        let mut app = AppState::new(true);
        submit(&mut app, PopupKind::RootPassword, pw);
        submit(&mut app, PopupKind::RootPasswordConfirm, pw);
        assert_eq!(app.popup_kind, Some(PopupKind::Info));
        assert!(app.root_password.is_empty());
        assert!(app.root_password_confirm.is_empty());
    }
}
