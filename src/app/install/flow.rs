use crate::app::{AppState, PopupKind};
use crate::common::install_cmd::InstallCmd;
use crate::common::install_stdout::pump_install_stdout;
use crate::common::{InstallLogMsg, InstallOutcome};
use crate::core::credentials;
use crate::core::services::network::NetworkService;
use crate::core::services::sysconfig::SysConfigService;
use crate::core::services::system::SystemService;
use crate::core::storage::planner::{StoragePlanner, luks_credentials_error};
use std::thread;

/// Outcome of the checks `start_install` runs before anything is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstallGate {
    /// A required section is missing or invalid; the message explains what.
    Blocked(String),
    /// The selected desktop needs NetworkManager but another network mode is set.
    NeedsNetworkManager,
    /// Automatic or manual partitioning erases the whole disk and the user has not said yes.
    NeedsEraseConfirm,
    Proceed,
}

/// Pure ordering of the install checks: NetworkManager, then requirements, then the erase
/// confirmation when the disk mode partitions (`erases_disk`) and the user has not confirmed.
fn decide_install_gate(
    needs_nm_switch: bool,
    validation: Option<String>,
    erases_disk: bool,
    erase_confirmed: bool,
) -> InstallGate {
    if needs_nm_switch {
        InstallGate::NeedsNetworkManager
    } else if let Some(msg) = validation {
        InstallGate::Blocked(msg)
    } else if erases_disk && !erase_confirmed {
        InstallGate::NeedsEraseConfirm
    } else {
        InstallGate::Proceed
    }
}

/// Body of the whole-disk erase confirmation for `dev` with `existing` partitions.
fn wipe_confirm_message(dev: &str, existing: usize) -> String {
    let partitions = match existing {
        0 => String::new(),
        1 => "its 1 existing partition and ".into(),
        n => format!("all {n} existing partitions and "),
    };
    format!(
        "Installing erases the entire disk {dev}: {partitions}all data on it are deleted and a \
         new partition table is created. Keeping partitions is not supported. This cannot be \
         undone."
    )
}

/// A device-mapper, RAID or other layer open on top of the target disk or its partitions.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenHolder {
    name: String,
    path: String,
    /// lsblk `TYPE`: `crypt`, `lvm`, `raid1`, `dm`, ...
    kind: String,
}

/// The target disk's block tree from `lsblk -J -o NAME,PATH,TYPE,MOUNTPOINTS <disk>`.
struct TargetTree {
    /// Mounts that the Pre-cleanup section does not remove, as `"<path> at <mountpoint>"`.
    /// Swap and mounts at or below `/mnt` are excluded.
    foreign: Vec<String>,
    /// Every device path in the tree (disk, partitions, LUKS/LVM/RAID layers).
    paths: Vec<String>,
    /// Every layer below the disk that is not a partition. Each keeps the disk busy, so
    /// wiping and repartitioning fail unless Pre-cleanup closes it.
    holders: Vec<OpenHolder>,
}

fn target_tree(lsblk_json: &[u8]) -> Result<TargetTree, String> {
    fn walk(node: &serde_json::Value, depth: usize, tree: &mut TargetTree) {
        let text = |key: &str| node.get(key).and_then(|v| v.as_str()).unwrap_or("");
        let path = node.get("path").and_then(|v| v.as_str()).unwrap_or("?");
        tree.paths.push(path.to_string());
        if depth > 0 && text("type") != "part" {
            tree.holders.push(OpenHolder {
                name: text("name").to_string(),
                path: path.to_string(),
                kind: text("type").to_string(),
            });
        }
        let mountpoints = node.get("mountpoints").and_then(|v| v.as_array());
        for mp in mountpoints.into_iter().flatten().filter_map(|v| v.as_str()) {
            let cleaned_up = mp == "[SWAP]" || mp == "/mnt" || mp.starts_with("/mnt/");
            if !cleaned_up {
                tree.foreign.push(format!("{path} at {mp}"));
            }
        }
        for child in node
            .get("children")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            walk(child, depth + 1, tree);
        }
    }
    let json: serde_json::Value =
        serde_json::from_slice(lsblk_json).map_err(|e| format!("unreadable output: {e}"))?;
    let devices = json
        .get("blockdevices")
        .and_then(|v| v.as_array())
        .ok_or("no blockdevices in output")?;
    if devices.is_empty() {
        return Err("device not found".into());
    }
    if devices.iter().any(|d| d.get("mountpoints").is_none()) {
        return Err("no MOUNTPOINTS column (util-linux too old?)".into());
    }
    if devices.iter().any(|d| d.get("type").is_none()) {
        return Err("no TYPE column".into());
    }
    let mut tree = TargetTree {
        foreign: Vec::new(),
        paths: Vec::new(),
        holders: Vec::new(),
    };
    for d in devices {
        walk(d, 0, &mut tree);
    }
    Ok(tree)
}

/// Layers open on the target that Pre-cleanup does not close: it closes only the planned
/// LUKS mapper names (`/dev/mapper/<name>`), so a leftover of an earlier attempt under
/// another name, or anyone else's mapping, would keep the disk busy after it was wiped.
fn unplanned_holders<'a>(holders: &'a [OpenHolder], planned: &[String]) -> Vec<&'a OpenHolder> {
    holders
        .iter()
        .filter(|h| {
            !(h.kind == "crypt"
                && planned
                    .iter()
                    .any(|name| h.path == format!("/dev/mapper/{name}")))
        })
        .collect()
}

/// The refusal for [`unplanned_holders`], naming each layer and how to close it.
fn unplanned_holders_message(dev: &str, holders: &[&OpenHolder]) -> String {
    let each: Vec<String> = holders
        .iter()
        .map(|h| match h.kind.as_str() {
            "crypt" => format!(
                "the encrypted volume {} ({}; close it with: cryptsetup close {})",
                h.name, h.path, h.name
            ),
            "lvm" => format!(
                "the LVM volume {} ({}; deactivate its volume group with vgchange -an)",
                h.name, h.path
            ),
            kind if kind.starts_with("raid") || kind == "linear" => format!(
                "the RAID array {} ({}; stop it with: mdadm --stop {})",
                h.name, h.path, h.path
            ),
            kind => format!(
                "the {} device {} ({}; remove it with: dmsetup remove {})",
                if kind.is_empty() { "unknown" } else { kind },
                h.name,
                h.path,
                h.name
            ),
        })
        .collect();
    format!(
        "{dev} is in use by {}. The install would erase the disk under it and then fail \
         because the disk is busy; close it first.",
        each.join(", ")
    )
}

/// Mounts at or below `/mnt` whose source is not in `target_paths`, from
/// `findmnt -rn -o SOURCE,TARGET` output. Pre-cleanup runs `umount -R /mnt`, so anything else
/// mounted there would be unmounted or have the new system mounted over it.
fn other_mounts_under_mnt(findmnt_out: &str, target_paths: &[String]) -> Vec<String> {
    findmnt_out
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, target)| *target == "/mnt" || target.starts_with("/mnt/"))
        .filter(|(source, _)| {
            // btrfs sources carry the subvolume: /dev/vda2[/@]
            let device = source.split('[').next().unwrap_or(source);
            !target_paths.iter().any(|p| p == device)
        })
        .map(|(source, target)| format!("{source} at {target}"))
        .collect()
}

/// Turn off swap on the target disk's block tree only.
fn target_swapoff_cmd(target: &str) -> String {
    format!(
        "lsblk -nrpo PATH,MOUNTPOINTS -- '{}' | awk '$2 == \"[SWAP]\" {{print $1}}' \
         | while read -r dev; do swapoff \"$dev\"; done",
        target.replace('\'', "'\\''")
    )
}

/// Close a LUKS mapping left over from an earlier run, but only when the target disk backs
/// it: a mapping of the same name on another disk belongs to the user (the precheck refuses
/// that case, and this guard keeps a later change in the open state from closing it).
fn stale_mapper_close_cmd(target: &str, mapper: &str) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!(
        "if lsblk -nrpo PATH -- {target} | grep -qxF {path}; then \
         cryptsetup close {mapper} 2>/dev/null || true; fi",
        target = quote(target),
        path = quote(&format!("/dev/mapper/{mapper}")),
        mapper = quote(mapper),
    )
}

/// Why the BIOS boot loader must not be installed to `disk` in pre-mounted mode: the disk
/// itself (no partition table) backs a LUKS volume or holds a mounted filesystem. grub-install
/// and `limine bios-install` write the first sectors of the disk, which would destroy the LUKS
/// header or the filesystem after the install had already written the new system.
fn bios_disk_in_use_whole(disk: &str, plan: &crate::core::storage::StoragePlan) -> Option<String> {
    if let Some(vol) = plan.existing_luks.iter().find(|v| v.backing_device == disk) {
        return Some(format!(
            "Bootloader: {disk} is used whole by the LUKS volume {} (no partition table), so \
             the BIOS boot loader cannot be installed to it without destroying the LUKS \
             header. Pick another disk on the Disks screen, or put the volume on a partition.",
            vol.mapper_name
        ));
    }
    plan.mounts
        .iter()
        .find(|m| crate::core::storage::source_device(&m.source) == disk)
        .map(|m| {
            format!(
                "Bootloader: {disk} holds the filesystem mounted at {} directly (no partition \
                 table), so the BIOS boot loader cannot be installed to it without damaging \
                 that filesystem. Pick another disk on the Disks screen.",
                if m.is_swap { "swap" } else { m.target.as_str() }
            )
        })
}

/// Planned mapper names that already exist in `/dev/mapper` without being part of the
/// target's block tree, as `"/dev/mapper/<name>"`.
fn foreign_planned_mappers(
    planned: &[String],
    existing: &[String],
    tree: &[String],
) -> Vec<String> {
    planned
        .iter()
        .filter(|name| existing.iter().any(|e| e == *name))
        .map(|name| format!("/dev/mapper/{name}"))
        .filter(|path| !tree.iter().any(|p| p == path))
        .collect()
}

impl AppState {
    pub fn start_install(&mut self) {
        // Prevent starting a second install while one is already running
        if self.install_running {
            self.debug_log("start_install: rejected, install already running");
            self.open_info_popup("Installation already running. Please wait...".into());
            return;
        }

        // Taken up front so a confirmation never carries over to a later attempt that
        // stopped at another prompt or a validation error.
        let erase_confirmed = std::mem::take(&mut self.pending_wipe_confirm);
        match self.install_gate(erase_confirmed) {
            InstallGate::NeedsNetworkManager => {
                self.popup_kind = Some(crate::core::types::PopupKind::NetworkManagerSwitchConfirm);
                self.popup_open = true;
                self.popup_items = vec![
                    "Switch to NetworkManager and continue".into(),
                    "Cancel (I'll change it manually)".into(),
                ];
                self.popup_visible_indices = vec![0, 1];
                self.popup_selected_visible = 0;
                self.popup_in_search = false;
                self.popup_search_query.clear();
            }
            InstallGate::Blocked(msg) => {
                self.debug_log("start_install: rejected, requirements not met");
                self.open_info_popup(msg);
            }
            InstallGate::NeedsEraseConfirm => {
                // Checked before asking so the user is not asked to erase a disk the install
                // would refuse anyway; select_target_and_run_prechecks repeats it after Yes.
                if let Some(dev) = self.disks_selected_device.clone()
                    && let Some(msg) = self.target_in_use(&dev)
                {
                    self.debug_log(&format!(
                        "start_install: target {dev} in use, not asking to erase"
                    ));
                    self.open_info_popup(msg);
                    return;
                }
                self.debug_log("start_install: waiting for whole-disk erase confirmation");
                self.open_wipe_confirm();
            }
            InstallGate::Proceed => {
                self.debug_log("start_install: starting install flow");
                self.start_install_flow();
            }
        }
    }

    /// Decide what `start_install` does next, in this order: NetworkManager requirement,
    /// install requirements, then the whole-disk erase confirmation (auto/manual modes only,
    /// skipped when `erase_confirmed`).
    ///
    /// On legacy BIOS an invalid bootloader (systemd-boot, EFISTUB) is switched to GRUB for
    /// the checks; the switch is kept only on `Proceed` and reverted otherwise. Secure Boot is
    /// detected again (`secure_boot_override` still wins). No popup is opened and nothing is
    /// started.
    pub(crate) fn install_gate(&mut self, erase_confirmed: bool) -> InstallGate {
        let original_bootloader_index = self.bootloader_index;
        if !self.is_uefi() && matches!(self.bootloader_index, 0 | 2) {
            // GRUB is index 1 in `bootloader_index`.
            self.debug_log(&format!(
                "start_install: legacy detected (uefi=false), switching bootloader_index {} -> 1 (grub)",
                self.bootloader_index
            ));
            self.bootloader_index = 1;
        }

        // Keys can be enrolled from the live system after startup (leaving Setup Mode), so
        // the Secure Boot refusal uses a fresh reading rather than the startup one.
        self.detect_secure_boot_state();

        // Enforced Secure Boot refuses the install whatever the network, so the NetworkManager
        // switch (which changes the network mode) is not offered first.
        let needs_nm_switch = self.secure_boot_issue().is_none()
            && self.active_profile().requires_network_manager()
            && self.network_mode_index != 2;
        // Validation probes the host (findmnt, lsblk), so it only runs when NetworkManager
        // does not stop the install first, as before.
        let validation = if needs_nm_switch {
            None
        } else {
            self.validate_install_requirements()
        };
        let gate = decide_install_gate(
            needs_nm_switch,
            validation,
            self.disks_mode_index != 2,
            erase_confirmed,
        );

        if gate != InstallGate::Proceed && self.bootloader_index != original_bootloader_index {
            self.debug_log(&format!(
                "start_install: reverting bootloader_index {} -> {} (install did not proceed)",
                self.bootloader_index, original_bootloader_index
            ));
            self.bootloader_index = original_bootloader_index;
        }
        gate
    }

    pub fn start_install_flow(&mut self) {
        // Pre-mounted mode (index 2) skips device selection/prechecks — filesystems are ready
        let target = if self.disks_mode_index == 2 {
            self.debug_log("start_install_flow: pre-mounted mode, skipping prechecks");
            String::new()
        } else {
            let Some(t) = self.select_target_and_run_prechecks() else {
                self.debug_log("start_install_flow: target selection/prechecks returned None");
                return;
            };
            t
        };
        let sections = self.build_install_sections(&target);
        self.debug_log(&format!(
            "start_install_flow: target='{}' sections={}",
            target,
            sections.len()
        ));
        if self.dry_run {
            // Simulate the same install UI, but do not execute commands.
            // Stream the plan into the live log with a Dry-Run label.
            self.install_running = true;
            self.install_section_titles = sections.iter().map(|(t, _)| t.clone()).collect();
            self.install_section_done = vec![false; self.install_section_titles.len()];
            self.install_current_section = None;

            let (tx, rx) = std::sync::mpsc::channel::<InstallLogMsg>();
            self.install_log_rx = Some(rx);
            self.install_outcome = None;
            let control = std::sync::Arc::new(crate::common::InstallControl::default());
            self.install_control = Some(control.clone());

            // Resolve absolute log path up-front, honoring env override and ensuring parent exists
            let log_path_buf = if let Ok(custom) = std::env::var("ARCHINSTALL_DRY_RUN_LOG") {
                std::path::PathBuf::from(custom)
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| std::path::PathBuf::from("."))
                    .join("dry-run.log")
            };
            if let Some(parent) = log_path_buf.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let log_path_display = log_path_buf.to_string_lossy().to_string();
            self.debug_log(&format!(
                "dry-run: will write log to {} and stream {} sections",
                log_path_display,
                self.install_section_titles.len()
            ));

            let debug_enabled = self.debug_enabled;
            thread::spawn(move || {
                let debug_tag = "dry-run thread";
                let mut log_file: Option<std::fs::File> = match std::fs::File::create(&log_path_buf)
                {
                    Ok(f) => Some(f),
                    Err(e) => {
                        let _ = tx.send(InstallLogMsg::Line(format!(
                            "WARN: Could not create log file at {log_path_display}: {e}"
                        )));
                        None
                    }
                };
                let send_line = |tx: &std::sync::mpsc::Sender<InstallLogMsg>, s: String| {
                    let _ = tx.send(InstallLogMsg::Line(s));
                };
                let write_log = |file: &mut Option<std::fs::File>, line: &str| {
                    if let Some(f) = file.as_mut() {
                        use std::io::Write as _;
                        let _ = writeln!(f, "{line}");
                    }
                };
                let flush_log = |file: &mut Option<std::fs::File>| {
                    if let Some(f) = file.as_mut() {
                        use std::io::Write as _;
                        let _ = f.flush();
                        let _ = f.sync_all();
                    }
                };
                let dbg = |msg: &str| {
                    if debug_enabled {
                        let now = chrono::Local::now();
                        let ts = now.format("%Y-%m-%d %H:%M:%S");
                        let _ = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open("debug.log")
                            .and_then(|mut f| {
                                use std::io::Write;
                                writeln!(f, "[DEBUG {ts}] {debug_tag}: {msg}")
                            });
                    }
                };

                dbg(&format!(
                    "log path created={}, sections to stream={}",
                    log_path_display,
                    /* sections len not moved here, will infer from loop */ "unknown"
                ));

                let start_msg = "Starting dry-run (no commands will be executed)...".to_string();
                write_log(&mut log_file, &start_msg);
                send_line(&tx, start_msg);
                std::thread::sleep(std::time::Duration::from_millis(15));
                let path_msg = format!("Logging dry-run output to: {log_path_display}");
                write_log(&mut log_file, &path_msg);
                send_line(&tx, path_msg);
                std::thread::sleep(std::time::Duration::from_millis(15));
                let mut outcome = InstallOutcome::Succeeded;
                for (title, cmds) in sections.into_iter() {
                    if control.cancel_requested() {
                        outcome = InstallOutcome::Cancelled;
                        break;
                    }
                    dbg(&format!("section_start: '{}' ({} cmds)", title, cmds.len()));
                    let marker = format!("::section_start::{title}");
                    write_log(&mut log_file, &marker);
                    send_line(&tx, marker);
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    let header = format!("=== {title} ===");
                    write_log(&mut log_file, &header);
                    send_line(&tx, header);
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    for cmd in cmds {
                        let line = format!("[Dry-Run] $ {}", cmd.for_log());
                        write_log(&mut log_file, &line);
                        send_line(&tx, line);
                        let full = cmd.for_full_log();
                        if full != cmd.for_log() {
                            write_log(&mut log_file, &format!("[Dry-Run]   full step: {full}"));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                    let done = format!("::section_done::{title}");
                    dbg(&format!("section_done: '{title}'"));
                    write_log(&mut log_file, &done);
                    send_line(&tx, done);
                    write_log(&mut log_file, "");
                    send_line(&tx, String::new());
                    flush_log(&mut log_file);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                write_log(&mut log_file, &format!("Dry-run ended: {outcome:?}"));
                flush_log(&mut log_file);
                let _ = tx.send(InstallLogMsg::Finished(outcome));
                dbg("thread exiting normally");
            });
            return;
        }
        // Launch background installer and keep TUI running with live logs
        self.install_running = true;
        self.install_section_titles = sections.iter().map(|(t, _)| t.clone()).collect();
        self.install_section_done = vec![false; self.install_section_titles.len()];
        self.install_current_section = None;

        let (tx, rx) = std::sync::mpsc::channel::<InstallLogMsg>();
        self.install_log_rx = Some(rx);
        self.install_outcome = None;
        let control = std::sync::Arc::new(crate::common::InstallControl::default());
        self.install_control = Some(control.clone());

        let debug_enabled = self.debug_enabled;
        self.debug_log(&format!(
            "install thread: spawning (sections={})",
            self.install_section_titles.len()
        ));
        thread::spawn(move || run_install_thread(sections, tx, control, debug_enabled));
    }

    fn select_target_and_run_prechecks(&mut self) -> Option<String> {
        let target = match &self.disks_selected_device {
            Some(p) => p.clone(),
            None => {
                self.debug_log("select_target_and_run_prechecks: no target selected");
                self.open_info_popup("No target disk selected.".into());
                return None;
            }
        };
        self.debug_log(&format!(
            "select_target_and_run_prechecks: target='{target}'"
        ));

        if let Some(msg) = self.target_in_use(&target) {
            self.debug_log(&format!(
                "select_target_and_run_prechecks: target {target} in use"
            ));
            self.open_info_popup(msg);
            return None;
        }

        Some(target)
    }

    /// Ask before any auto/manual install, because both recreate the partition table of the
    /// selected disk. Answering Yes re-enters `start_install` with the confirmation set.
    fn open_wipe_confirm(&mut self) {
        let dev = self
            .disks_selected_device
            .clone()
            .unwrap_or_else(|| "the selected disk".into());
        let existing = self.existing_partition_count(&dev);
        self.show_wipe_confirm(&dev, existing);
    }

    fn show_wipe_confirm(&mut self, dev: &str, existing: usize) {
        self.wipe_confirm_message = wipe_confirm_message(dev, existing);
        self.popup_kind = Some(PopupKind::WipeConfirm);
        self.popup_open = true;
        self.popup_items = vec![format!("Yes, erase {dev} and install"), "No, cancel".into()];
        self.popup_visible_indices = vec![0, 1];
        // Destructive and irreversible, so the safe answer is preselected.
        self.popup_selected_visible = 1;
        self.popup_in_search = false;
        self.popup_search_query.clear();
    }

    fn validate_install_requirements(&self) -> Option<String> {
        let mut issues: Vec<String> = Vec::new();

        // Locales: keyboard, language, encoding must not be <none>
        let kb = self.current_keyboard_layout();
        let lang = self.current_locale_language();
        let enc = self.current_locale_encoding();
        if kb == "<none>" || lang == "<none>" || enc == "<none>" {
            issues.push("Locales are not fully set (keyboard, language, encoding).".into());
        } else if let Some(charset) = self.locale_language_to_encoding.get(&lang)
            && *charset != enc
        {
            // locale.gen pairs each locale with one charset, which is what gets generated.
            let base = lang.split(['.', '@']).next().unwrap_or(&lang);
            let alternative = self
                .locale_language_to_encoding
                .iter()
                .find(|(l, c)| **c == enc && l.split(['.', '@']).next() == Some(base))
                .map(|(l, _)| format!(", or choose the locale {l}"))
                .unwrap_or_default();
            issues.push(format!(
                "Locales: {lang} is generated with the {charset} encoding, not {enc}. \
                 Select the {charset} encoding{alternative}."
            ));
        }

        if self.network_mode_index == 1
            && let Some(e) = crate::core::network_input::manual_configs_error(&self.network_configs)
        {
            issues.push(e);
        }

        // Packages come from the selected regions, the custom servers, or both.
        if self.mirrors_regions_selected.is_empty() && self.mirrors_custom_servers.is_empty() {
            issues.push("Mirrors & Repositories: select a region or add a custom server.".into());
        }
        // Custom repositories end up in the effective pacman.conf; packages are not looked up
        // here (no database refresh before the user confirms the install).
        issues.extend(self.repository_errors());

        // Disk partitioning target device must be selected (pre-mounted mode skips partitioning
        // but BIOS GRUB still needs a whole-disk target for grub-install --target=i386-pc).
        if self.disks_mode_index != 2 && self.disks_selected_device.is_none() {
            issues.push("Disk partitioning: target device is not selected.".into());
        }
        if self.disks_mode_index == 2
            && (self.bootloader_index == 1 || self.bootloader_index == 3)
            && !self.is_uefi()
        {
            let from_mount = crate::core::services::bootloader::BootloaderService::disk_for_block_device_behind_mnt_root();
            let from_ui = self
                .disks_selected_device
                .as_deref()
                .filter(|s| !s.is_empty());
            if let Some(disk) = from_mount.as_deref().or(from_ui)
                && let Ok(plan) = StoragePlanner::compile(self)
                && let Some(issue) = bios_disk_in_use_whole(disk, &plan)
            {
                issues.push(issue);
            }
            if from_mount.is_none() && from_ui.is_none() {
                issues.push(
                    "Pre-mounted mode with BIOS GRUB or Limine needs a whole-disk device for the \
                     bootloader (grub-install / limine bios-install): either mount root at /mnt on \
                     a resolvable block device (findmnt/lsblk), or pick a target disk on the Disks \
                     screen."
                        .into(),
                );
            }
        }
        if self.bootloader_index == 0 && !self.is_uefi() {
            issues.push(
                "systemd-boot requires UEFI firmware. In BIOS/legacy mode, choose GRUB.".into(),
            );
        }
        if self.bootloader_index == 2 && !self.is_uefi() {
            issues.push(
                "Efistub (experimental) requires UEFI firmware. In BIOS/legacy mode, choose GRUB or Limine."
                    .into(),
            );
        }
        if let Some(issue) = self.secure_boot_issue() {
            issues.push(issue.into());
        }

        // The hostname, timezone and package names are written into target files and
        // command lines; a loaded configuration bypasses the input popups.
        if self.hostname_value.trim().is_empty() {
            issues.push("Hostname is not set.".into());
        } else if let Some(e) = crate::core::identifiers::hostname_error(&self.hostname_value) {
            issues.push(format!("{e}."));
        }
        if !self.timezone_value.trim().is_empty()
            && let Some(e) = crate::core::identifiers::timezone_error(&self.timezone_value)
        {
            issues.push(format!("{e}."));
        }
        for name in crate::core::services::system::SystemService::pacstrap_packages(self) {
            if let Some(e) = crate::core::identifiers::package_name_error(&name) {
                issues.push(format!("{e}."));
            }
        }

        // Root password must be provided and confirmed
        if self.root_password.trim().is_empty() || self.root_password_confirm.trim().is_empty() {
            issues.push("Root password is not set.".into());
        } else if self.root_password != self.root_password_confirm {
            issues.push("Root passwords do not match.".into());
        } else if let Some(e) = credentials::password_error(&self.root_password) {
            issues.push(format!("Root password: {e}."));
        }

        // At least one user must be configured
        if self.users.is_empty() {
            issues.push("At least one user account must be added.".into());
        }
        // Names and passwords become `user:password` chpasswd lines and useradd arguments.
        // Every listed account must be usable: the user-setup plan would skip an empty name,
        // and useradd leaves an account without a password locked.
        for (i, user) in self.users.iter().enumerate() {
            if let Some(e) = credentials::username_error(&user.username) {
                if user.username.is_empty() {
                    issues.push(format!("User #{}: {e}.", i + 1));
                } else {
                    issues.push(format!("User '{}': {e}.", user.username));
                }
                continue;
            }
            if self.users[..i].iter().any(|u| u.username == user.username) {
                issues.push(format!(
                    "User '{}' is listed more than once.",
                    user.username
                ));
            }
            if user.password.is_empty() {
                issues.push(format!(
                    "User '{}' has no password. Saved configurations do not keep passwords; \
                     set one with Edit user.",
                    user.username
                ));
            } else if let Some(e) = credentials::password_error(&user.password) {
                issues.push(format!("User '{}' password: {e}.", user.username));
            }
        }

        // Timezone must be non-empty
        if self.timezone_value.trim().is_empty() {
            issues.push("Timezone is not set.".into());
        }

        // Desktop environments that require NetworkManager
        let needs_nm = self.active_profile().requires_network_manager();
        if needs_nm && self.network_mode_index != 2 {
            issues.push(
                "Desktop selection (KDE/GNOME) requires NetworkManager (Network Configuration)."
                    .into(),
            );
        }

        // LUKS credentials must be confirmed before any destructive section runs.
        let luks_issue = luks_credentials_error(self);
        if let Some(e) = &luks_issue {
            issues.push(format!("Disk encryption: {}", e.message));
        }

        // Pre-flight storage plan validation
        if let Err(errors) = StoragePlanner::compile(self) {
            for e in errors.iter().filter(|e| Some(*e) != luks_issue.as_ref()) {
                issues.push(format!("Storage: {}", e.message));
            }
        }

        if issues.is_empty() {
            self.debug_log("validate_install_requirements: ok (no issues)");
            None
        } else {
            self.debug_log(&format!(
                "validate_install_requirements: issues_found={}",
                issues.len()
            ));
            Some(format!(
                "Please complete the following before installing:\n- {}",
                issues.join("\n- ")
            ))
        }
    }

    fn build_install_sections(&self, target: &str) -> Vec<(String, Vec<InstallCmd>)> {
        let mut sections: Vec<(String, Vec<InstallCmd>)> = Vec::new();

        // Compile the storage plan (validated at start_install time, safe to unwrap-or here)
        let storage_plan = match StoragePlanner::compile(self) {
            Ok(plan) => plan,
            Err(errors) => {
                let msg = errors
                    .iter()
                    .map(|e| e.message.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                self.debug_log(&format!(
                    "build_install_sections: storage plan failed: {msg}"
                ));
                return vec![(
                    "Error".into(),
                    vec![InstallCmd::shell(format!(
                        "echo 'Storage plan error: {msg}'"
                    ))],
                )];
            }
        };

        // Pre-cleanup to avoid device busy if re-running installer or previous mounts exist.
        // Skip for pre-mounted mode — the user's mounts must stay intact.
        if storage_plan.mode != crate::core::storage::StorageMode::PreMounted {
            // Only the target's swap: the live system's own swap (zram on the ISO) stays on.
            // The precheck refused anything not on the target under /mnt, so this unmount
            // only removes leftovers of an earlier run.
            let mut cleanup_cmds = vec![
                InstallCmd::shell(target_swapoff_cmd(target)),
                InstallCmd::shell("umount -R /mnt 2>/dev/null || true"),
            ];
            for mapper in storage_plan.luks_mapper_names() {
                cleanup_cmds.push(InstallCmd::shell(stale_mapper_close_cmd(target, &mapper)));
            }
            cleanup_cmds.push(InstallCmd::shell("udevadm settle || true"));
            sections.push(("Pre-cleanup".into(), cleanup_cmds));
        }

        let part_cmds = storage_plan.partition_commands();
        if !part_cmds.is_empty() {
            sections.push(("Partitioning".into(), part_cmds));
        }

        let stack_cmds = storage_plan.stack_setup_commands();
        if !stack_cmds.is_empty() {
            sections.push(("Volume stack setup (LVM/RAID)".into(), stack_cmds));
        }

        let mount_cmds = storage_plan
            .mount_commands()
            .into_iter()
            .map(InstallCmd::shell)
            .collect::<Vec<_>>();
        if !mount_cmds.is_empty() {
            sections.push(("Mounting".into(), mount_cmds));
        }

        // After mounting: the target's /mnt/etc must be the mounted root, not the live
        // system's directory that the mounts would hide.
        sections.push((
            "Mirrors & Repos".into(),
            self.build_mirrors_plan()
                .into_iter()
                .map(InstallCmd::shell)
                .collect(),
        ));
        sections.push((
            "System pre-install".into(),
            SystemService::build_pre_install_plan(self),
        ));
        sections.push((
            "System package installations".into(),
            SystemService::build_pacstrap_plan(self, &storage_plan)
                .commands
                .into_iter()
                .map(InstallCmd::shell)
                .collect(),
        ));

        let fstab_cmds = storage_plan
            .fstab_check_commands()
            .into_iter()
            .map(InstallCmd::shell)
            .collect::<Vec<_>>();
        if !fstab_cmds.is_empty() {
            sections.push(("fstab and checks".into(), fstab_cmds));
        }

        sections.push((
            "System configuration".into(),
            SysConfigService::build_plan(self, &storage_plan).commands,
        ));
        sections.push((
            "Network configuration".into(),
            NetworkService::build_plan(self)
                .commands
                .into_iter()
                .map(InstallCmd::shell)
                .collect(),
        ));
        let bootloader_disk =
            crate::core::services::bootloader::BootloaderService::effective_bios_grub_disk(
                self, target,
            );
        sections.push((
            "Bootloader setup".into(),
            crate::core::services::bootloader::BootloaderService::build_plan(
                self,
                &bootloader_disk,
                &storage_plan,
            )
            .commands
            .into_iter()
            .map(InstallCmd::shell)
            .collect(),
        ));
        sections.push((
            "User setup".into(),
            crate::core::services::usersetup::UserSetupService::build_plan(self).commands,
        ));
        // Log assembled sections summary
        let summary: String = sections
            .iter()
            .map(|(name, cmds)| format!("{}({})", name, cmds.len()))
            .collect::<Vec<_>>()
            .join(", ");
        self.debug_log(&format!(
            "build_install_sections: count={} [{}]",
            sections.len(),
            summary
        ));
        sections
    }

    // Background thread streams logs into AppState via mpsc

    /// Why `dev` must not be erased, or `None` when nothing on it is in use.
    ///
    /// Walks the whole block tree below the disk (partitions, LUKS, LVM, RAID) and refuses on
    /// any mount outside `/mnt`, on anything from another device mounted at or below `/mnt`,
    /// and when a probe fails. The target's own mounts under `/mnt` and its swap are left to
    /// the Pre-cleanup section, so rerunning after a failed install still works.
    fn target_in_use(&self, dev: &str) -> Option<String> {
        let json = match &self.target_lsblk_override {
            Some(json) => Ok(json.clone().into_bytes()),
            None => std::process::Command::new("lsblk")
                .args(["-J", "-o", "NAME,PATH,TYPE,MOUNTPOINTS", "--", dev])
                .output()
                .map_err(|e| e.to_string())
                .and_then(|out| {
                    if out.status.success() {
                        Ok(out.stdout)
                    } else {
                        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
                    }
                }),
        };
        let tree = json.and_then(|bytes| target_tree(&bytes));
        let under_mnt = tree.as_ref().map_err(String::clone).and_then(|tree| {
            let listing = match &self.mnt_findmnt_override {
                Some(listing) => listing.clone(),
                None => std::process::Command::new("findmnt")
                    .args(["-rn", "-o", "SOURCE,TARGET"])
                    .output()
                    .map_err(|e| format!("findmnt: {e}"))
                    .and_then(|out| {
                        if out.status.success() {
                            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
                        } else {
                            Err(format!("findmnt exited with {}", out.status))
                        }
                    })?,
            };
            Ok(other_mounts_under_mnt(&listing, &tree.paths))
        });
        let planned = self.planned_mapper_names();
        let taken_mappers = tree
            .as_ref()
            .map(|tree| self.foreign_planned_mappers(&planned, &tree.paths))
            .unwrap_or_default();
        let unplanned = tree
            .as_ref()
            .map(|tree| unplanned_holders(&tree.holders, &planned))
            .unwrap_or_default();
        match (&tree, under_mnt) {
            (Ok(_), Ok(_)) if !taken_mappers.is_empty() => Some(format!(
                "{} already exists and is not on {dev}. The install would open its LUKS \
                 volume under that name; close it first (cryptsetup close).",
                taken_mappers.join(", ")
            )),
            (Ok(tree), Ok(_)) if !tree.foreign.is_empty() => Some(format!(
                "Device {dev} is in use: {}. Unmount it before installing.",
                tree.foreign.join(", ")
            )),
            (Ok(_), Ok(_)) if !unplanned.is_empty() => {
                Some(unplanned_holders_message(dev, &unplanned))
            }
            (Ok(_), Ok(other)) if !other.is_empty() => Some(format!(
                "Something that is not on {dev} is mounted under /mnt: {}. The install \
                 unmounts /mnt before partitioning; unmount it yourself first.",
                other.join(", ")
            )),
            (Ok(_), Ok(_)) => None,
            (Err(e), _) => {
                self.debug_log(&format!("target_in_use: probe failed for {dev}: {e}"));
                Some(format!(
                    "Could not check whether {dev} is in use ({e}). Installing would erase \
                     it, so the install is stopped."
                ))
            }
            (_, Err(e)) => {
                self.debug_log(&format!("target_in_use: probe failed for {dev}: {e}"));
                Some(format!(
                    "Could not check whether {dev} is in use ({e}). Installing would erase \
                     it, so the install is stopped."
                ))
            }
        }
    }

    /// The LUKS mapper names the plan opens (and Pre-cleanup closes). A plan that does not
    /// compile has none; the install gate reports its errors.
    fn planned_mapper_names(&self) -> Vec<String> {
        StoragePlanner::compile(self)
            .map(|plan| plan.luks_mapper_names())
            .unwrap_or_default()
    }

    /// See [`foreign_planned_mappers`].
    fn foreign_planned_mappers(&self, planned: &[String], tree_paths: &[String]) -> Vec<String> {
        let existing = match &self.existing_mappers_override {
            Some(names) => names.clone(),
            None => planned
                .iter()
                .filter(|name| std::fs::symlink_metadata(format!("/dev/mapper/{name}")).is_ok())
                .cloned()
                .collect(),
        };
        foreign_planned_mappers(planned, &existing, tree_paths)
    }

    pub(crate) fn is_uefi(&self) -> bool {
        if let Some(v) = self.firmware_uefi_override {
            return v;
        }
        std::path::Path::new("/sys/firmware/efi").exists()
    }

    fn build_mirrors_plan(&self) -> Vec<String> {
        let mut cmds: Vec<String> = Vec::new();

        cmds.push("install -d /etc/pacman.d".into());

        // Collect selected regions (as shown to user) and try to extract country codes (2-letter)
        let mut country_args: Vec<String> = Vec::new();
        for &idx in self.mirrors_regions_selected.iter() {
            if let Some(line) = self.mirrors_regions_options.get(idx) {
                // Try to find a 2-letter uppercase token (country code)
                let mut code: Option<String> = None;
                for tok in line.split_whitespace() {
                    if tok.len() == 2 && tok.chars().all(|c| c.is_ascii_uppercase()) {
                        code = Some(tok.to_string());
                        break;
                    }
                }
                if let Some(c) = code {
                    country_args.push(format!("-c \"{c}\""));
                } else {
                    // Fallback: use the line up to the first double space as the country name
                    let name = line.split("  ").next().unwrap_or(line).trim().to_string();
                    if !name.is_empty() {
                        country_args.push(format!("-c \"{}\"", name.replace('"', "\\\"")));
                    }
                }
            }
        }

        let has_regions = !country_args.is_empty();
        let has_custom_servers = !self.mirrors_custom_servers.is_empty();

        // The live system's mirrorlist is built first, because pacstrap downloads with it.
        // Custom servers come first, then the region mirrors.
        if has_custom_servers {
            let lines = self
                .mirrors_custom_servers
                .iter()
                .map(|url| format!("'{}'", format!("Server = {url}").replace('\'', "'\\''")))
                .collect::<Vec<_>>()
                .join(" ");
            cmds.push(format!("printf '%s\\n' {lines} > /etc/pacman.d/mirrorlist"));
        }
        if has_regions {
            // Prefer the latest HTTPS mirrors, sorted by rate; --verbose shows progress.
            let reflector_cmd = format!(
                "reflector --verbose --protocol https --latest 20 --sort rate {}",
                country_args.join(" ")
            );
            if has_custom_servers {
                cmds.push(format!(
                    "{reflector_cmd} --save /etc/pacman.d/mirrorlist.ai.tmp"
                ));
                cmds.push("cat /etc/pacman.d/mirrorlist.ai.tmp >> /etc/pacman.d/mirrorlist".into());
                cmds.push("rm -f /etc/pacman.d/mirrorlist.ai.tmp".into());
            } else {
                cmds.push(format!("{reflector_cmd} --save /etc/pacman.d/mirrorlist"));
            }
        }
        // With neither, the ISO's own mirrorlist is used as it is. The target gets its copy
        // after pacstrap (see build_pacstrap_plan); writing it here, before pacman-mirrorlist
        // is installed, left pacman's version as mirrorlist.pacnew.

        cmds
    }
}

/// A panic in the install thread is a failed install, reported with the panic's message.
fn panic_outcome(payload: &(dyn std::any::Any + Send)) -> InstallOutcome {
    let what = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into());
    InstallOutcome::Failed(format!("internal error in the installer: {what}"))
}

/// Runs the install steps in order and ends with exactly one `Finished` message: the first
/// failing step makes the run `Failed`, a stop request `Cancelled`, and a panic in this
/// thread `Failed` with the panic text. Each step is reaped before the next one starts.
pub(crate) fn run_install_thread(
    sections: Vec<(String, Vec<InstallCmd>)>,
    tx: std::sync::mpsc::Sender<InstallLogMsg>,
    control: std::sync::Arc<crate::common::InstallControl>,
    debug_enabled: bool,
) {
    // Lightweight formatter to compact pacstrap logs
    struct LogFormatter {
        dl_count: usize,
        inst_count: usize,
        total_pkgs: Option<usize>,
    }
    impl LogFormatter {
        fn new() -> Self {
            Self {
                dl_count: 0,
                inst_count: 0,
                total_pkgs: None,
            }
        }
        // Returns true if the line was consumed (i.e., do not forward raw)
        fn handle_line<F: FnMut(String)>(&mut self, line: &str, mut send: F) -> bool {
            let t = line.trim_start();
            // Parse total package hint: "Packages (780) ..."
            if self.total_pkgs.is_none() && t.starts_with("Packages (") {
                // extract number until ')'
                if let Some(end) = t.find(')')
                    && let Some(start) = t.find('(')
                {
                    let num = &t[start + 1..end];
                    if let Ok(n) = num.trim().parse::<usize>() {
                        self.total_pkgs = Some(n);
                    }
                }
                // still forward the header line
                return false;
            }

            // Match downloading lines: "<pkg> ... downloading..."
            if t.ends_with("downloading...") {
                self.dl_count += 1;
                // Show every 20th download to reduce noise
                if self.dl_count.is_multiple_of(20) {
                    if let Some(total) = self.total_pkgs {
                        send(format!("Downloading: {} / {}", self.dl_count, total));
                    } else {
                        send(format!("Downloading: {} packages", self.dl_count));
                    }
                }
                return true; // consume raw line
            }

            // Match installing lines: "installing <pkg>..."
            let ti = t.to_lowercase();
            if ti.starts_with("installing ") {
                self.inst_count += 1;
                // Show every 10th install
                if self.inst_count.is_multiple_of(10) {
                    if let Some(total) = self.total_pkgs {
                        send(format!("Installing: {} / {}", self.inst_count, total));
                    } else {
                        send(format!("Installing: {} packages", self.inst_count));
                    }
                }
                return true; // consume raw line
            }

            false
        }
        fn flush<F: FnMut(String)>(&self, mut send: F) {
            if self.dl_count > 0 {
                if let Some(total) = self.total_pkgs {
                    send(format!("Downloaded: {} / {}", self.dl_count, total));
                } else {
                    send(format!("Downloaded: {} packages", self.dl_count));
                }
            }
            if self.inst_count > 0 {
                if let Some(total) = self.total_pkgs {
                    send(format!("Installed: {} / {}", self.inst_count, total));
                } else {
                    send(format!("Installed: {} packages", self.inst_count));
                }
            }
        }
    }

    let debug_tag = "install thread";
    let dbg = |msg: &str| {
        if debug_enabled {
            let now = chrono::Local::now();
            let ts = now.format("%Y-%m-%d %H:%M:%S");
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("debug.log")
                .and_then(|mut f| {
                    use std::io::Write;
                    writeln!(f, "[DEBUG {ts}] {debug_tag}: {msg}")
                });
        }
    };
    let thread_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let send = |tx: &std::sync::mpsc::Sender<InstallLogMsg>, s: String| {
            let _ = tx.send(InstallLogMsg::Line(s));
        };
        // A failed step after a stop request is the stop, not a failure.
        let failed = |reason: String| {
            if control.cancel_requested() {
                InstallOutcome::Cancelled
            } else {
                send(&tx, reason.clone());
                InstallOutcome::Failed(reason)
            }
        };

        send(&tx, "Starting installation...".to_string());
        dbg(
            "env: TERM=dumb NO_COLOR=1 PACMAN_COLOR=never SYSTEMD_PAGER=cat SYSTEMD_COLORS=0 PAGER=cat LESS=FRX",
        );
        for (title, cmds) in sections.into_iter() {
            dbg(&format!("section_start: '{}' ({} cmds)", title, cmds.len()));
            send(&tx, format!("::section_start::{title}"));
            send(&tx, format!("=== {title} ==="));
            for cmd in cmds {
                if control.cancel_requested() {
                    return InstallOutcome::Cancelled;
                }
                let red = cmd.for_log();
                send(&tx, format!("$ {red}"));
                dbg(&format!("spawn: '{}'", cmd.for_full_log()));
                // Force all output through our pipe using `script` to avoid /dev/tty writes.
                // -q: quiet (no start/stop banner), -f: flush, -e: return child status, -c: command
                let (mut child, output) = match cmd.spawn_logged() {
                    Ok(spawned) => spawned,
                    Err(e) => {
                        dbg(&format!("failed to spawn: {red} ({e})"));
                        return failed(format!("Failed to spawn: {red} ({e})"));
                    }
                };
                control.track(child.id());
                if let Err(e) = cmd.write_secret_to_stdin(&mut child) {
                    dbg(&format!("stdin error: {red} ({e})"));
                    // stdin is closed by now, so the step ends; reap it.
                    control.untrack();
                    let _ = child.wait();
                    control.wait_for_stopped_steps(std::time::Duration::from_secs(10));
                    return failed(format!("Failed to write stdin: {red} ({e})"));
                }
                let thin_pacstrap = cmd.is_thin_pacstrap();
                let mut fmt = LogFormatter::new();
                let mut line_buf = String::new();
                let mut byte_buf = Vec::new();
                let mut scratch = [0u8; 4096];
                if let Err(e) = pump_install_stdout(
                    output,
                    &mut line_buf,
                    &mut byte_buf,
                    &mut scratch,
                    |raw| {
                        let clean = crate::common::utils::sanitize_terminal_output_line(raw);
                        if clean.is_empty() {
                            return;
                        }
                        if thin_pacstrap {
                            let mut sent = false;
                            if fmt.handle_line(&clean, |msg| {
                                sent = true;
                                send(&tx, msg);
                            }) {
                                return;
                            }
                            if sent {
                                return;
                            }
                        }
                        send(&tx, clean);
                    },
                    |clean| {
                        let _ = tx.send(InstallLogMsg::ReplaceLastLine(clean.to_string()));
                    },
                ) {
                    dbg(&format!("error reading step output: {e}"));
                }
                if thin_pacstrap {
                    fmt.flush(|msg| send(&tx, msg));
                }
                control.untrack();
                let status = child.wait();
                if control.cancel_requested()
                    && !control.wait_for_stopped_steps(std::time::Duration::from_secs(10))
                {
                    send(
                        &tx,
                        "Processes of the stopped step ignored SIGTERM for 10 s and were killed."
                            .into(),
                    );
                }
                match status {
                    Ok(st) if st.success() => {}
                    Ok(st) => {
                        let code = st.code().unwrap_or(-1);
                        dbg(&format!("command failed (exit {code}): {red}"));
                        return failed(format!("Command failed (exit {code}): {red}"));
                    }
                    Err(e) => {
                        dbg(&format!("failed to wait: {red} ({e})"));
                        return failed(format!("Failed to wait: {red} ({e})"));
                    }
                }
            }
            dbg(&format!("section_done: '{title}'"));
            send(&tx, format!("::section_done::{title}"));
            send(&tx, String::new());
        }
        InstallOutcome::Succeeded
    }));
    let outcome = thread_result.unwrap_or_else(|panic| {
        dbg("thread panicked");
        panic_outcome(panic.as_ref())
    });
    dbg(&format!("thread exiting: {outcome:?}"));
    let _ = tx.send(InstallLogMsg::Finished(outcome));
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use crate::core::storage::PartitionRole;
    use crate::core::storage::planner::StoragePlanner;

    /// Markers taken from a shell-hostile password; none may appear in a shell step.
    const HOSTILE_PW: &str = "a$HOME b`id`c$(touch /tmp/pwned)d\\e\"f'g:h i";

    #[test]
    fn no_install_section_puts_a_secret_in_a_shell_step() {
        for dry_run in [false, true] {
            let mut state = AppState::new(dry_run);
            state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
            state.disks_selected_device = Some("/dev/sda".into());
            state.firmware_uefi_override = Some(true);
            state.root_password = HOSTILE_PW.into();
            state.root_password_confirm = HOSTILE_PW.into();
            state.disk_encryption_type_index = 1;
            state.disk_encryption_password = format!("luks-{HOSTILE_PW}");
            state.disk_encryption_password_confirm = format!("luks-{HOSTILE_PW}");
            state.users.push(crate::core::types::UserAccount {
                username: "eve".into(),
                password: format!("user-{HOSTILE_PW}"),
                password_hash: None,
                is_sudo: true,
            });
            let sections = state.build_install_sections("/dev/sda");
            assert!(
                sections.iter().all(|(name, _)| name != "Error"),
                "storage plan must compile: {sections:?}"
            );
            let mut structured = 0;
            for (name, cmds) in &sections {
                for cmd in cmds {
                    let Some(shell) = cmd.as_shell() else {
                        structured += 1;
                        continue;
                    };
                    for marker in ["pwned", "$HOME b", "chpasswd"] {
                        assert!(!shell.contains(marker), "{name}: {shell}");
                    }
                }
            }
            assert!(
                structured >= 3,
                "expected LUKS and chpasswd steps: {sections:?}"
            );
        }
    }

    fn luks_state() -> AppState {
        let mut state = AppState::new(true);
        state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        state.firmware_uefi_override = Some(true);
        state.secure_boot_override = Some(crate::core::types::SecureBootState::Disabled);
        state.disks_selected_device = Some("/dev/sda".into());
        state.disk_encryption_type_index = 1;
        state
    }

    fn luks_issue(state: &AppState) -> Option<String> {
        let msg = state.validate_install_requirements().unwrap_or_default();
        msg.lines()
            .find(|l| l.to_lowercase().contains("passphrase"))
            .map(str::to_string)
    }

    #[test]
    fn validation_rejects_luks_without_passphrase() {
        let state = luks_state();
        let issue = luks_issue(&state).expect("missing LUKS passphrase must be reported");
        assert!(issue.contains("Disk Encryption"), "{issue}");
        let msg = state.validate_install_requirements().unwrap();
        assert_eq!(
            msg.lines().filter(|l| l.contains("passphrase")).count(),
            1,
            "credential issue must be reported once, not again as a Storage issue: {msg}"
        );
    }

    #[test]
    fn validation_rejects_luks_with_mismatched_confirmation() {
        let mut state = luks_state();
        state.disk_encryption_password = "a".into();
        state.disk_encryption_password_confirm = "b".into();
        assert!(luks_issue(&state).is_some());
    }

    #[test]
    fn validation_rejects_manual_encrypt_without_passphrase() {
        let mut state = AppState::new(true);
        state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        state.disks_mode_index = 1;
        state.disks_selected_device = Some("/dev/sda".into());
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some("ROOT".into()),
                fs: Some("ext4".into()),
                start: Some("1048576".into()),
                size: Some("100%".into()),
                mountpoint: Some("/".into()),
                encrypt: Some(true),
                ..Default::default()
            });
        assert!(luks_issue(&state).is_some());
    }

    #[test]
    fn validation_reports_efistub_layout_error_alongside_missing_passphrase() {
        let mut state = AppState::new(true);
        state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        state.disks_mode_index = 1;
        state.disks_selected_device = Some("/dev/sda".into());
        state.firmware_uefi_override = Some(true);
        state.bootloader_index = 2;
        state.uki_enabled = false;
        let part = |role: &str, fs: &str, start: &str, size: &str, mp: &str, encrypt| {
            crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some(role.into()),
                fs: Some(fs.into()),
                start: Some(start.into()),
                size: Some(size.into()),
                mountpoint: Some(mp.into()),
                encrypt: Some(encrypt),
                ..Default::default()
            }
        };
        state.disks_partitions = vec![
            part("EFI", "fat32", "1048576", "1073741824", "/efi", false),
            part("ROOT", "ext4", "1074790400", "100%", "/", true),
        ];

        let msg = state.validate_install_requirements().unwrap();
        assert!(
            msg.contains("requires the ESP mounted at /boot"),
            "Efistub layout error must not be hidden by the credential error: {msg}"
        );
        assert_eq!(
            msg.lines().filter(|l| l.contains("passphrase")).count(),
            1,
            "{msg}"
        );
    }

    fn manual_uefi_state_with_esp_at(esp: &str, bootloader: usize, uki: bool) -> AppState {
        manual_state_with_esp_at(esp, bootloader, uki, true)
    }

    fn manual_state_with_esp_at(esp: &str, bootloader: usize, uki: bool, uefi: bool) -> AppState {
        let mut state = AppState::new(true);
        state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        state.disks_mode_index = 1;
        state.disks_selected_device = Some("/dev/sda".into());
        state.firmware_uefi_override = Some(uefi);
        state.bootloader_index = bootloader;
        state.uki_enabled = uki;
        state.secure_boot_override = Some(crate::core::types::SecureBootState::Disabled);
        let part = |role: &str, fs: &str, start: &str, size: &str, mp: &str| {
            crate::core::types::DiskPartitionSpec {
                name: Some("/dev/sda".into()),
                role: Some(role.into()),
                fs: Some(fs.into()),
                start: Some(start.into()),
                size: Some(size.into()),
                mountpoint: Some(mp.into()),
                encrypt: Some(false),
                ..Default::default()
            }
        };
        state.disks_partitions = vec![
            part("EFI", "fat32", "2097152", "1073741824", esp),
            part("ROOT", "ext4", "1075838976", "100%", "/"),
        ];
        if !uefi {
            // GRUB and Limine on a BIOS machine with a GPT disk need a BIOS boot partition.
            state.disks_partitions.insert(
                0,
                crate::core::types::DiskPartitionSpec {
                    name: Some("/dev/sda".into()),
                    role: Some("BIOS_BOOT".into()),
                    start: Some("1048576".into()),
                    size: Some("1048576".into()),
                    ..Default::default()
                },
            );
        }
        state
    }

    fn esp_layout_issue(state: &AppState) -> Option<String> {
        state
            .validate_install_requirements()
            .unwrap_or_default()
            .lines()
            .find(|l| l.contains("requires the ESP mounted at /boot"))
            .map(str::to_string)
    }

    #[test]
    fn non_uki_sdboot_and_limine_are_rejected_with_esp_at_efi() {
        for (bootloader, name) in [(0, "systemd-boot"), (3, "Limine")] {
            let issue = esp_layout_issue(&manual_uefi_state_with_esp_at("/efi", bootloader, false))
                .unwrap_or_else(|| panic!("{name} without UKI at /efi must be rejected"));
            assert!(issue.contains(&format!("{name} without UKI")), "{issue}");
            assert!(issue.contains("enable Unified Kernel Images"), "{issue}");
        }
    }

    #[test]
    fn esp_at_efi_stays_allowed_for_uki_and_grub_and_esp_at_boot_for_all() {
        for bootloader in [0, 3] {
            let state = manual_uefi_state_with_esp_at("/efi", bootloader, true);
            assert_eq!(
                esp_layout_issue(&state),
                None,
                "bootloader {bootloader} with UKI"
            );
        }
        let grub = manual_uefi_state_with_esp_at("/efi", 1, false);
        assert_eq!(esp_layout_issue(&grub), None);
        for bootloader in [0, 1, 2, 3] {
            let state = manual_uefi_state_with_esp_at("/boot", bootloader, false);
            assert_eq!(
                esp_layout_issue(&state),
                None,
                "bootloader {bootloader} at /boot"
            );
        }
        // The EFISTUB guard is unchanged.
        let efistub = esp_layout_issue(&manual_uefi_state_with_esp_at("/efi", 2, false))
            .expect("EFISTUB without UKI at /efi");
        assert!(
            efistub.contains("Efistub (experimental) without UKI"),
            "{efistub}"
        );
    }

    #[test]
    fn limine_on_bios_with_a_partition_at_efi_is_refused_without_offering_uki() {
        for uki in [false, true] {
            let state = manual_state_with_esp_at("/efi", 3, uki, false);
            let errors = StoragePlanner::compile(&state).expect_err("Limine BIOS at /efi");
            let msg = &errors.last().expect("boot layout error").message;
            assert!(msg.starts_with("Limine on BIOS"), "uki={uki}: {msg}");
            assert!(msg.contains("choose GRUB"), "{msg}");
            assert!(!msg.contains("Unified Kernel Images"), "{msg}");
        }
        let at_boot = manual_state_with_esp_at("/boot", 3, false, false);
        assert!(StoragePlanner::compile(&at_boot).is_ok());
    }

    /// Limine reads only FAT. Best-effort on BIOS used to give every bootloader GRUB's layout
    /// (BIOS boot partition + btrfs root), so a Limine install "succeeded" and the disk then
    /// stopped at "Stage 3 file not found"; with LUKS the files were also encrypted. The
    /// BIOS boot partition stays: Limine 12 needs it on GPT.
    #[test]
    fn limine_on_bios_gets_a_fat_boot_partition_in_the_automatic_layout() {
        for luks in [false, true] {
            let mut state = AppState::new(true);
            state.disks_selected_device = Some("/dev/sda".into());
            state.firmware_uefi_override = Some(false);
            state.bootloader_index = 3;
            if luks {
                state.disk_encryption_type_index = 1;
                state.disk_encryption_password = "pw".into();
                state.disk_encryption_password_confirm = "pw".into();
            }
            let plan =
                StoragePlanner::compile(&state).unwrap_or_else(|e| panic!("luks={luks}: {:?}", e));
            let parts = &plan.devices[0].partitions;
            // `limine bios-install` refuses a GPT disk without a BIOS boot partition.
            assert_eq!(parts[0].role, PartitionRole::BiosBoot, "luks={luks}");
            assert_eq!(parts[1].role, PartitionRole::Esp, "luks={luks}");
            assert_eq!(parts[1].filesystem.fstype, "fat32");
            assert_eq!(
                (parts[1].start.as_str(), parts[1].end.as_str()),
                ("2MiB", "1026MiB")
            );
            assert!(
                parts[1].flags.is_empty(),
                "no ESP type on BIOS: {:?}",
                parts[1].flags
            );
            assert_eq!(parts[2].start, "1026MiB", "swap or root follows /boot");
            let root = parts
                .iter()
                .find(|p| p.role == PartitionRole::Root)
                .expect("root");
            assert_eq!(root.encryption.is_some(), luks);
            assert!(
                plan.mounts.iter().any(|m| m.target == "/mnt/boot"
                    && m.fstype == "vfat"
                    && m.source == "/dev/sda2")
            );
            assert!(!plan.boot_dir_encrypted(), "luks={luks}");

            // GRUB keeps its BIOS boot partition and /boot on the root.
            state.bootloader_index = 1;
            let grub = StoragePlanner::compile(&state).expect("GRUB BIOS plan");
            assert_eq!(grub.devices[0].partitions[0].role, PartitionRole::BiosBoot);
            assert!(!grub.mounts.iter().any(|m| m.target == "/mnt/boot"));
            assert_eq!(grub.boot_dir_encrypted(), luks);
        }
    }

    #[test]
    fn limine_on_bios_without_a_fat_boot_is_refused() {
        // On BIOS the helper lays out BIOS_BOOT, the FAT partition and root; dropping the FAT
        // partition leaves /boot on the ext4 root.
        let mut state = manual_state_with_esp_at("/boot", 3, false, false);
        let fat = state.disks_partitions.remove(1);
        assert_eq!(fat.fs.as_deref(), Some("fat32"));
        let errors = StoragePlanner::compile(&state).expect_err("Limine BIOS without FAT /boot");
        let msg = &errors.last().expect("boot layout error").message;
        assert!(msg.starts_with("Limine on BIOS reads its files"), "{msg}");
        assert!(msg.contains("FAT32 partition at /boot"), "{msg}");
        // The Disks screen shows it as a notice, since the bootloader is chosen later.
        let (_, notice) = StoragePlanner::compile_with_boot_notice(&state).expect("layout ok");
        assert_eq!(notice.map(|n| n.message), Some(msg.clone()));
        state.bootloader_index = 1;
        assert!(
            StoragePlanner::compile(&state).is_ok(),
            "GRUB needs no FAT /boot"
        );
    }

    #[test]
    fn limine_on_bios_accepts_the_uki_flag_because_it_has_no_effect() {
        // The flag does not apply on BIOS (plain `protocol: linux` entries are installed),
        // so the former "Limine on BIOS cannot boot UKIs" refusal is gone.
        for uki in [false, true] {
            let msg = manual_state_with_esp_at("/boot", 3, uki, false)
                .validate_install_requirements()
                .unwrap_or_default();
            assert!(!msg.contains("Unified Kernel Images"), "uki={uki}: {msg}");
            assert!(!msg.contains("Limine"), "uki={uki}: {msg}");
        }
    }

    #[test]
    fn bios_systemd_boot_is_left_to_the_grub_switch() {
        // The install gate replaces systemd-boot with GRUB on BIOS, so the layout is fine.
        let state = manual_state_with_esp_at("/efi", 0, false, false);
        assert!(StoragePlanner::compile(&state).is_ok());
    }

    #[test]
    fn disks_screen_advances_and_notes_a_bootloader_conflict_with_the_default_selection() {
        // Disks comes before the Bootloader and UKI screens, so the untouched default
        // (systemd-boot, UKI off) must not block a layout that GRUB or UKI can boot.
        let mut state = manual_uefi_state_with_esp_at("/efi", 0, false);
        assert_eq!(
            (state.bootloader_index, state.uki_enabled),
            (
                AppState::new(true).bootloader_index,
                AppState::new(true).uki_enabled
            ),
            "fixture must use the default bootloader selection"
        );
        state.disks_focus_index = crate::app::disks::DISKS_ROW_CONTINUE;
        let before = state.selected_index;
        crate::input::screens::disks::handle_enter_disks(&mut state);
        assert_eq!(state.selected_index, before + 1, "Disks must advance");
        assert_eq!(state.popup_kind, Some(crate::core::types::PopupKind::Info));
        let popup = state.popup_items.join("\n");
        assert!(popup.starts_with("Note for the current"), "{popup}");
        assert!(popup.contains("systemd-boot without UKI"), "{popup}");
        // Install still refuses it.
        assert!(
            state
                .validate_install_requirements()
                .unwrap_or_default()
                .contains("systemd-boot without UKI")
        );

        for (bootloader, uki) in [(1, false), (0, true)] {
            let mut ok = manual_uefi_state_with_esp_at("/efi", bootloader, uki);
            ok.disks_focus_index = crate::app::disks::DISKS_ROW_CONTINUE;
            let before = ok.selected_index;
            crate::input::screens::disks::handle_enter_disks(&mut ok);
            assert_eq!(ok.popup_kind, None, "bootloader {bootloader} uki={uki}");
            assert_eq!(ok.selected_index, before + 1);
        }
    }

    #[test]
    fn disks_screen_still_blocks_on_layout_errors() {
        let mut state = manual_uefi_state_with_esp_at("/efi", 1, false);
        state
            .disks_partitions
            .retain(|p| p.role.as_deref() != Some("ROOT"));
        state.disks_focus_index = crate::app::disks::DISKS_ROW_CONTINUE;
        let before = state.selected_index;
        crate::input::screens::disks::handle_enter_disks(&mut state);
        assert_eq!(state.selected_index, before);
        assert!(
            state
                .popup_items
                .join("\n")
                .starts_with("Partition layout issues:"),
            "{:?}",
            state.popup_items
        );
    }

    #[test]
    fn esp_layout_error_is_reported_once_at_install() {
        let state = manual_uefi_state_with_esp_at("/efi", 3, false);
        let msg = state.validate_install_requirements().unwrap_or_default();
        assert_eq!(msg.matches("Limine without UKI").count(), 1, "{msg}");
    }

    #[test]
    fn esp_layout_rejection_blocks_install_before_any_section() {
        let mut state = manual_uefi_state_with_esp_at("/efi", 0, false);
        state.hostname_value = "host".into();
        state.root_password = "rootpw".into();
        state.root_password_confirm = "rootpw".into();
        assert!(matches!(
            state.install_gate(false),
            super::InstallGate::Blocked(ref msg) if msg.contains("systemd-boot without UKI")
        ));
    }

    /// `lsblk -J -o NAME,PATH,TYPE,MOUNTPOINTS` output for the test disk with `children`.
    fn lsblk_tree(children: &str) -> String {
        format!(
            r#"{{"blockdevices": [{{"name": "archinstall-rs-test-disk",
                "path": "/dev/archinstall-rs-test-disk", "type": "disk", "mountpoints": [null],
                "children": {children}}}]}}"#
        )
    }

    #[test]
    fn foreign_mounts_finds_partitions_and_nested_layers_but_not_cleanup_targets() {
        let tree = lsblk_tree(
            r#"[
              {"name": "vda1", "path": "/dev/vda1", "type": "part", "mountpoints": ["/media/data"]},
              {"name": "vda2", "path": "/dev/vda2", "type": "part", "mountpoints": [null],
               "children": [{"name": "secret", "path": "/dev/mapper/secret", "type": "crypt",
                             "mountpoints": ["/srv/a", "/srv/b"]}]},
              {"name": "vda3", "path": "/dev/vda3", "type": "part", "mountpoints": ["/mnt", "/mnt/boot"]},
              {"name": "vda4", "path": "/dev/vda4", "type": "part", "mountpoints": ["[SWAP]"]},
              {"name": "vda5", "path": "/dev/vda5", "type": "part", "mountpoints": ["/mntx"]}
            ]"#,
        );
        assert_eq!(
            super::target_tree(tree.as_bytes()).unwrap().foreign,
            [
                "/dev/vda1 at /media/data",
                "/dev/mapper/secret at /srv/a",
                "/dev/mapper/secret at /srv/b",
                "/dev/vda5 at /mntx",
            ]
        );
        assert_eq!(
            super::target_tree(lsblk_tree("[]").as_bytes())
                .unwrap()
                .foreign,
            Vec::<String>::new()
        );
    }

    #[test]
    fn foreign_mounts_fails_closed_on_unusable_output() {
        assert!(super::target_tree(b"not json").is_err());
        assert!(super::target_tree(br#"{"blockdevices": []}"#).is_err());
        // Without NAME, lsblk prints a flat list; without MOUNTPOINTS nothing can be checked.
        assert!(
            super::target_tree(br#"{"blockdevices": [{"path": "/dev/vda", "mountpoint": null}]}"#)
                .is_err()
        );
        // Without TYPE, layers that keep the disk busy cannot be told from partitions.
        assert!(
            super::target_tree(
                br#"{"blockdevices": [{"path": "/dev/vda", "mountpoints": [null]}]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn start_install_refuses_a_target_with_a_mounted_partition() {
        let mut state = ready_auto_state();
        state.target_lsblk_override = Some(lsblk_tree(
            r#"[{"name": "x1", "path": "/dev/archinstall-rs-test-disk1", "type": "part",
                 "mountpoints": ["/media/data"]}]"#,
        ));
        state.start_install();
        assert_eq!(state.popup_kind, Some(crate::core::types::PopupKind::Info));
        let popup = state.popup_items.join("\n");
        assert!(
            popup.contains("is in use: /dev/archinstall-rs-test-disk1 at /media/data"),
            "{popup}"
        );
        assert!(!state.install_running);
    }

    #[test]
    fn start_install_refuses_when_the_target_cannot_be_probed() {
        let mut state = ready_auto_state();
        // Real lsblk on a path that does not exist exits with an error.
        state.target_lsblk_override = None;
        state.start_install();
        assert_eq!(state.popup_kind, Some(crate::core::types::PopupKind::Info));
        let popup = state.popup_items.join("\n");
        assert!(popup.contains("Could not check whether"), "{popup}");
        assert!(!state.install_running);
    }

    #[test]
    fn other_mounts_under_mnt_ignores_the_target_and_paths_outside_mnt() {
        let findmnt = "/dev/vda2[/@] /mnt\n\
                       /dev/vda1 /mnt/boot\n\
                       tmpfs /mnt/scratch\n\
                       /dev/sdb1 /mnt\n\
                       /dev/sdb2 /mntx\n\
                       /dev/zram0 /run/zram\n";
        let target = [
            "/dev/vda".to_string(),
            "/dev/vda1".into(),
            "/dev/vda2".into(),
        ];
        assert_eq!(
            super::other_mounts_under_mnt(findmnt, &target),
            ["tmpfs at /mnt/scratch", "/dev/sdb1 at /mnt"]
        );
    }

    #[test]
    fn start_install_refuses_when_another_device_is_mounted_under_mnt() {
        let mut state = ready_auto_state();
        state.mnt_findmnt_override = Some("tmpfs /mnt\n".into());
        state.start_install();
        assert_eq!(state.popup_kind, Some(crate::core::types::PopupKind::Info));
        let popup = state.popup_items.join("\n");
        assert!(
            popup.contains("mounted under /mnt: tmpfs at /mnt"),
            "{popup}"
        );
        assert!(!state.install_running);
    }

    #[test]
    fn pre_cleanup_turns_off_only_the_target_swap() {
        let cmd = super::target_swapoff_cmd("/dev/vd'a");
        assert!(
            cmd.starts_with("lsblk -nrpo PATH,MOUNTPOINTS -- '/dev/vd'\\''a' |"),
            "{cmd}"
        );
        assert!(!cmd.contains("swapoff -a"), "{cmd}");
    }

    #[test]
    fn start_install_refuses_a_planned_mapper_name_taken_by_another_disk() {
        let mut state = ready_auto_state();
        state.disk_encryption_type_index = 1;
        state.disk_encryption_password = "pw".into();
        state.disk_encryption_password_confirm = "pw".into();
        state.existing_mappers_override = Some(vec!["cryptroot".into()]);
        state.start_install();
        assert_eq!(state.popup_kind, Some(crate::core::types::PopupKind::Info));
        let popup = state.popup_items.join("\n");
        assert!(
            popup.contains("/dev/mapper/cryptroot already exists and is not on"),
            "{popup}"
        );
        assert!(!state.install_running);
    }

    #[test]
    fn start_install_accepts_a_planned_mapper_left_on_the_target() {
        let mut state = ready_auto_state();
        state.disk_encryption_type_index = 1;
        state.disk_encryption_password = "pw".into();
        state.disk_encryption_password_confirm = "pw".into();
        state.existing_mappers_override = Some(vec!["cryptroot".into()]);
        state.target_lsblk_override = Some(lsblk_tree(
            r#"[{"name": "x2", "path": "/dev/archinstall-rs-test-disk2", "type": "part",
                 "mountpoints": [null],
                 "children": [{"name": "cryptroot", "path": "/dev/mapper/cryptroot",
                               "type": "crypt", "mountpoints": ["/mnt"]}]}]"#,
        ));
        state.start_install();
        // No refusal: the erase confirmation is next.
        assert_ne!(state.popup_kind, Some(crate::core::types::PopupKind::Info));
    }

    /// A LUKS mapping `name` open (not mounted) on the second partition of the test disk.
    fn target_with_open_mapper(name: &str, kind: &str) -> String {
        lsblk_tree(&format!(
            r#"[{{"name": "x2", "path": "/dev/archinstall-rs-test-disk2", "type": "part",
                 "mountpoints": [null],
                 "children": [{{"name": "{name}", "path": "/dev/mapper/{name}",
                               "type": "{kind}", "mountpoints": [null]}}]}}]"#
        ))
    }

    #[test]
    fn start_install_refuses_an_unplanned_mapper_open_on_the_target() {
        // A leftover of an attempt that still had /home, and a stranger's volume: Pre-cleanup
        // closes neither, so wipefs and parted would find the disk busy after the wipe.
        for name in ["crypt-home", "oldluks"] {
            let mut state = ready_auto_state();
            state.disk_encryption_type_index = 1;
            state.disk_encryption_password = "pw".into();
            state.disk_encryption_password_confirm = "pw".into();
            state.target_lsblk_override = Some(target_with_open_mapper(name, "crypt"));
            state.start_install();
            assert_eq!(state.popup_kind, Some(crate::core::types::PopupKind::Info));
            let popup = state.popup_items.join("\n");
            assert!(
                popup.contains(&format!("cryptsetup close {name}")),
                "{name}: {popup}"
            );
            assert!(!state.install_running);
        }
        // An unencrypted plan closes nothing, so even a mapper named like a planned one is
        // in the way.
        let mut state = ready_auto_state();
        state.target_lsblk_override = Some(target_with_open_mapper("cryptroot", "crypt"));
        state.start_install();
        let popup = state.popup_items.join("\n");
        assert!(popup.contains("cryptsetup close cryptroot"), "{popup}");
    }

    #[test]
    fn unplanned_holders_names_every_layer_pre_cleanup_leaves_open() {
        let tree = super::target_tree(
            lsblk_tree(
                r#"[{"name": "x1", "path": "/dev/archinstall-rs-test-disk1", "type": "part",
                     "mountpoints": [null],
                     "children": [{"name": "cryptroot", "path": "/dev/mapper/cryptroot",
                                   "type": "crypt", "mountpoints": [null],
                                   "children": [{"name": "vg-root", "path": "/dev/mapper/vg-root",
                                                 "type": "lvm", "mountpoints": [null]}]}]},
                    {"name": "md0", "path": "/dev/md0", "type": "raid1", "mountpoints": [null]}]"#,
            )
            .as_bytes(),
        )
        .unwrap();
        let planned = ["cryptroot".to_string()];
        let names: Vec<_> = super::unplanned_holders(&tree.holders, &planned)
            .iter()
            .map(|h| h.name.clone())
            .collect();
        assert_eq!(names, ["vg-root", "md0"]);
        let msg = super::unplanned_holders_message(
            "/dev/x",
            &super::unplanned_holders(&tree.holders, &planned),
        );
        assert!(msg.contains("vgchange -an"), "{msg}");
        assert!(msg.contains("mdadm --stop /dev/md0"), "{msg}");
    }

    #[test]
    fn the_bios_loader_is_never_installed_over_a_whole_disk_luks_header() {
        use crate::core::storage::{ExistingLuksVolume, PlannedMount, StorageMode, StoragePlan};
        let plan = StoragePlan {
            devices: vec![],
            mounts: vec![PlannedMount {
                source: "/dev/mapper/cryptroot".into(),
                target: "/mnt".into(),
                fstype: "ext4".into(),
                options: vec![],
                is_swap: false,
                subvolume: None,
            }],
            mode: StorageMode::PreMounted,
            existing_luks: vec![ExistingLuksVolume {
                mapper_name: "cryptroot".into(),
                backing_device: "/dev/vdb".into(),
                mount_source: "/dev/mapper/cryptroot".into(),
            }],
            stacks: vec![],
        };
        let msg = super::bios_disk_in_use_whole("/dev/vdb", &plan).expect("refused");
        assert!(msg.contains("LUKS volume cryptroot"), "{msg}");
        assert_eq!(super::bios_disk_in_use_whole("/dev/vda", &plan), None);

        let mut plain = plan.clone();
        plain.existing_luks.clear();
        plain.mounts[0].source = "/dev/vdc".into();
        let msg = super::bios_disk_in_use_whole("/dev/vdc", &plain).expect("refused");
        assert!(msg.contains("mounted at /mnt directly"), "{msg}");
    }

    #[test]
    fn foreign_planned_mappers_ignores_absent_and_target_backed_names() {
        let planned = [
            "cryptroot".to_string(),
            "crypt-home".into(),
            "crypt-srv".into(),
        ];
        let existing = ["cryptroot".to_string(), "crypt-home".into(), "other".into()];
        let tree = [
            "/dev/vda".to_string(),
            "/dev/vda2".into(),
            "/dev/mapper/cryptroot".into(),
        ];
        assert_eq!(
            super::foreign_planned_mappers(&planned, &existing, &tree),
            ["/dev/mapper/crypt-home"]
        );
    }

    #[test]
    fn stale_mapper_close_runs_only_for_mappers_on_the_target() {
        let dir = std::env::temp_dir().join(format!("archinstall-rs-e4-{}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = dir.join("closed");
        let write = |name: &str, body: &str| {
            use std::os::unix::fs::PermissionsExt;
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        write(
            "lsblk",
            "printf '/dev/vda\\n/dev/vda2\\n/dev/mapper/cryptroot\\n'",
        );
        write("cryptsetup", &format!("echo \"$*\" >> '{}'", log.display()));
        for mapper in ["cryptroot", "crypt-home"] {
            let status = std::process::Command::new("sh")
                .arg("-c")
                .arg(super::stale_mapper_close_cmd("/dev/vda", mapper))
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .status()
                .unwrap();
            assert!(status.success());
        }
        let closed = std::fs::read_to_string(&log).unwrap_or_default();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(closed, "close cryptroot\n");
    }

    fn ready_auto_state() -> AppState {
        let mut state = AppState::new(true);
        state.firmware_uefi_override = Some(true);
        state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        state.disks_selected_device = Some("/dev/archinstall-rs-test-disk".into());
        state.target_lsblk_override = Some(lsblk_tree(r#"[]"#));
        state.mnt_findmnt_override = Some(String::new());
        // The gate detects Secure Boot again; the override keeps it off the host firmware.
        state.secure_boot_override = Some(crate::core::types::SecureBootState::Disabled);
        state.existing_mappers_override = Some(Vec::new());
        state.experience_mode_index = 1;
        state.hostname_value = "host".into();
        state.root_password = "pw".into();
        state.root_password_confirm = "pw".into();
        state.timezone_value = "UTC".into();
        state.users.push(crate::core::types::UserAccount {
            username: "user".into(),
            password: "pw".into(),
            password_hash: None,
            is_sudo: false,
        });
        state
    }

    #[test]
    fn install_gate_rejects_an_encoding_the_locale_is_not_generated_with() {
        let mut state = ready_auto_state();
        let (languages, charsets) =
            crate::app::locales::parse_locale_gen("#en_US.UTF-8 UTF-8  \n#en_US ISO-8859-1  \n");
        state.locale_language_options = languages;
        state.locale_language_to_encoding = charsets;
        state.locale_encoding_options = vec!["ISO-8859-1".into(), "UTF-8".into()];
        state.locale_language_index = 1; // en_US.UTF-8
        state.locale_encoding_index = 1; // UTF-8
        assert!(state.validate_install_requirements().is_none());
        state.locale_encoding_index = 0;
        let msg = state.validate_install_requirements().expect("blocked");
        assert!(
            msg.contains(
                "en_US.UTF-8 is generated with the UTF-8 encoding, not ISO-8859-1. Select the \
                 UTF-8 encoding, or choose the locale en_US."
            ),
            "{msg}"
        );
    }

    #[test]
    fn custom_servers_alone_satisfy_the_mirror_requirement() {
        let mut state = ready_auto_state();
        assert!(
            !state.mirrors_regions_selected.is_empty(),
            "the dry-run default region"
        );
        assert!(state.validate_install_requirements().is_none());
        state.mirrors_regions_selected.clear();
        let msg = state.validate_install_requirements().expect("blocked");
        assert!(
            msg.contains("select a region or add a custom server"),
            "{msg}"
        );
        state
            .mirrors_custom_servers
            .push("https://mirror.example/archlinux/$repo/os/$arch".into());
        assert!(state.validate_install_requirements().is_none());
    }

    #[test]
    fn the_target_mirrorlist_is_written_after_pacstrap() {
        let mut state = ready_auto_state();
        state
            .mirrors_custom_servers
            .push("https://mirror.example/it's/$repo/os/$arch".into());
        let sections = state.build_install_sections("/dev/sda");
        let position = |title: &str| {
            sections
                .iter()
                .position(|(t, _)| t == title)
                .unwrap_or_else(|| panic!("no {title} section"))
        };
        assert!(position("Mounting") < position("Mirrors & Repos"));
        assert!(position("Mirrors & Repos") < position("System package installations"));
        let mirrors: Vec<String> = sections[position("Mirrors & Repos")]
            .1
            .iter()
            .map(|c| {
                c.as_shell()
                    .expect("mirror steps are shell steps")
                    .to_string()
            })
            .collect();
        assert!(
            !mirrors.iter().any(|c| c.contains("/mnt/")),
            "the target is written after pacstrap, or pacman leaves a .pacnew: {mirrors:#?}"
        );
        let packages: Vec<String> = sections[position("System package installations")]
            .1
            .iter()
            .filter_map(|c| c.as_shell().map(str::to_string))
            .collect();
        let pacstrap = packages
            .iter()
            .position(|c| c.contains("pacstrap "))
            .expect("pacstrap step");
        let copy = packages
            .iter()
            .position(|c| {
                c == "install -m 0644 /etc/pacman.d/mirrorlist /mnt/etc/pacman.d/mirrorlist"
            })
            .unwrap_or_else(|| panic!("no mirrorlist copy: {packages:#?}"));
        assert!(pacstrap < copy, "{packages:#?}");
        assert!(
            mirrors[1].starts_with(
                "printf '%s\\n' 'Server = https://mirror.example/it'\\''s/$repo/os/$arch' > "
            ),
            "{mirrors:#?}"
        );
        assert!(mirrors[2].starts_with("reflector "), "{mirrors:#?}");
    }

    #[test]
    fn manual_network_needs_a_usable_interface() {
        let mut state = ready_auto_state();
        state.network_mode_index = 1;
        let msg = state.validate_install_requirements().expect("blocked");
        assert!(msg.contains("Manual mode has no interface"), "{msg}");
        state
            .network_configs
            .push(crate::core::types::NetworkInterfaceConfig {
                interface: "eth0".into(),
                mode: crate::core::types::NetworkConfigMode::Static,
                ip_cidr: Some("10.0.0.2/24".into()),
                gateway: Some("10.0.0.1".into()),
                dns: Some("1.1.1.1,9.9.9.9".into()),
            });
        assert!(state.validate_install_requirements().is_none());
    }

    #[test]
    fn install_gate_rejects_unsafe_names_from_a_loaded_configuration() {
        let mut state = ready_auto_state();
        assert!(state.validate_install_requirements().is_none());
        state.hostname_value = "host;reboot".into();
        state.timezone_value = "../../etc/passwd".into();
        state
            .additional_packages
            .push(crate::core::types::AdditionalPackage {
                name: "$(id)".into(),
                repo: String::new(),
                version: String::new(),
                description: String::new(),
            });
        let msg = state.validate_install_requirements().expect("blocked");
        assert!(msg.contains("Hostname must be"), "{msg}");
        assert!(
            msg.contains("Timezone '../../etc/passwd' is not a timezone name"),
            "{msg}"
        );
        assert!(
            msg.contains("Package '$(id)' is not a package name"),
            "{msg}"
        );
    }

    #[test]
    fn start_install_asks_to_erase_the_disk_first() {
        let mut state = ready_auto_state();
        state.start_install();
        assert_eq!(
            state.popup_kind,
            Some(crate::core::types::PopupKind::WipeConfirm),
            "{:?}",
            state.popup_items
        );
        assert!(!state.install_running);
        assert!(
            state
                .wipe_confirm_message
                .contains("erases the entire disk /dev/archinstall-rs-test-disk"),
            "{}",
            state.wipe_confirm_message
        );
        assert_eq!(
            state.popup_items[0],
            "Yes, erase /dev/archinstall-rs-test-disk and install"
        );
        assert_eq!(
            state.popup_items[state.popup_visible_indices[state.popup_selected_visible]],
            "No, cancel",
            "the destructive answer must not be preselected"
        );
    }

    #[test]
    fn review_screen_states_full_disk_erasure() {
        let mut state = ready_auto_state();
        state.disks_mode_index = 1;
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| crate::app::install::draw_install(f, &mut state, f.area()))
            .expect("draw");
        let text = buffer_text(terminal.backend().buffer());
        // The review column wraps the sentence at normal widths, so match short fragments.
        assert!(
            text.contains("Entire disk") && text.contains("erased: all existing partitions"),
            "{text}"
        );
    }

    fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    + "\n"
            })
            .collect()
    }

    #[test]
    fn erase_confirmation_shows_full_device_and_count_at_80x24() {
        let mut state = ready_auto_state();
        state.show_wipe_confirm("/dev/nvme0n1", 3);
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| crate::render::draw(f, &mut state))
            .expect("draw");
        let text = buffer_text(terminal.backend().buffer());
        let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            joined.contains(
                "Installing erases the entire disk /dev/nvme0n1: all 3 existing partitions"
            ),
            "{text}"
        );
        assert!(joined.contains("This cannot be undone."), "{text}");
        assert!(
            text.contains("Yes, erase /dev/nvme0n1 and install"),
            "{text}"
        );
        assert!(text.contains("▶ No, cancel"), "{text}");
        assert!(text.contains("Erase entire disk?"), "{text}");
    }

    #[test]
    fn erase_confirmation_ignores_search_keys() {
        use crossterm::event::KeyCode;
        let mut state = ready_auto_state();
        state.show_wipe_confirm("/dev/nvme0n1", 3);
        for c in ['/', 'n', 'o'] {
            crate::input::popup::handle_popup_keys(&mut state, KeyCode::Char(c));
        }
        assert!(!state.popup_in_search);
        assert!(state.popup_search_query.is_empty());
        assert_eq!(state.popup_visible_indices, vec![0, 1]);
        let selected = state.popup_visible_indices[state.popup_selected_visible];
        assert_eq!(state.popup_items[selected], "No, cancel");
    }

    #[test]
    fn erase_confirmation_counts_partitions_in_words() {
        assert!(super::wipe_confirm_message("/dev/sda", 0).contains("/dev/sda: all data on it"));
        assert!(
            super::wipe_confirm_message("/dev/sda", 1).contains("its 1 existing partition and")
        );
        assert!(super::wipe_confirm_message("/dev/sda", 2).contains("all 2 existing partitions"));
    }

    #[test]
    fn install_gate_blocks_custom_repositories_that_break_the_rules() {
        let mut state = ready_auto_state();
        state.custom_repos.push(crate::core::types::CustomRepo {
            name: "vendor".into(),
            url: "file:///srv/repo".into(),
            signature: crate::core::types::RepoSignature::Required,
            sign_option: None,
            key_fingerprint: None,
        });
        let msg = state.validate_install_requirements().expect("blocked");
        assert!(msg.contains("file://"), "{msg}");
        assert!(msg.contains("key fingerprint"), "{msg}");

        state.custom_repos[0].url = "https://vendor.example/$repo/$arch".into();
        state.custom_repos[0].key_fingerprint =
            Some("0123456789ABCDEF0123456789ABCDEF01234567".into());
        assert!(state.validate_install_requirements().is_none());
    }

    #[test]
    fn install_gate_proceeds_when_erase_is_confirmed() {
        let mut state = ready_auto_state();
        assert_eq!(state.install_gate(true), super::InstallGate::Proceed);
        assert!(!state.popup_open && !state.install_running);
    }

    #[test]
    fn install_gate_decision_order() {
        use super::{InstallGate, decide_install_gate};
        // (confirmed, auto or manual) and (unconfirmed, pre-mounted) both proceed.
        assert_eq!(
            decide_install_gate(false, None, true, true),
            InstallGate::Proceed
        );
        assert_eq!(
            decide_install_gate(false, None, false, false),
            InstallGate::Proceed
        );
        assert_eq!(
            decide_install_gate(false, None, true, false),
            InstallGate::NeedsEraseConfirm
        );
        // Requirements are reported before the erase question, NetworkManager before both.
        assert_eq!(
            decide_install_gate(false, Some("x".into()), true, false),
            InstallGate::Blocked("x".into())
        );
        assert_eq!(
            decide_install_gate(true, Some("x".into()), true, false),
            InstallGate::NeedsNetworkManager
        );
    }

    #[test]
    fn install_gate_never_asks_to_erase_in_pre_mounted_mode() {
        // Pre-mounted validation depends on what the host has mounted at /mnt, so only the
        // absence of the erase question is host-independent here.
        let mut state = ready_auto_state();
        state.disks_mode_index = 2;
        assert_ne!(
            state.install_gate(false),
            super::InstallGate::NeedsEraseConfirm
        );
    }

    #[test]
    fn install_gate_asks_to_erase_and_keeps_bootloader_on_legacy_bios() {
        let mut state = ready_auto_state();
        state.firmware_uefi_override = Some(false);
        state.bootloader_index = 0; // systemd-boot, corrected to GRUB only for the checks
        assert_eq!(
            state.install_gate(false),
            super::InstallGate::NeedsEraseConfirm
        );
        assert_eq!(state.bootloader_index, 0);
        assert!(!state.popup_open);
    }

    #[test]
    fn install_gate_reports_missing_requirements_before_the_erase_question() {
        let mut state = ready_auto_state();
        state.hostname_value.clear();
        assert!(matches!(
            state.install_gate(false),
            super::InstallGate::Blocked(msg) if msg.to_lowercase().contains("hostname")
        ));
    }

    #[test]
    fn declining_the_erase_confirmation_starts_nothing() {
        let mut state = ready_auto_state();
        state.start_install();
        assert_eq!(
            state.popup_kind,
            Some(crate::core::types::PopupKind::WipeConfirm)
        );
        let no = state
            .popup_visible_indices
            .iter()
            .position(|&i| state.popup_items[i].starts_with("No"))
            .expect("No option");
        state.popup_selected_visible = no;
        crate::input::popup::handle_popup_keys(&mut state, crossterm::event::KeyCode::Enter);
        assert!(!state.popup_open);
        assert!(!state.install_running);
        assert!(state.install_section_titles.is_empty());
    }

    #[test]
    fn start_install_without_passphrase_runs_no_section() {
        let mut state = luks_state();
        // Minimal mode skips the NetworkManager prompt that would answer before validation.
        state.experience_mode_index = 1;
        state.hostname_value = "host".into();
        state.root_password = "pw".into();
        state.root_password_confirm = "pw".into();
        state.timezone_value = "UTC".into();
        state.users.push(crate::core::types::UserAccount {
            username: "user".into(),
            password: "pw".into(),
            password_hash: None,
            is_sudo: false,
        });
        state.start_install();
        assert!(!state.install_running);
        assert!(state.install_section_titles.is_empty());
        assert_eq!(state.popup_kind, Some(crate::core::types::PopupKind::Info));
        let popup = state.popup_items.join("\n");
        assert!(popup.contains("passphrase"), "{popup}");
    }

    #[test]
    fn validation_accepts_confirmed_luks_passphrase() {
        let mut state = luks_state();
        state.disk_encryption_password = "secret".into();
        state.disk_encryption_password_confirm = "secret".into();
        assert_eq!(luks_issue(&state), None);
    }

    fn credential_issues(state: &AppState) -> Vec<String> {
        state
            .validate_install_requirements()
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("- User ") || l.contains("Root password"))
            .map(str::to_string)
            .collect()
    }

    fn user(name: &str, password: &str) -> crate::core::types::UserAccount {
        crate::core::types::UserAccount {
            username: name.into(),
            password: password.into(),
            password_hash: None,
            is_sudo: false,
        }
    }

    #[test]
    fn validation_accepts_shell_metacharacters_and_colons_in_passwords() {
        let mut state = AppState::new(true);
        state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        let pw = "a$ `id` $(x) \\ \" ' :b";
        state.root_password = pw.into();
        state.root_password_confirm = pw.into();
        state.users.push(user("eve", pw));
        state.users.push(user("build-bot2", "x"));
        assert_eq!(credential_issues(&state), Vec::<String>::new());
    }

    #[test]
    fn validation_requires_a_usable_account_for_every_listed_user() {
        let mut state = AppState::new(true);
        state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        state.root_password = "r".into();
        state.root_password_confirm = "r".into();
        // A loaded configuration restores names but never passwords.
        state.users.push(user("eve", ""));
        state.users.push(user("", "pw"));
        state.users.push(user("bob", "pw"));
        state.users.push(user("bob", "pw2"));
        let issues = credential_issues(&state);
        assert_eq!(issues.len(), 3, "{issues:?}");
        assert!(
            issues[0].starts_with("- User 'eve' has no password."),
            "{issues:?}"
        );
        assert!(
            issues[1].starts_with("- User #2: Username must not be empty"),
            "{issues:?}"
        );
        assert!(
            issues[2].starts_with("- User 'bob' is listed more than once"),
            "{issues:?}"
        );
    }

    #[test]
    fn validation_rejects_chpasswd_line_breaks_and_invalid_usernames() {
        let mut state = AppState::new(true);
        state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
        state.root_password = "x\nroot:y".into();
        state.root_password_confirm = "x\nroot:y".into();
        state.users.push(user("Eve:x", "ok"));
        state.users.push(user("bob", "p\r"));
        let issues = credential_issues(&state);
        assert_eq!(issues.len(), 3, "{issues:?}");
        assert!(issues[0].starts_with("- Root password: "), "{issues:?}");
        assert!(
            issues[1].starts_with("- User 'Eve:x': Username"),
            "{issues:?}"
        );
        assert!(
            issues[2].starts_with("- User 'bob' password: "),
            "{issues:?}"
        );
    }

    mod install_thread {
        use super::super::{panic_outcome, run_install_thread};
        use crate::common::install_cmd::InstallCmd;
        use crate::common::{InstallControl, InstallLogMsg, InstallOutcome};
        use std::sync::Arc;
        use std::sync::mpsc::Receiver;
        use std::time::{Duration, Instant};

        fn start(steps: &[&str], control: Arc<InstallControl>) -> Receiver<InstallLogMsg> {
            let sections = vec![(
                "Steps".to_string(),
                steps
                    .iter()
                    .map(|s| InstallCmd::Shell(s.to_string()))
                    .collect(),
            )];
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || run_install_thread(sections, tx, control, false));
            rx
        }

        /// Collects messages until the thread's result; the result must be the last message.
        fn finish(rx: &Receiver<InstallLogMsg>) -> (Vec<String>, InstallOutcome) {
            let mut lines = Vec::new();
            loop {
                match rx
                    .recv_timeout(Duration::from_secs(20))
                    .expect("thread result")
                {
                    InstallLogMsg::Line(l) | InstallLogMsg::ReplaceLastLine(l) => lines.push(l),
                    InstallLogMsg::Finished(outcome) => {
                        assert!(rx.recv().is_err(), "a message followed the result");
                        return (lines, outcome);
                    }
                }
            }
        }

        fn running(pattern: &str) -> bool {
            std::process::Command::new("pgrep")
                .args(["-f", pattern])
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }

        #[test]
        fn completed_steps_report_success() {
            let rx = start(&["true", "true"], Arc::default());
            let (lines, outcome) = finish(&rx);
            assert_eq!(outcome, InstallOutcome::Succeeded);
            assert!(
                lines.contains(&"::section_done::Steps".to_string()),
                "{lines:?}"
            );
        }

        #[test]
        fn the_first_failing_step_ends_the_run_as_failed() {
            let dir = tempfile::tempdir().expect("tempdir");
            let marker = dir.path().join("ran");
            let touch = format!("touch '{}'", marker.display());
            let rx = start(&["true", "exit 3", &touch], Arc::default());
            let (lines, outcome) = finish(&rx);
            assert_eq!(
                outcome,
                InstallOutcome::Failed("Command failed (exit 3): exit 3".into())
            );
            assert!(!lines.contains(&"::section_done::Steps".to_string()));
            assert!(!marker.exists(), "a step after the failure ran");
        }

        #[test]
        fn a_stop_ends_the_running_step_and_starts_no_other() {
            let dir = tempfile::tempdir().expect("tempdir");
            let marker = dir.path().join("ran");
            let touch = format!("touch '{}'", marker.display());
            // A distinctive duration so pgrep finds only this test's step.
            let step = "sleep 47.123";
            let control = Arc::new(InstallControl::default());
            let rx = start(&[step, &touch], control.clone());
            let deadline = Instant::now() + Duration::from_secs(10);
            while !running(step) {
                assert!(Instant::now() < deadline, "the step never started");
                std::thread::sleep(Duration::from_millis(20));
            }
            let stopped_at = Instant::now();
            control.request_cancel();
            let (_, outcome) = finish(&rx);
            assert_eq!(outcome, InstallOutcome::Cancelled);
            assert!(stopped_at.elapsed() < Duration::from_secs(10));
            assert!(!running(step), "the stopped step is still running");
            assert!(!marker.exists(), "a step after the stop ran");
        }

        /// A state as `start_install_flow` leaves it for a live run, fed by `tx`.
        fn running_state() -> (
            crate::app::AppState,
            std::sync::mpsc::Sender<InstallLogMsg>,
            Arc<InstallControl>,
        ) {
            let mut state = crate::app::AppState::new(false);
            let (tx, rx) = std::sync::mpsc::channel();
            let control = Arc::new(InstallControl::default());
            state.install_running = true;
            state.install_log_rx = Some(rx);
            state.install_control = Some(control.clone());
            (state, tx, control)
        }

        #[test]
        fn the_result_message_sets_the_outcome_and_ends_the_log() {
            let (mut state, tx, _) = running_state();
            tx.send(InstallLogMsg::Finished(InstallOutcome::Failed(
                "Command failed (exit 1): pacstrap".into(),
            )))
            .unwrap();
            drop(tx);
            state.drain_install_logs();
            assert!(!state.install_running);
            assert!(state.install_control.is_none());
            assert_eq!(
                state.install_outcome,
                Some(InstallOutcome::Failed(
                    "Command failed (exit 1): pacstrap".into()
                ))
            );
            assert!(
                state
                    .install_log
                    .iter()
                    .any(|l| l == "Installation failed: Command failed (exit 1): pacstrap"),
                "{:?}",
                state.install_log
            );
        }

        #[test]
        fn a_thread_that_ends_without_a_result_is_a_failed_install() {
            let (mut state, tx, _) = running_state();
            // Every section marker arrived, which used to count as success.
            state.install_section_titles = vec!["Steps".into()];
            state.install_section_done = vec![false];
            tx.send(InstallLogMsg::Line("::section_done::Steps".into()))
                .unwrap();
            drop(tx);
            state.drain_install_logs();
            assert!(matches!(
                state.install_outcome,
                Some(InstallOutcome::Failed(_))
            ));
        }

        #[test]
        fn ctrl_c_during_an_install_asks_before_stopping_it() {
            let (mut state, _tx, control) = running_state();
            assert!(!state.handle_quit_request(), "quit while installing");
            assert_eq!(
                state.popup_kind,
                Some(crate::core::types::PopupKind::StopInstallConfirm)
            );
            // "Keep installing" is preselected.
            assert_eq!(state.popup_selected_visible, 1);
            assert!(!control.cancel_requested());

            state.close_popup();
            state.stop_install();
            assert!(control.cancel_requested());
            // Once a stop was requested, Ctrl+C quits even if a step ignores the stop.
            assert!(state.handle_quit_request());
        }

        #[test]
        fn the_stop_prompt_shows_its_title_and_closes_when_the_install_ends() {
            let (mut state, tx, _control) = running_state();
            assert!(!state.handle_quit_request());
            let backend = ratatui::backend::TestBackend::new(100, 30);
            let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
            terminal
                .draw(|f| crate::render::draw(f, &mut state))
                .expect("draw");
            let text = super::buffer_text(terminal.backend().buffer());
            assert!(text.contains("Stop the installation?"), "{text}");
            assert!(text.contains("Keep installing"), "{text}");

            tx.send(InstallLogMsg::Finished(InstallOutcome::Succeeded))
                .expect("send");
            state.drain_install_logs();
            assert_eq!(state.popup_kind, None, "the stop prompt stays open");
        }

        #[test]
        fn ctrl_c_quits_at_once_when_no_install_runs() {
            let mut state = crate::app::AppState::new(false);
            assert!(state.handle_quit_request());
        }

        #[test]
        fn a_panic_is_a_failed_install_with_its_message() {
            let payload =
                std::panic::catch_unwind(|| panic!("index out of range")).expect_err("panics");
            assert_eq!(
                panic_outcome(payload.as_ref()),
                InstallOutcome::Failed(
                    "internal error in the installer: index out of range".into()
                )
            );
        }
    }
}
