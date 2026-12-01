use std::process::Command;

use super::{AppState, PopupKind, Screen};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

#[derive(Debug)]
pub enum LocalesLoadError {
    ListKeymaps,
    ReadLocaleGen,
    ListEncodings,
}

impl std::fmt::Display for LocalesLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocalesLoadError::ListKeymaps => write!(f, "failed to list keymaps"),
            LocalesLoadError::ReadLocaleGen => write!(f, "failed to read /etc/locale.gen"),
            LocalesLoadError::ListEncodings => write!(f, "failed to list encodings"),
        }
    }
}

impl std::error::Error for LocalesLoadError {}

impl AppState {
    pub fn apply_live_keyboard_layout(&mut self, layout: &str) {
        if self.dry_run {
            self.info_message = format!("[DRY-RUN] Would run: loadkeys {layout}");
        } else {
            let _ = Command::new("loadkeys").arg(layout).status();
        }
        // Show a short toast in the bottom-right for feedback
        self.toast_message = Some(format!("Keyboard layout: {layout}"));
        self.toast_deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
    }

    pub fn current_keyboard_layout(&self) -> String {
        let idx = if self.editing_locales {
            self.draft_keyboard_layout_index
        } else {
            self.keyboard_layout_index
        };
        self.keyboard_layout_options
            .get(idx)
            .cloned()
            .unwrap_or_else(|| "<none>".into())
    }

    pub fn current_locale_language(&self) -> String {
        let idx = if self.editing_locales {
            self.draft_locale_language_index
        } else {
            self.locale_language_index
        };
        self.locale_language_options
            .get(idx)
            .cloned()
            .unwrap_or_else(|| "<none>".into())
    }

    pub fn current_locale_encoding(&self) -> String {
        let idx = if self.editing_locales {
            self.draft_locale_encoding_index
        } else {
            self.locale_encoding_index
        };
        self.locale_encoding_options
            .get(idx)
            .cloned()
            .unwrap_or_else(|| "<none>".into())
    }

    pub fn open_locales_popup(&mut self) {
        if self.current_screen() != Screen::Locales || self.focus != super::Focus::Content {
            return;
        }
        let (kind, opts, current_idx) = match self.locales_focus_index {
            0 => (
                PopupKind::KeyboardLayout,
                self.keyboard_layout_options.clone(),
                if self.editing_locales {
                    self.draft_keyboard_layout_index
                } else {
                    self.keyboard_layout_index
                },
            ),
            1 => (
                PopupKind::LocaleLanguage,
                self.locale_language_options.clone(),
                if self.editing_locales {
                    self.draft_locale_language_index
                } else {
                    self.locale_language_index
                },
            ),
            2 => (
                PopupKind::LocaleEncoding,
                self.locale_encoding_options.clone(),
                if self.editing_locales {
                    self.draft_locale_encoding_index
                } else {
                    self.locale_encoding_index
                },
            ),
            _ => return,
        };
        self.popup_kind = Some(kind);
        self.popup_items = opts;
        self.popup_search_query.clear();
        self.popup_in_search = false;
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = self
            .popup_visible_indices
            .iter()
            .position(|&i| i == current_idx)
            .unwrap_or(0);
        self.popup_open = true;
    }

    pub fn start_locales_edit(&mut self) {
        if self.current_screen() != Screen::Locales {
            return;
        }
        let _ = self.load_locales_options();
        self.editing_locales = true;
        self.draft_keyboard_layout_index = self.keyboard_layout_index;
        self.draft_locale_language_index = self.locale_language_index;
        self.draft_locale_encoding_index = self.locale_encoding_index;
        self.cmdline_open = false;
        self.cmdline_buffer.clear();
    }

    pub fn apply_locales_edit(&mut self) {
        if !self.editing_locales {
            return;
        }
        self.keyboard_layout_index = self.draft_keyboard_layout_index;
        self.locale_language_index = self.draft_locale_language_index;
        self.locale_encoding_index = self.draft_locale_encoding_index;
        self.editing_locales = false;

        // Apply keyboard layout to the live environment (unless dry-run)
        if let Some(layout) = self
            .keyboard_layout_options
            .get(self.keyboard_layout_index)
            .cloned()
        {
            self.apply_live_keyboard_layout(&layout);
        }
    }

    pub fn discard_locales_edit(&mut self) {
        self.editing_locales = false;
        self.cmdline_open = false;
        self.cmdline_buffer.clear();
    }

    pub fn load_locales_options(&mut self) -> Result<(), LocalesLoadError> {
        if self.locales_loaded {
            return Ok(());
        }

        // Keyboard layouts
        if let Ok(output) = Command::new("localectl").arg("list-keymaps").output()
            && output.status.success()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            let mut items: Vec<String> = text
                .lines()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            items.sort();
            self.keyboard_layout_options = items;
        }

        // Locale languages and their encodings from /etc/locale.gen
        // Note: On the Arch ISO, most locales are commented out. We still want
        // to present them as selectable options, so we parse commented lines too.
        if let Ok(text) = std::fs::read_to_string("/etc/locale.gen") {
            let (languages, charsets) = parse_locale_gen(&text);
            self.locale_language_options = languages;
            self.locale_language_to_encoding = charsets;
        }

        // Encodings
        if let Ok(output) = Command::new("locale").arg("-m").output()
            && output.status.success()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            let mut items: Vec<String> = text
                .lines()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            items.sort();
            self.locale_encoding_options = items;
        }

        // Fallbacks for Windows/dry-run where above sources are unavailable
        if (cfg!(windows) || self.dry_run) && self.keyboard_layout_options.is_empty() {
            self.keyboard_layout_options = vec!["us".into()];
        }
        if (cfg!(windows) || self.dry_run) && self.locale_language_options.is_empty() {
            self.locale_language_options = vec!["en_US.UTF-8".into()];
            self.locale_language_to_encoding
                .insert("en_US.UTF-8".into(), "UTF-8".into());
        }
        if (cfg!(windows) || self.dry_run) && self.locale_encoding_options.is_empty() {
            self.locale_encoding_options = vec!["UTF-8".into()];
        }

        self.locales_loaded = true;
        Ok(())
    }
}

/// Reads the `<locale> <charset>` entries of a `locale.gen` file, commented or not.
///
/// On the Arch ISO almost every entry is commented out, so commented lines count too. The
/// file's own description is also commented, so a line counts only when it has exactly two
/// fields shaped like a locale name (`en_US.UTF-8`, `sr_RS@latin`, `C.UTF-8`) and a charmap
/// name (`UTF-8`, `ISO-8859-15`). Returns the sorted locale names and each one's charset.
pub(crate) fn parse_locale_gen(
    text: &str,
) -> (Vec<String>, std::collections::BTreeMap<String, String>) {
    fn is_locale_name(s: &str) -> bool {
        let (base, modifier) = s.split_once('@').unwrap_or((s, ""));
        let (lang_territory, codeset) = base.split_once('.').unwrap_or((base, ""));
        let (lang, territory) = lang_territory
            .split_once('_')
            .unwrap_or((lang_territory, ""));
        let word = |w: &str| w.chars().all(|c| c.is_ascii_alphanumeric());
        !lang.is_empty()
            && lang.chars().all(|c| c.is_ascii_alphabetic())
            && (lang == "C" || lang.chars().all(|c| c.is_ascii_lowercase()))
            && word(territory)
            && codeset
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
            && word(modifier)
    }
    fn is_charmap_name(s: &str) -> bool {
        !s.is_empty()
            && s.chars().any(|c| c.is_ascii_alphanumeric())
            && s.chars().all(|c| {
                c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.' | ':')
            })
    }
    let mut charsets = std::collections::BTreeMap::new();
    for line in text.lines() {
        let entry = line.trim().trim_start_matches('#').trim();
        let fields: Vec<&str> = entry.split_whitespace().collect();
        if let [locale, charset] = fields[..]
            && is_locale_name(locale)
            && is_charmap_name(charset)
        {
            charsets.insert(locale.to_string(), charset.to_string());
        }
    }
    (charsets.keys().cloned().collect(), charsets)
}

pub fn draw_locales(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let title = Span::styled(
        "Locales",
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
    );

    let options = vec![
        (
            "Keyboard layout",
            app.current_keyboard_layout(),
            app.locales_focus_index == 0,
        ),
        (
            "Locale language",
            app.current_locale_language(),
            app.locales_focus_index == 1,
        ),
        (
            "Locale encoding",
            app.current_locale_encoding(),
            app.locales_focus_index == 2,
        ),
    ];

    let mut lines: Vec<Line> = vec![Line::from(title), Line::from("")];
    for (label, value, is_focused_line) in options {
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
        let value_style = if is_active_line {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let line = Line::from(vec![
            Span::styled(format!("{bullet} "), bullet_style),
            Span::styled(format!("{label}: "), label_style),
            Span::styled(value, value_style),
        ]);
        lines.push(line);
    }

    // Continue button
    let continue_style =
        if app.locales_focus_index == 3 && matches!(app.focus, super::Focus::Content) {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("[ Continue ]", continue_style)));

    let title = match app.focus {
        super::Focus::Content => " Desicion Menu (focused) ",
        _ => " Desicion Menu ",
    };
    let content = Paragraph::new(lines)
        .block(Block::default().borders(Borders::ALL).title(title))
        .wrap(Wrap { trim: false });
    frame.render_widget(content, area);
}

#[cfg(test)]
mod tests {
    use super::parse_locale_gen;

    #[test]
    fn locale_gen_parser_skips_the_file_description() {
        let text = "# Configuration file for locale-gen\n#\n# Each line is of the form:\n#\n\
                    #     <locale> <charset>\n#\n#  where <locale> is one of the locales\n\
                    #  The locale-gen command will generate all the locales,\n\
                    #  placing them in /usr/lib/locale.\n\
                    #aa_DJ.UTF-8 UTF-8  \n#aa_DJ ISO-8859-1  \nde_DE.UTF-8 UTF-8\n\
                    #sr_RS@latin UTF-8  \n#C.UTF-8 UTF-8\n#ja_JP.EUC-JP EUC-JP  \n";
        let (languages, charsets) = parse_locale_gen(text);
        assert_eq!(
            languages,
            [
                "C.UTF-8",
                "aa_DJ",
                "aa_DJ.UTF-8",
                "de_DE.UTF-8",
                "ja_JP.EUC-JP",
                "sr_RS@latin"
            ]
        );
        assert_eq!(charsets["aa_DJ"], "ISO-8859-1");
        assert_eq!(charsets["ja_JP.EUC-JP"], "EUC-JP");
    }

    #[test]
    fn locale_gen_parser_reads_the_host_file_without_description_words() {
        let Ok(text) = std::fs::read_to_string("/etc/locale.gen") else {
            return;
        };
        let (languages, _) = parse_locale_gen(&text);
        for word in [
            "Configuration",
            "Each",
            "where",
            "The",
            "A",
            "placing",
            "and",
            "lists",
        ] {
            assert!(
                !languages.iter().any(|l| l == word),
                "{word} parsed as a locale"
            );
        }
    }
}
