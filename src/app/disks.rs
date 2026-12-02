use serde_json;
use std::process::Command;
use std::time::{Duration, Instant};

use super::AppState;
use crate::core::types::Screen;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

#[derive(Clone)]
pub struct DiskDevice {
    pub model: String,
    pub path: String,
    pub devtype: String,
    pub size: String,
    pub freespace: String,
    pub sector_size: String,
    pub read_only: bool,
}

/// One partition lsblk reports on the selected disk.
pub(crate) struct ExistingPartition {
    pub name: String,
    pub size_bytes: u64,
    pub start_bytes: u64,
    pub end_bytes: u64,
    pub fstype: String,
    pub mountpoint: String,
}

/// Rows of the Disks decision menu (`AppState::disks_focus_index`); rows 0 to 2 are the
/// partitioning modes, in `disks_mode_index` order.
pub const DISKS_ROW_ROOT_FS: usize = 3;
pub const DISKS_ROW_BTRFS_PRESET: usize = 4;
pub const DISKS_ROW_CONTINUE: usize = 5;
pub const DISKS_ROW_COUNT: usize = 6;

pub fn draw_disks(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let title = Span::styled(
        "Disk Partitioning",
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
    );

    let options = vec![
        ("Best-effort partition layout", 0),
        ("Manual Partitioning", 1),
        ("Pre-mounted configuration", 2),
    ];

    let mut lines: Vec<Line> = vec![Line::from(title), Line::from("")];
    // NOTE: Manual partitioning validation handled by StoragePlanner (Phase 3).
    // Pre-mounted flow is Phase 5.
    for (label, idx) in options {
        let is_focused_line = app.disks_focus_index == idx;
        let is_active_line = is_focused_line && matches!(app.focus, super::Focus::Content);
        let bullet = if is_focused_line { "▶" } else { " " };
        let bullet_style = if is_active_line {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let label_style = if is_active_line {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let line = Line::from(vec![
            Span::styled(format!("{bullet} "), bullet_style),
            Span::styled(label.to_string(), label_style),
        ]);
        lines.push(line);
    }

    let row_style = |row: usize, available: bool| {
        let active = app.disks_focus_index == row && matches!(app.focus, super::Focus::Content);
        if !available {
            Style::default().fg(Color::DarkGray)
        } else if active {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        }
    };
    let bullet = |row: usize| {
        if app.disks_focus_index == row {
            "▶"
        } else {
            " "
        }
    };

    lines.push(Line::from(""));
    let root_fs_available = app.disks_mode_index == 0;
    let root_fs_style = row_style(DISKS_ROW_ROOT_FS, root_fs_available);
    let root_fs_label = if root_fs_available {
        app.auto_root_filesystem.name()
    } else {
        "set per partition"
    };
    lines.push(Line::from(vec![
        Span::styled(format!("{} ", bullet(DISKS_ROW_ROOT_FS)), root_fs_style),
        Span::styled(format!("Root Filesystem: {root_fs_label}"), root_fs_style),
    ]));

    let preset_label = match app.btrfs_subvolume_preset {
        1 => "Standard (@, @home, @snapshots)",
        2 => "Extended (@, @home, @var_log, @snapshots)",
        _ => "Flat (no subvolumes)",
    };
    let preset_style = row_style(DISKS_ROW_BTRFS_PRESET, app.btrfs_preset_available());
    lines.push(Line::from(vec![
        Span::styled(format!("{} ", bullet(DISKS_ROW_BTRFS_PRESET)), preset_style),
        Span::styled(format!("Btrfs Subvolumes: {preset_label}"), preset_style),
    ]));

    let continue_style = if app.disks_focus_index == DISKS_ROW_CONTINUE
        && matches!(app.focus, super::Focus::Content)
    {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("[ Continue ]", continue_style)));

    let content = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(match app.focus {
                    super::Focus::Content => " Desicion Menu (focused) ",
                    _ => " Desicion Menu ",
                }),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(content, area);
}

/// Whether an lsblk row can be an install target. zram and RAM disks report the type `disk`
/// but live in memory, so an install on them is gone at the next boot.
fn is_install_target(name: &str, devtype: &str) -> bool {
    devtype == "disk" && !name.starts_with("zram") && !name.starts_with("ram")
}

impl AppState {
    pub(crate) fn human_bytes(n: u64) -> String {
        const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
        let mut value = n as f64;
        let mut unit = 0;
        while value >= 1024.0 && unit + 1 < UNITS.len() {
            value /= 1024.0;
            unit += 1;
        }
        if unit == 0 {
            format!("{} {}", n, UNITS[unit])
        } else {
            format!("{:.1} {}", value, UNITS[unit])
        }
    }

    pub fn load_disks_devices(&mut self) {
        if let Ok(output) = Command::new("lsblk")
            .args([
                "-J",
                "-b",
                "-o",
                "NAME,PATH,TYPE,SIZE,RO,MODEL,LOG-SEC,PHY-SEC",
            ])
            .output()
            && output.status.success()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                let mut devices: Vec<DiskDevice> = Vec::new();
                if let Some(blockdevices) = json.get("blockdevices").and_then(|v| v.as_array()) {
                    for dev in blockdevices {
                        let devtype = dev
                            .get("type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let name = dev
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if !is_install_target(&name, &devtype) {
                            continue;
                        }
                        let mut model = dev
                            .get("model")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if model.is_empty() {
                            model = name.clone();
                        }
                        let path = dev
                            .get("path")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| format!("/dev/{name}"));
                        let size_b = dev.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                        let ro = dev.get("ro").and_then(|v| v.as_u64()).unwrap_or(0) != 0;
                        let log_sec = dev.get("log-sec").and_then(|v| v.as_u64()).unwrap_or(0);
                        let phy_sec = dev.get("phy-sec").and_then(|v| v.as_u64()).unwrap_or(0);
                        let mut used_b: u64 = 0;
                        if let Some(children) = dev.get("children").and_then(|v| v.as_array()) {
                            for ch in children {
                                if let Some(sz) = ch.get("size").and_then(|v| v.as_u64()) {
                                    used_b = used_b.saturating_add(sz);
                                }
                            }
                        }
                        let free_b = size_b.saturating_sub(used_b);
                        let size = Self::human_bytes(size_b);
                        let freespace = if size_b == 0 {
                            "-".into()
                        } else {
                            Self::human_bytes(free_b)
                        };
                        let sector_size = if log_sec == 0 && phy_sec == 0 {
                            String::new()
                        } else if log_sec != 0 && phy_sec != 0 && log_sec != phy_sec {
                            format!("{log_sec}/{phy_sec} B")
                        } else {
                            let s = if phy_sec != 0 { phy_sec } else { log_sec };
                            format!("{s} B")
                        };
                        devices.push(DiskDevice {
                            model,
                            path,
                            devtype,
                            size,
                            freespace,
                            sector_size,
                            read_only: ro,
                        });
                    }
                }
                self.disks_devices = devices;
                // Default disk selection preference: /dev/vda, fallback /dev/vdb
                if self.disks_selected_device.is_none() {
                    if self.disks_devices.iter().any(|d| d.path == "/dev/vda") {
                        self.disks_selected_device = Some("/dev/vda".into());
                    } else if self.disks_devices.iter().any(|d| d.path == "/dev/vdb") {
                        self.disks_selected_device = Some("/dev/vdb".into());
                    }
                }
            }
        }

        // Fallback single fake device for Windows/dry-run when lsblk is unavailable
        if (cfg!(windows) || self.dry_run) && self.disks_devices.is_empty() {
            self.disks_devices = vec![DiskDevice {
                model: "Virtual Disk".into(),
                path: "/dev/sda".into(),
                devtype: "disk".into(),
                size: "64.0 GiB".into(),
                freespace: "64.0 GiB".into(),
                sector_size: "512 B".into(),
                read_only: false,
            }];
            if self.disks_selected_device.is_none() {
                self.disks_selected_device = Some("/dev/sda".into());
            }
        }
    }

    pub fn open_disks_device_list(&mut self) {
        self.load_disks_devices();
        self.popup_kind = Some(super::PopupKind::DisksDeviceList);
        let mut lines: Vec<String> = Vec::new();
        for d in &self.disks_devices {
            let ro = if d.read_only { "True" } else { "False" };
            lines.push(format!(
                "{:<30} | {:<20} | {:<6} | {:<10} | {:<12} | {:<15} | {:<10}",
                d.model, d.path, d.devtype, d.size, d.freespace, d.sector_size, ro
            ));
        }
        self.popup_items = lines;
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = 0;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    pub fn open_manual_partition_table_for_selected(&mut self) {
        let Some(device) = self.disks_selected_device.clone() else {
            return;
        };
        self.popup_kind = Some(super::PopupKind::ManualPartitionTable);
        let lsblk = Self::lsblk_partition_json();
        let (rows, meta) = Self::manual_partition_rows(&device, &lsblk, &self.disks_partitions);
        self.popup_items = rows;
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = 0;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
        // Store meta directly in state for robust indexing
        self.manual_partition_row_meta = meta;
    }

    /// Read-only `lsblk -J -b` snapshot in the shape `manual_partition_rows` expects;
    /// `Null` when lsblk is unavailable or fails.
    pub(crate) fn lsblk_partition_json() -> serde_json::Value {
        Command::new("lsblk")
            .args([
                "-J",
                "-b",
                "-o",
                "NAME,PATH,TYPE,SIZE,FSTYPE,MOUNTPOINT,LABEL,PARTFLAGS,START,PHY-SEC,LOG-SEC",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
            .unwrap_or(serde_json::Value::Null)
    }

    /// The disk node for exactly `device` in `lsblk -J -b` output, its size in bytes and its
    /// partitions. `None` when lsblk does not report that device. Shared by the manual
    /// partition editor and the Disks info panel so both list the same partitions.
    pub(crate) fn existing_partitions(
        device: &str,
        lsblk: &serde_json::Value,
    ) -> Option<(u64, Vec<ExistingPartition>)> {
        let dev = lsblk
            .get("blockdevices")
            .and_then(|v| v.as_array())?
            .iter()
            .find(|d| d.get("path").and_then(|v| v.as_str()) == Some(device))?;
        let parent_size = dev.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let sector_size = dev
            .get("phy-sec")
            .and_then(|v| v.as_u64())
            .or_else(|| dev.get("log-sec").and_then(|v| v.as_u64()))
            .unwrap_or(512);
        let parts = dev
            .get("children")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter(|ch| ch.get("type").and_then(|v| v.as_str()) == Some("part"))
            .map(|ch| {
                let str_of = |k: &str| ch.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                let size_bytes = ch.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                let start_bytes = ch
                    .get("start")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                    .saturating_mul(sector_size);
                let name = str_of("name");
                ExistingPartition {
                    name: if name.is_empty() {
                        device.to_string()
                    } else {
                        name
                    },
                    size_bytes,
                    start_bytes,
                    end_bytes: start_bytes.saturating_add(size_bytes),
                    fstype: str_of("fstype"),
                    mountpoint: str_of("mountpoint"),
                }
            })
            .collect();
        Some((parent_size, parts))
    }

    /// Number of partitions lsblk currently reports on `device` (0 when unknown).
    pub(crate) fn existing_partition_count(&self, device: &str) -> usize {
        Self::existing_partitions(device, &Self::lsblk_partition_json())
            .map_or(0, |(_, parts)| parts.len())
    }

    /// One-line statement of what the selected disk mode does to the target disk, shared by
    /// the Disks info panel and the install review so both say the same thing.
    pub(crate) fn disk_erase_notice(&self) -> String {
        if self.disks_mode_index == 2 {
            return "No partitioning: the filesystems already mounted at /mnt are used as they are."
                .into();
        }
        let dev = self
            .disks_selected_device
            .as_deref()
            .unwrap_or("the selected disk");
        format!(
            "Entire disk {dev} is erased: all existing partitions and data are deleted \
             (keeping partitions is not supported)."
        )
    }

    /// Build the manual partition table rows for `device` from `lsblk -J -b` output.
    ///
    /// Rows are: existing partitions (shown as "will be deleted"), created specs, then free
    /// space. Free space covers the whole disk minus created specs only, because partitioning
    /// recreates the label and existing partitions do not survive. Returns the display rows
    /// and a parallel metadata list used for Enter handling.
    pub(crate) fn manual_partition_rows(
        device: &str,
        lsblk: &serde_json::Value,
        specs: &[crate::core::types::DiskPartitionSpec],
    ) -> (Vec<String>, Vec<crate::core::types::ManualPartitionRowMeta>) {
        use crate::core::types::ManualPartitionRowMeta;
        let row = |status: &str,
                   path: &str,
                   kind: &str,
                   start: &str,
                   end: &str,
                   size: &str,
                   fs: &str,
                   mp: &str| {
            format!(
                "{status:<8} | {path:<20} | {kind:<18} | {start:<12} | {end:<12} | {size:<10} | {fs:<14} | {mp:<12} | {:<14}",
                ""
            )
        };
        let mut rows: Vec<String> = Vec::new();
        let mut meta: Vec<ManualPartitionRowMeta> = Vec::new();
        let Some((parent_size, existing)) = Self::existing_partitions(device, lsblk) else {
            return (rows, meta);
        };
        for p in &existing {
            let start_h = if p.start_bytes == 0 {
                String::new()
            } else {
                p.start_bytes.to_string()
            };
            let end_h = if p.end_bytes == 0 {
                String::new()
            } else {
                p.end_bytes.to_string()
            };
            rows.push(row(
                "existing",
                &p.name,
                "will be deleted",
                &start_h,
                &end_h,
                &Self::human_bytes(p.size_bytes),
                &p.fstype,
                &p.mountpoint,
            ));
            meta.push(ManualPartitionRowMeta {
                kind: "existing".into(),
                spec_index: None,
                free_start: None,
                free_end: None,
            });
        }

        let mut used_ranges: Vec<(u64, u64)> = Vec::new();
        let on_device = |spec: &crate::core::types::DiskPartitionSpec| {
            spec.name.as_deref().is_none_or(|name| name == device)
        };
        // The planner numbers partitions by start offset, not by role or creation order.
        let mut by_start: Vec<usize> = (0..specs.len()).filter(|&i| on_device(&specs[i])).collect();
        by_start.sort_by_key(|&i| crate::core::storage::planner::spec_start_sort_key(&specs[i]));
        for (spec_idx, spec) in specs.iter().enumerate() {
            if let Some(dev_name) = &spec.name
                && dev_name != device
            {
                continue;
            }
            let role = spec.role.clone().unwrap_or_default();
            let start = spec.start.clone().unwrap_or_default();
            let size = spec.size.clone().unwrap_or_default();
            let (end, size_h) =
                match crate::core::storage::manual_spec_byte_range(&start, &size, parent_size) {
                    Some((st, end_b)) => {
                        used_ranges.push((st, end_b));
                        let end_h = if crate::core::storage::spec_size_is_byte_length(&size) {
                            end_b.to_string()
                        } else {
                            size.clone()
                        };
                        (end_h, Self::human_bytes(end_b - st))
                    }
                    None => (String::new(), size),
                };
            let number = by_start.iter().position(|&i| i == spec_idx).unwrap_or(0) + 1;
            let display_path =
                crate::core::storage::StoragePlan::partition_path(device, number as u32);
            rows.push(row(
                "created",
                &display_path,
                &role,
                &start,
                &end,
                &size_h,
                spec.fs.as_deref().unwrap_or(""),
                spec.mountpoint.as_deref().unwrap_or(""),
            ));
            meta.push(ManualPartitionRowMeta {
                kind: "created".into(),
                spec_index: Some(spec_idx),
                free_start: None,
                free_end: None,
            });
        }

        if parent_size == 0 {
            return (rows, meta);
        }
        used_ranges.sort_by_key(|(s, _)| *s);
        let (usable_start, usable_end) = crate::core::storage::usable_disk_range(parent_size);
        let align = crate::core::storage::PARTITION_ALIGN_BYTES;
        let mut gaps: Vec<(u64, u64)> = Vec::new();
        let mut cursor: u64 = usable_start;
        for (s, e) in used_ranges {
            if s > cursor {
                gaps.push((cursor, s.min(usable_end)));
            }
            cursor = cursor.max(e.div_ceil(align) * align);
        }
        if cursor < usable_end {
            gaps.push((cursor, usable_end));
        }
        for (free_start, free_end) in gaps.into_iter().filter(|(s, e)| e > s) {
            rows.push(row(
                "free",
                device,
                "Free space",
                &free_start.to_string(),
                &free_end.to_string(),
                &Self::human_bytes(free_end - free_start),
                "",
                "",
            ));
            meta.push(ManualPartitionRowMeta {
                kind: "free".into(),
                spec_index: None,
                free_start: Some(free_start),
                free_end: Some(free_end),
            });
        }
        (rows, meta)
    }

    pub fn open_manual_partition_create(&mut self, free_used_bytes: u64, free_total_bytes: u64) {
        // Ensure we are not in edit mode when starting a fresh create flow
        self.manual_edit_index = None;
        self.popup_kind = Some(super::PopupKind::ManualPartitionKindSelect);
        self.manual_create_free_start_bytes = free_used_bytes;
        self.manual_create_free_end_bytes = free_total_bytes;
        self.manual_create_selected_size_bytes = 0;
        self.manual_create_units_index = 3; // default GiB display
        // First step: Kind selection
        let mut kinds = vec![
            "BOOT".to_string(),
            "SWAP".to_string(),
            "ROOT".to_string(),
            "OTHER".to_string(),
            "BIOS_BOOT".to_string(),
        ];
        for k in &mut kinds {
            let created_exists = self
                .disks_partitions
                .iter()
                .any(|p| p.role.as_deref().unwrap_or("").eq_ignore_ascii_case(k));
            if created_exists {
                *k = format!("{k} (created)");
            }
        }
        self.popup_items = kinds;
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = 0;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        let default_bytes = free_total_bytes.saturating_sub(free_used_bytes);
        self.custom_input_buffer = format!("{}", default_bytes / (1024 * 1024 * 1024));
        self.popup_open = true;
    }

    pub fn open_manual_partition_size_units(&mut self) {
        self.popup_kind = Some(super::PopupKind::ManualPartitionCreate);
        // Choose sensible defaults per kind when not editing
        // BOOT: 1 GiB, SWAP: 4 GiB, otherwise remaining space
        let remaining_bytes = self
            .manual_create_free_end_bytes
            .saturating_sub(self.manual_create_free_start_bytes);
        if self.manual_edit_index.is_none() && self.manual_create_kind_index == 4 {
            // GRUB's core image fits in 1 MiB; GiB would be absurd for this partition.
            self.manual_create_units_index = 2;
            self.custom_input_buffer = "1".into();
        } else if self.manual_edit_index.is_none() {
            let desired_gib: u64 = match self.manual_create_kind_index {
                0 => 1, // BOOT
                1 => 4, // SWAP
                _ => remaining_bytes / (1024 * 1024 * 1024),
            };
            let desired_bytes = desired_gib.saturating_mul(1024 * 1024 * 1024);
            let final_bytes = desired_bytes.min(remaining_bytes);
            self.custom_input_buffer = format!("{}", final_bytes / (1024 * 1024 * 1024));
        } else if self.custom_input_buffer.trim().is_empty() {
            // Fallback: for edit flows that somehow have empty buffer, use remaining
            self.custom_input_buffer = format!("{}", remaining_bytes / (1024 * 1024 * 1024));
        }
        // Clear selected size until confirmed
        self.manual_create_selected_size_bytes = 0;
        self.manual_create_focus_units = false;
        // Default unit to GiB; clamp to 0..=3 (B, KiB/KB, MiB/MB, GiB/GB)
        if self.manual_create_units_index > 3 {
            self.manual_create_units_index = 3;
        }
        self.popup_items = vec![
            "Start        | ".to_string() + &format!("{}", self.manual_create_free_start_bytes),
            "End          | ".to_string() + &format!("{}", self.manual_create_free_end_bytes),
            "Size         | ".to_string() + &self.custom_input_buffer,
            String::from("--UNITS--"),
            String::from("B"),
            String::from("KiB / KB"),
            String::from("MiB / MB"),
            String::from("GiB / GB"),
        ];
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = 0; // not used in this view
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    pub fn open_manual_partition_fs_select(&mut self) {
        self.popup_kind = Some(super::PopupKind::ManualPartitionFilesystem);
        // Build FS options based on kind
        let fs = match self.manual_create_kind_index {
            0 => vec!["fat32", "fat16", "fat12"],
            1 => vec!["linux-swap"],
            // Root needs a Linux filesystem (permissions, symlinks). Every name here must have
            // a `DeviceStack::mkfs_command`.
            2 => vec!["btrfs", "ext2", "ext3", "ext4", "f2fs", "xfs"],
            3 => vec![
                "btrfs", "ext2", "ext3", "ext4", "f2fs", "fat12", "fat16", "fat32", "xfs",
            ],
            _ => vec!["ext4"],
        };
        self.manual_create_fs_options = fs.iter().map(|s| s.to_string()).collect();
        // An edit starts at the partition's current filesystem, so Enter keeps it.
        self.manual_create_fs_index = self
            .edited_partition()
            .and_then(|spec| spec.fs.as_deref())
            .and_then(|cur| self.manual_create_fs_options.iter().position(|f| f == cur))
            .unwrap_or(0);
        self.popup_items = self.manual_create_fs_options.clone();
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = self.manual_create_fs_index;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    /// The created partition being modified, if this create flow is an edit.
    pub(crate) fn edited_partition(&self) -> Option<&crate::core::types::DiskPartitionSpec> {
        self.manual_edit_index
            .and_then(|idx| self.disks_partitions.get(idx))
    }

    /// Kinds that offer the "Encrypt with LUKS2?" step: ROOT and OTHER. The ESP, BIOS boot
    /// and swap partitions are never encrypted (see `manual_luks_mapper` in the planner).
    pub(crate) fn manual_kind_offers_encryption(kind_index: usize) -> bool {
        matches!(kind_index, 2 | 3)
    }

    pub fn open_manual_partition_encrypt(&mut self) {
        self.popup_kind = Some(super::PopupKind::ManualPartitionEncrypt);
        self.popup_items = vec![
            "No".into(),
            "Yes (one passphrase for all, set on the Disk Encryption screen)".into(),
        ];
        self.popup_visible_indices = vec![0, 1];
        let current = self
            .edited_partition()
            .and_then(|spec| spec.encrypt)
            .unwrap_or(false);
        self.manual_create_encrypt = current;
        self.popup_selected_visible = usize::from(current);
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    pub fn open_manual_partition_mountpoint(&mut self) {
        self.popup_kind = Some(super::PopupKind::ManualPartitionMountpoint);
        self.custom_input_buffer.clear();
        // Defaults based on kind; an edited OTHER partition keeps its mountpoint.
        let edited_mountpoint = self
            .edited_partition()
            .and_then(|spec| spec.mountpoint.clone())
            .filter(|mp| !mp.is_empty());
        self.manual_create_mountpoint = match (self.manual_create_kind_index, edited_mountpoint) {
            (0, _) => "/boot".into(),
            (2, _) => "/".into(),
            (3, Some(mp)) => mp,
            (3, None) => "/mnt".into(),
            _ => String::new(),
        };
        self.custom_input_buffer = self.manual_create_mountpoint.clone();
        self.popup_open = true;
        self.popup_items.clear();
        self.popup_visible_indices.clear();
        self.popup_selected_visible = 0;
        self.popup_in_search = false;
        self.popup_search_query.clear();
    }

    /// Whether the btrfs subvolume preset applies: the automatic layout with a btrfs root,
    /// or a manual layout whose ROOT partition is btrfs.
    pub fn btrfs_preset_available(&self) -> bool {
        use crate::core::storage::AutoRootFilesystem;
        match self.disks_mode_index {
            0 => self.auto_root_filesystem == AutoRootFilesystem::Btrfs,
            1 => self.disks_partitions.iter().any(|p| {
                p.role
                    .as_deref()
                    .is_some_and(|r| r.eq_ignore_ascii_case("ROOT"))
                    && p.fs.as_deref() == Some("btrfs")
            }),
            _ => false,
        }
    }

    pub fn open_auto_root_filesystem_popup(&mut self) {
        use crate::core::storage::AutoRootFilesystem;
        self.popup_kind = Some(super::PopupKind::AutoRootFilesystem);
        self.popup_items = AutoRootFilesystem::ALL
            .iter()
            .map(|fs| fs.name().to_string())
            .collect();
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = AutoRootFilesystem::ALL
            .iter()
            .position(|fs| *fs == self.auto_root_filesystem)
            .unwrap_or(0);
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    pub fn open_btrfs_subvolume_preset_popup(&mut self) {
        self.popup_kind = Some(super::PopupKind::BtrfsSubvolumePreset);
        self.popup_items = vec![
            "Flat (no subvolumes)".to_string(),
            "Standard (@, @home, @snapshots)".to_string(),
            "Extended (@, @home, @var_log, @snapshots)".to_string(),
        ];
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = self.btrfs_subvolume_preset;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    /// Runs findmnt + swapon and stores results for the pre-mounted info panel.
    pub fn refresh_pre_mounted_probe_cache(&mut self) {
        self.pre_mounted_cache_findmnt_failed = true;
        self.pre_mounted_cache_mount_lines.clear();
        self.pre_mounted_cache_swap_devices.clear();

        if let Ok(output) = Command::new("findmnt")
            .args(["-J", "-R", "--target", "/mnt"])
            .output()
            && output.status.success()
            && let Ok(json) = serde_json::from_slice::<serde_json::Value>(&output.stdout)
            && let Some(filesystems) = json.get("filesystems").and_then(|v| v.as_array())
        {
            self.pre_mounted_cache_findmnt_failed = false;
            fn collect(lines: &mut Vec<String>, fs_array: &[serde_json::Value]) {
                for fs in fs_array {
                    let target = fs.get("target").and_then(|v| v.as_str()).unwrap_or("");
                    let source = fs.get("source").and_then(|v| v.as_str()).unwrap_or("");
                    let fstype = fs.get("fstype").and_then(|v| v.as_str()).unwrap_or("");
                    if !target.is_empty() && !source.is_empty() {
                        lines.push(format!("  {source} -> {target} ({fstype})"));
                    }
                    if let Some(children) = fs.get("children").and_then(|v| v.as_array()) {
                        collect(lines, children);
                    }
                }
            }
            collect(&mut self.pre_mounted_cache_mount_lines, filesystems);
        }

        if let Ok(out) = Command::new("swapon")
            .args(["--raw", "--noheadings"])
            .output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            self.pre_mounted_cache_swap_devices = text
                .lines()
                .filter_map(|l| l.split_whitespace().next())
                .map(str::to_string)
                .collect();
        }

        self.pre_mounted_cache_instant = Some(Instant::now());
    }

    /// Refreshes the Manual mode panel's list of existing partitions on the selected disk
    /// while the Disks screen shows it: at once after the device changes, else every 3 s.
    pub fn maybe_refresh_manual_existing_cache(&mut self) {
        if self.current_screen() != Screen::Disks || self.disks_mode_index != 1 {
            return;
        }
        let Some(device) = self.disks_selected_device.clone() else {
            self.manual_existing_cache_lines.clear();
            self.manual_existing_cache_key = None;
            return;
        };
        const TTL: Duration = Duration::from_secs(3);
        let fresh = self
            .manual_existing_cache_key
            .as_ref()
            .is_some_and(|(cached, at)| *cached == device && at.elapsed() < TTL);
        if fresh {
            return;
        }
        self.manual_existing_cache_lines =
            Self::existing_partition_lines(&device, &Self::lsblk_partition_json());
        self.manual_existing_cache_key = Some((device, Instant::now()));
    }

    /// One summary line per existing partition of `device` in `lsblk`, for the info panel.
    pub(crate) fn existing_partition_lines(device: &str, lsblk: &serde_json::Value) -> Vec<String> {
        Self::existing_partitions(device, lsblk)
            .map(|(_, parts)| {
                parts
                    .into_iter()
                    .map(|p| {
                        format!(
                            "{} {} [{}..{}] {}",
                            p.name,
                            Self::human_bytes(p.size_bytes),
                            p.start_bytes,
                            p.end_bytes,
                            p.fstype
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Refreshes pre-mounted probe data when the user is on that screen, throttled by TTL.
    pub fn maybe_refresh_pre_mounted_probe_cache(&mut self) {
        if self.current_screen() != Screen::Disks || self.disks_mode_index != 2 {
            return;
        }
        const TTL: Duration = Duration::from_secs(3);
        let stale = match self.pre_mounted_cache_instant {
            None => true,
            Some(t) => t.elapsed() >= TTL,
        };
        if stale {
            self.refresh_pre_mounted_probe_cache();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AppState;
    use crate::core::types::DiskPartitionSpec;

    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;

    fn lsblk_with_full_disk() -> serde_json::Value {
        // Existing partitions cover the whole disk; on the old code no free row survived.
        serde_json::json!({ "blockdevices": [
            { "name": "vda", "path": "/dev/vda", "type": "disk", "size": 10 * GIB, "phy-sec": 512,
              "children": [
                { "name": "vda1", "path": "/dev/vda1", "type": "part", "size": 512 * MIB,
                  "start": 2048, "fstype": "vfat", "mountpoint": null },
                { "name": "vda2", "path": "/dev/vda2", "type": "part",
                  "size": 10 * GIB - 513 * MIB, "start": 2048 + 1024 * 1024, "fstype": "ext4",
                  "mountpoint": null }
              ] },
            { "name": "vdb", "path": "/dev/vdb", "type": "disk", "size": 4 * GIB, "phy-sec": 512,
              "children": [] }
        ] })
    }

    fn free_ranges(meta: &[crate::core::types::ManualPartitionRowMeta]) -> Vec<(u64, u64)> {
        meta.iter()
            .filter(|m| m.kind == "free")
            .map(|m| (m.free_start.unwrap(), m.free_end.unwrap()))
            .collect()
    }

    #[test]
    fn free_space_ignores_existing_partitions() {
        let (rows, meta) =
            AppState::manual_partition_rows("/dev/vda", &lsblk_with_full_disk(), &[]);
        assert_eq!(free_ranges(&meta), vec![(MIB, 10 * GIB - MIB)], "{rows:#?}");
        let existing: Vec<&String> = rows.iter().filter(|r| r.starts_with("existing")).collect();
        assert_eq!(existing.len(), 2, "{rows:#?}");
        assert!(
            existing.iter().all(|r| r.contains("will be deleted")),
            "{rows:#?}"
        );
    }

    #[test]
    fn free_space_is_whole_disk_minus_created_specs() {
        let specs = vec![DiskPartitionSpec {
            name: Some("/dev/vda".into()),
            role: Some("BOOT".into()),
            fs: Some("fat32".into()),
            start: Some(MIB.to_string()),
            size: Some(GIB.to_string()),
            mountpoint: Some("/boot".into()),
            ..Default::default()
        }];
        let (rows, meta) =
            AppState::manual_partition_rows("/dev/vda", &lsblk_with_full_disk(), &specs);
        assert_eq!(
            free_ranges(&meta),
            vec![(MIB + GIB, 10 * GIB - MIB)],
            "{rows:#?}"
        );
        assert_eq!(meta.iter().filter(|m| m.kind == "created").count(), 1);
    }

    #[test]
    fn free_space_excludes_a_spec_that_extends_to_the_disk_end() {
        // Worked case from the F01 review: BOOT [1 MiB, 1025 MiB) and ROOT from 1025 MiB with
        // size 100% leave nothing free on a populated 10 GiB disk (the first MiB holds the
        // partition table).
        let spec = |role: &str, start: u64, size: &str| DiskPartitionSpec {
            name: Some("/dev/vda".into()),
            role: Some(role.into()),
            start: Some(start.to_string()),
            size: Some(size.into()),
            ..Default::default()
        };
        let specs = vec![
            spec("BOOT", MIB, &GIB.to_string()),
            spec("ROOT", 1025 * MIB, "100%"),
        ];
        let (rows, meta) =
            AppState::manual_partition_rows("/dev/vda", &lsblk_with_full_disk(), &specs);
        assert_eq!(free_ranges(&meta), Vec::<(u64, u64)>::new(), "{rows:#?}");
    }

    #[test]
    fn free_space_honours_absolute_unit_end_positions() {
        let specs = vec![DiskPartitionSpec {
            name: Some("/dev/vda".into()),
            role: Some("ROOT".into()),
            start: Some(MIB.to_string()),
            size: Some("5121MiB".into()),
            ..Default::default()
        }];
        let (rows, meta) =
            AppState::manual_partition_rows("/dev/vda", &lsblk_with_full_disk(), &specs);
        assert_eq!(
            free_ranges(&meta),
            vec![(5121 * MIB, 10 * GIB - MIB)],
            "{rows:#?}"
        );
    }

    #[test]
    fn free_space_honours_fractional_unit_end_positions() {
        // Worked case from the F01 round-2 review: ROOT from 1025 MiB to the end position
        // 5.5GiB (as the planner passes it to parted) must not be offered as free space.
        let spec = |role: &str, start: u64, size: &str| DiskPartitionSpec {
            name: Some("/dev/vda".into()),
            role: Some(role.into()),
            start: Some(start.to_string()),
            size: Some(size.into()),
            ..Default::default()
        };
        let specs = vec![
            spec("BOOT", MIB, &GIB.to_string()),
            spec("ROOT", 1025 * MIB, "5.5GiB"),
        ];
        let (rows, meta) =
            AppState::manual_partition_rows("/dev/vda", &lsblk_with_full_disk(), &specs);
        assert_eq!(
            free_ranges(&meta),
            vec![(5632 * MIB, 10 * GIB - MIB)],
            "{rows:#?}"
        );
    }

    #[test]
    fn free_space_keeps_the_partition_table_areas_and_mib_alignment() {
        // A 20 GiB disk: the default "rest of disk" used to end at 20480MiB, which parted
        // rejects as outside the device, and the first free region started at byte 0.
        assert_eq!(
            crate::core::storage::usable_disk_range(20 * GIB),
            (MIB, 20 * GIB - MIB)
        );
        // An odd-sized disk ends on the last whole MiB before the reserved tail.
        assert_eq!(
            crate::core::storage::usable_disk_range(10 * GIB + 12345),
            (MIB, 10 * GIB - MIB)
        );
        let specs = vec![DiskPartitionSpec {
            name: Some("/dev/vda".into()),
            role: Some("BIOS_BOOT".into()),
            start: Some(MIB.to_string()),
            size: "1000".to_string().into(),
            ..Default::default()
        }];
        let (rows, meta) =
            AppState::manual_partition_rows("/dev/vda", &lsblk_with_full_disk(), &specs);
        // The next free region starts on the following MiB boundary, not at byte MIB + 1000.
        assert_eq!(
            free_ranges(&meta),
            vec![(2 * MIB, 10 * GIB - MIB)],
            "{rows:#?}"
        );
    }

    #[test]
    fn preview_numbers_partitions_by_position_like_the_planner() {
        // Created out of order: ROOT first at the end, then BIOS_BOOT and BOOT before it.
        // Earlier releases showed ROOT as vda3 and BOOT as vda1 regardless of position.
        let spec = |role: &str, start: u64, size: u64, fs: &str, mp: &str| DiskPartitionSpec {
            name: Some("/dev/vda".into()),
            role: Some(role.into()),
            start: Some(start.to_string()),
            size: Some(size.to_string()),
            fs: (!fs.is_empty()).then(|| fs.to_string()),
            mountpoint: (!mp.is_empty()).then(|| mp.to_string()),
            ..Default::default()
        };
        let specs = vec![
            spec("ROOT", 1026 * MIB, 4 * GIB, "ext4", "/"),
            spec("BIOS_BOOT", MIB, MIB, "", ""),
            spec("BOOT", 2 * MIB, GIB, "fat32", "/boot"),
        ];
        let (rows, _) =
            AppState::manual_partition_rows("/dev/vda", &lsblk_with_full_disk(), &specs);
        let shown: Vec<(String, String)> = rows
            .iter()
            .filter(|r| r.starts_with("created"))
            .map(|r| {
                let cols: Vec<&str> = r.split('|').map(str::trim).collect();
                (cols[2].to_string(), cols[1].to_string())
            })
            .collect();
        let mut state = AppState::new(true);
        state.firmware_uefi_override = Some(true);
        state.disks_mode_index = 1;
        state.disks_selected_device = Some("/dev/vda".into());
        state.disks_partitions = specs;
        let plan = crate::core::storage::planner::StoragePlanner::compile(&state).unwrap();
        for (role, path) in &shown {
            let planned = plan.devices[0]
                .partitions
                .iter()
                .find(|p| p.role == crate::core::storage::PartitionRole::from_str_role(role))
                .unwrap();
            assert_eq!(
                path,
                &crate::core::storage::StoragePlan::partition_path("/dev/vda", planned.number),
                "{role}: {rows:#?}"
            );
        }
        assert_eq!(
            shown,
            [
                ("ROOT".to_string(), "/dev/vda3".to_string()),
                ("BIOS_BOOT".into(), "/dev/vda1".into()),
                ("BOOT".into(), "/dev/vda2".into()),
            ]
        );
    }

    #[test]
    fn existing_partitions_match_the_device_exactly() {
        let lsblk = serde_json::json!({ "blockdevices": [
            { "name": "sda", "path": "/dev/sda", "type": "disk", "size": GIB, "children": [
                { "name": "sda1", "path": "/dev/sda1", "type": "part", "size": MIB, "start": 2048 }
            ] },
            { "name": "sdaa", "path": "/dev/sdaa", "type": "disk", "size": GIB, "children": [
                { "name": "sdaa1", "path": "/dev/sdaa1", "type": "part", "size": MIB, "start": 2048 }
            ] }
        ] });
        let (_, parts) = AppState::existing_partitions("/dev/sda", &lsblk).expect("sda");
        let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["sda1"]);
    }

    #[test]
    fn erase_notice_names_device_for_auto_and_manual_only() {
        let mut app = AppState::new(true);
        app.disks_selected_device = Some("/dev/vda".into());
        for mode in [0, 1] {
            app.disks_mode_index = mode;
            let text = app.disk_erase_notice();
            assert!(
                text.contains("Entire disk /dev/vda is erased")
                    && text.contains("all existing partitions and data are deleted"),
                "{text}"
            );
        }
        app.disks_mode_index = 2;
        let text = app.disk_erase_notice();
        assert!(
            text.starts_with("No partitioning") && !text.contains("erased"),
            "{text}"
        );
    }

    #[test]
    fn unknown_device_yields_no_rows() {
        let (rows, meta) = AppState::manual_partition_rows("/dev/vd", &lsblk_with_full_disk(), &[]);
        assert!(rows.is_empty() && meta.is_empty());
    }

    fn on_manual_disks_screen(device: &str) -> AppState {
        let mut app = AppState::new(false);
        app.selected_index = app
            .menu_entries
            .iter()
            .position(|e| e.screen == crate::core::types::Screen::Disks)
            .expect("Disks entry");
        app.disks_mode_index = 1;
        app.disks_selected_device = Some(device.into());
        app
    }

    #[test]
    fn existing_partition_lines_summarise_each_partition() {
        assert_eq!(
            AppState::existing_partition_lines("/dev/vda", &lsblk_with_full_disk()),
            vec![
                format!("vda1 512.0 MiB [{}..{}] vfat", MIB, 513 * MIB),
                format!("vda2 9.5 GiB [{}..{}] ext4", 513 * MIB, 10 * GIB),
            ]
        );
        assert!(AppState::existing_partition_lines("/dev/vdb", &lsblk_with_full_disk()).is_empty());
    }

    #[test]
    fn the_partition_cache_is_reused_until_it_expires_or_the_device_changes() {
        let mut app = on_manual_disks_screen("/dev/vda");
        app.manual_existing_cache_lines = vec!["cached".into()];
        app.manual_existing_cache_key = Some(("/dev/vda".into(), std::time::Instant::now()));
        app.maybe_refresh_manual_existing_cache();
        assert_eq!(app.manual_existing_cache_lines, vec!["cached".to_string()]);

        // A different device refreshes at once; the test disk path does not exist, so no lines.
        app.disks_selected_device = Some("/dev/archinstall-rs-test-missing".into());
        app.maybe_refresh_manual_existing_cache();
        assert!(app.manual_existing_cache_lines.is_empty());
        assert_eq!(
            app.manual_existing_cache_key
                .as_ref()
                .map(|(d, _)| d.as_str()),
            Some("/dev/archinstall-rs-test-missing")
        );
    }

    #[test]
    fn the_manual_info_panel_lists_cached_partitions() {
        let mut app = on_manual_disks_screen("/dev/vda");
        app.manual_existing_cache_lines = vec!["vda1 cached".into()];
        app.manual_existing_cache_key = Some(("/dev/vda".into(), std::time::Instant::now()));
        let backend = ratatui::backend::TestBackend::new(120, 40);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| crate::render::draw(f, &mut app))
            .expect("draw");
        let buf = terminal.backend().buffer();
        let text: String = (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(text.contains("- vda1 cached"), "{text}");
    }

    #[test]
    fn memory_disks_are_not_install_targets() {
        assert!(super::is_install_target("vda", "disk"));
        assert!(super::is_install_target("nvme0n1", "disk"));
        assert!(!super::is_install_target("zram0", "disk"));
        assert!(!super::is_install_target("ram0", "disk"));
        assert!(!super::is_install_target("loop0", "loop"));
        assert!(!super::is_install_target("sr0", "rom"));
    }
}
