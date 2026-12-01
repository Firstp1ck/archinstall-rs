use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};

use crate::app::AppState;

/// Whole-disk erase confirmation. The warning is a wrapped paragraph rather than a list row
/// so the full device path and partition count stay visible on an 80-column console.
pub fn draw(frame: &mut Frame, app: &mut AppState, popup_rect: Rect, title_text: &str) {
    frame.render_widget(ratatui::widgets::Clear, popup_rect);
    let popup_block = Block::default()
        .borders(Borders::ALL)
        .title(title_text)
        .border_style(Style::default().fg(Color::Red));
    let inner_area = popup_block.inner(popup_rect);
    frame.render_widget(popup_block, popup_rect);

    let option_rows = u16::try_from(app.popup_items.len()).unwrap_or(2);
    let inner = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(option_rows + 2),
        ])
        .split(inner_area);

    let body = Paragraph::new(app.wipe_confirm_message.as_str())
        .alignment(Alignment::Left)
        .wrap(Wrap { trim: true });
    frame.render_widget(body, inner[0]);

    let hint = Paragraph::new(Line::from(
        "Up/Down to choose, Enter to confirm, Esc to cancel",
    ))
    .alignment(Alignment::Center);
    frame.render_widget(hint, inner[1]);

    let items: Vec<ListItem> = app
        .popup_items
        .iter()
        .map(|s| ListItem::new(s.as_str()))
        .collect();
    let mut state = ratatui::widgets::ListState::default();
    state.select(Some(app.popup_selected_visible));
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(" Options "))
        .highlight_style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▶ ");
    frame.render_stateful_widget(list, inner[2], &mut state);
}
