use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use crate::app::AppState;
use crate::app::bootloader::EFISTUB_MENU_LABEL;

pub(super) fn render(frame: &mut Frame, app: &mut AppState, area: Rect) {
    let bl = match app.bootloader_index {
        0 => "Systemd-boot",
        1 => "Grub",
        2 => EFISTUB_MENU_LABEL,
        _ => "Limine",
    };
    let mut info_lines = vec![
        Line::from(Span::styled(
            "Info",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(format!("Bootloader: {bl}")),
        Line::from(format!("Secure Boot: {}", app.secure_boot_status_text())),
    ];
    if let Some(note) = app.secure_boot_note() {
        info_lines.push(Line::from(Span::styled(
            note,
            Style::default().fg(Color::Yellow),
        )));
    }

    let mut desc_lines = vec![Line::from(Span::styled(
        "Description",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ))];
    desc_lines.push(Line::from("A bootloader is a program that starts at system boot, loading the Operating System kernel and initializing hardware. Systemd-boot is simple, UEFI-only, and uses separate text files for each boot entry, making it easy to maintain, but offers minimal features and customization. GRUB2 is more complex, working on both BIOS and UEFI, supporting advanced features, graphical menus, multi-OS setups, and custom scripts, making it ideal for diverse or complex boot needs. Limine is a modern, lightweight bootloader supporting both UEFI and legacy BIOS. It uses a simple limine.conf, supports multiple kernels, and works well for straightforward Arch setups with or without disk encryption."));
    desc_lines.push(Line::from(
        "Efistub (experimental, UEFI only) registers the kernel or a UKI directly with the firmware. Some firmware ignores cmdline options for direct kernel boot; use Unified Kernel Images in that case.",
    ));
    // UKI advice only where the UKI screen exists (UEFI firmware); on BIOS the flag has no effect.
    let efistub_with_uki_screen = app.bootloader_index == 2 && app.uki_offered();
    if efistub_with_uki_screen && !app.uki_applies() {
        desc_lines.push(Line::from(Span::styled(
            "Note: Without UKI, Efistub has no UEFI standard fallback path (EFI/BOOT/BOOTX64.EFI). Consider enabling Unified Kernel Images for maximum firmware compatibility.",
            Style::default().fg(Color::Yellow),
        )));
    }
    if efistub_with_uki_screen {
        desc_lines.push(Line::from(Span::styled(
            "Recommendation: Efistub (experimental) should use UKI for better firmware compatibility.",
            Style::default().fg(Color::Yellow),
        )));
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(area);

    let description = Paragraph::new(desc_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Description "),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(description, chunks[0]);

    let info = Paragraph::new(info_lines)
        .block(Block::default().borders(Borders::ALL).title(" Info "))
        .wrap(Wrap { trim: true });
    frame.render_widget(info, chunks[1]);
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use crate::core::types::SecureBootState;

    fn info_text(uefi: bool, uki: bool) -> String {
        let mut app = AppState::new(true);
        app.firmware_uefi_override = Some(uefi);
        app.secure_boot_override = Some(SecureBootState::Disabled);
        app.bootloader_index = 2;
        app.uki_enabled = uki;
        let backend = ratatui::backend::TestBackend::new(200, 40);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| super::render(f, &mut app, f.area()))
            .expect("draw");
        let buf = terminal.backend().buffer();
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
    fn efistub_uki_advice_only_where_the_uki_screen_exists() {
        let uefi_without = info_text(true, false);
        assert!(uefi_without.contains("Consider enabling Unified Kernel"));
        assert!(uefi_without.contains("Recommendation: Efistub"));
        let uefi_with = info_text(true, true);
        assert!(!uefi_with.contains("Consider enabling Unified Kernel"));
        assert!(uefi_with.contains("Recommendation: Efistub"));
        for uki in [false, true] {
            let bios = info_text(false, uki);
            assert!(!bios.contains("Consider enabling Unified Kernel"), "{bios}");
            assert!(!bios.contains("Recommendation: Efistub"), "{bios}");
        }
    }
}
