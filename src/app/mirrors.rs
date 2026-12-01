use std::process::Command;

use super::{AppState, CustomRepo, PopupKind, RepoSignOption, RepoSignature, Screen};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

#[derive(Debug)]
pub enum MirrorsLoadError {
    ListCountries,
}

impl std::fmt::Display for MirrorsLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MirrorsLoadError::ListCountries => write!(f, "failed to list countries via reflector"),
        }
    }
}

impl std::error::Error for MirrorsLoadError {}

/// The country rows of `reflector --list-countries` (`Germany   DE   120`), sorted. The
/// output starts with a `Country Code Count` header and a dashed rule, which are not rows.
pub(crate) fn parse_country_rows(text: &str) -> Vec<String> {
    let mut rows: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.split_whitespace()
                .last()
                .is_some_and(|count| count.parse::<u32>().is_ok())
        })
        .map(str::to_string)
        .collect();
    rows.sort();
    rows
}

impl AppState {
    pub fn load_mirrors_options(&mut self) -> Result<(), MirrorsLoadError> {
        if self.mirrors_loaded {
            return Ok(());
        }
        if let Ok(output) = Command::new("reflector").arg("--list-countries").output()
            && output.status.success()
        {
            self.mirrors_regions_options =
                parse_country_rows(&String::from_utf8_lossy(&output.stdout));
        }

        // Fallback small list when reflector is unavailable (Windows/dry-run)
        if (cfg!(windows) || self.dry_run) && self.mirrors_regions_options.is_empty() {
            self.mirrors_regions_options = vec![
                "United States          US   186".into(),
                "Germany                DE   120".into(),
                "France                 FR    80".into(),
                "United Kingdom         GB    75".into(),
            ];
        }

        // A failed discovery is not cached: the next attempt (opening Regions) retries it.
        if self.mirrors_regions_options.is_empty() {
            return Err(MirrorsLoadError::ListCountries);
        }
        self.mirrors_loaded = true;
        Ok(())
    }

    pub fn open_mirrors_regions_popup(&mut self) {
        if self.current_screen() != Screen::MirrorsRepos || self.focus != super::Focus::Content {
            return;
        }
        if self.load_mirrors_options().is_err() {
            self.open_info_popup(
                "Could not list mirror countries: `reflector --list-countries` failed. \
                 Check the network and open Regions again, or add a custom server instead."
                    .into(),
            );
            return;
        }
        self.popup_kind = Some(PopupKind::MirrorsRegions);
        self.popup_items = self.mirrors_regions_options.clone();
        self.popup_search_query.clear();
        self.popup_in_search = false;
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = 0;
        self.popup_open = true;
    }

    pub fn open_optional_repos_popup(&mut self) {
        if self.current_screen() != Screen::MirrorsRepos || self.focus != super::Focus::Content {
            return;
        }
        self.popup_kind = Some(PopupKind::OptionalRepos);
        self.popup_items = crate::core::repos::OptionalRepo::ALL
            .iter()
            .map(|r| r.name().to_string())
            .collect();
        self.popup_search_query.clear();
        self.popup_in_search = false;
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = 0;
        self.popup_open = true;
    }

    pub fn open_mirrors_custom_server_input(&mut self) {
        if self.current_screen() != Screen::MirrorsRepos || self.focus != super::Focus::Content {
            return;
        }
        self.custom_input_buffer.clear();
        self.show_custom_repo_text(PopupKind::MirrorsCustomServerInput);
    }

    pub fn open_mirrors_custom_repo_flow(&mut self) {
        if self.current_screen() != Screen::MirrorsRepos || self.focus != super::Focus::Content {
            return;
        }
        self.draft_repo_name.clear();
        self.draft_repo_url.clear();
        self.draft_repo_sig_index = 2;
        self.custom_input_buffer.clear();
        self.show_custom_repo_text(PopupKind::MirrorsCustomRepoName);
    }

    /// Shows one of the custom repository text fields, keeping what the field holds.
    pub fn show_custom_repo_text(&mut self, kind: PopupKind) {
        self.popup_kind = Some(kind);
        self.popup_items.clear();
        self.popup_visible_indices.clear();
        self.popup_selected_visible = 0;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    pub fn open_mirrors_custom_repo_url(&mut self) {
        self.custom_input_buffer.clear();
        self.show_custom_repo_text(PopupKind::MirrorsCustomRepoUrl);
    }

    pub fn open_mirrors_custom_repo_key(&mut self) {
        self.custom_input_buffer.clear();
        self.show_custom_repo_text(PopupKind::MirrorsCustomRepoKey);
    }

    pub fn open_mirrors_custom_repo_sig(&mut self) {
        self.popup_kind = Some(PopupKind::MirrorsCustomRepoSig);
        self.popup_items = vec!["Never".into(), "Optional".into(), "Required".into()];
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = self
            .draft_repo_sig_index
            .min(self.popup_items.len().saturating_sub(1));
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    pub fn open_mirrors_custom_repo_signopt(&mut self) {
        self.popup_kind = Some(PopupKind::MirrorsCustomRepoSignOpt);
        self.popup_items = vec!["TrustedOnly".into(), "TrustAll".into()];
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = self
            .draft_repo_signopt_index
            .min(self.popup_items.len().saturating_sub(1));
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    /// Adds the drafted repository. `key_fingerprint` is the normalised fingerprint, required
    /// unless the signature level is Never (the popups only finish there with one).
    pub fn finalize_custom_repo(&mut self, key_fingerprint: Option<String>) {
        let sig = match self.draft_repo_sig_index {
            0 => RepoSignature::Never,
            1 => RepoSignature::Optional,
            _ => RepoSignature::Required,
        };
        let sign_option = if self.draft_repo_sig_index == 0 {
            None
        } else {
            Some(match self.draft_repo_signopt_index {
                0 => RepoSignOption::TrustedOnly,
                _ => RepoSignOption::TrustAll,
            })
        };
        self.custom_repos.push(CustomRepo {
            name: self.draft_repo_name.clone(),
            url: self.draft_repo_url.clone(),
            signature: sig,
            sign_option,
            key_fingerprint: if sig == RepoSignature::Never {
                None
            } else {
                key_fingerprint
            },
        });
        self.mirrors_custom_repo_index = self.custom_repos.len() - 1;
        self.custom_input_buffer.clear();
        self.close_popup();
    }

    /// Removes the highlighted custom repository (Del/Backspace on "Add custom repository"),
    /// so one that fails the install gate can be removed and added again correctly.
    pub fn remove_selected_custom_repo(&mut self) {
        // The highlight can be stale (state built elsewhere); the drawn row is the clamped one.
        self.mirrors_custom_repo_index = self
            .mirrors_custom_repo_index
            .min(self.custom_repos.len().saturating_sub(1));
        if self.mirrors_custom_repo_index < self.custom_repos.len() {
            self.custom_repos.remove(self.mirrors_custom_repo_index);
        }
        self.mirrors_custom_repo_index = self
            .mirrors_custom_repo_index
            .min(self.custom_repos.len().saturating_sub(1));
    }

    /// Moves the custom repository highlight (Left/Right on "Add custom repository").
    pub fn cycle_custom_repo_selection(&mut self, next: bool) {
        let n = self.custom_repos.len();
        if n == 0 {
            return;
        }
        self.mirrors_custom_repo_index = self.mirrors_custom_repo_index.min(n - 1);
        self.mirrors_custom_repo_index = if next {
            (self.mirrors_custom_repo_index + 1) % n
        } else {
            (self.mirrors_custom_repo_index + n - 1) % n
        };
    }
}

pub fn draw_mirrors_repos(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let title = Span::styled(
        "Mirrors and Repositories",
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
    );

    let options = vec![
        ("Select Regions", app.mirrors_focus_index == 0),
        ("Add custom servers", app.mirrors_focus_index == 1),
        ("Optional repositories", app.mirrors_focus_index == 2),
        ("Add custom repository", app.mirrors_focus_index == 3),
    ];

    let mut lines: Vec<Line> = vec![Line::from(title), Line::from("")];
    for (label, is_focused_line) in options {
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
        let mut text = label.to_string();
        if label == "Optional repositories" {
            let selected = app.optional_repo_names();
            if !selected.is_empty() {
                text.push_str(&format!("  ({})", selected.join(", ")));
            }
            if app.aur_selected() {
                let helper = match app.aur_helper_index {
                    Some(0) => "yay",
                    Some(1) => "paru",
                    _ => "choose helper",
                };
                text.push_str(&format!(" — AUR: {helper}"));
            }
        }
        let line = Line::from(vec![
            Span::styled(format!("{bullet} "), bullet_style),
            Span::styled(text, label_style),
        ]);
        lines.push(line);
    }

    let disabled = app.disabled_live_sections();
    if !disabled.is_empty() {
        lines.push(Line::from(Span::styled(
            format!(
                "  Disabled live repositories (the installed system would lack their mirrorlist and keys): {} — add one back as a custom repository",
                disabled.join(", ")
            ),
            Style::default().fg(Color::Yellow),
        )));
    }

    if !app.custom_repos.is_empty() {
        lines.push(Line::from(
            "  Custom repositories: ←/→ — highlight   Del/Backspace — remove (on \"Add custom repository\")",
        ));
        let index = app
            .mirrors_custom_repo_index
            .min(app.custom_repos.len() - 1);
        for (i, repo) in app.custom_repos.iter().enumerate() {
            let selected = i == index && app.mirrors_focus_index == 3;
            let style = if selected {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            lines.push(Line::from(Span::styled(
                format!(
                    "  {} [{}] {} — SigLevel {}",
                    // Not the ▶ focus marker: that one belongs to the menu rows above.
                    if selected { ">" } else { " " },
                    repo.name,
                    repo.url,
                    crate::core::repos::sig_level(repo.signature, repo.sign_option)
                ),
                style,
            )));
        }
    }

    let continue_style =
        if app.mirrors_focus_index == 4 && matches!(app.focus, super::Focus::Content) {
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

#[cfg(test)]
mod tests {
    #[test]
    fn a_stale_highlight_still_removes_and_moves() {
        let mut app = crate::app::AppState::new(true);
        for name in ["a", "b"] {
            app.custom_repos.push(crate::core::types::CustomRepo {
                name: name.into(),
                url: "https://repo.example.org/x".into(),
                signature: crate::core::types::RepoSignature::Never,
                sign_option: None,
                key_fingerprint: None,
            });
        }
        app.mirrors_custom_repo_index = 7;
        app.cycle_custom_repo_selection(false);
        assert_eq!(
            app.mirrors_custom_repo_index, 0,
            "from the clamped last row"
        );
        app.mirrors_custom_repo_index = 7;
        app.cycle_custom_repo_selection(true);
        assert_eq!(
            app.mirrors_custom_repo_index, 0,
            "wraps from the clamped last row"
        );
        app.mirrors_custom_repo_index = 7;
        app.remove_selected_custom_repo();
        assert_eq!(app.custom_repos.len(), 1);
        assert_eq!(app.custom_repos[0].name, "a", "the drawn (last) row goes");
    }

    #[test]
    fn country_rows_leave_out_the_header_and_rule() {
        let text = "Country              Code Count\n\
                    -------------------- ---- -----\n\
                    Germany                DE   120\n\
                    Bosnia and Herzegovina BA     2\n\n";
        assert_eq!(
            super::parse_country_rows(text),
            [
                "Bosnia and Herzegovina BA     2",
                "Germany                DE   120"
            ]
        );
    }
}
