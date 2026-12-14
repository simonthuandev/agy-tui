use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use ratatui::Frame;

use crate::app::App;
use crate::keymap::Focus;
use crate::ui::text_input::{pad_text, truncate_text};
use crate::ui::{ACCENT, BORDER_DIM, CYAN, GREEN, INK, MUTED};

const SHORTCUTS: &[(&str, &str)] = &[
    ("Enter", "Open chat / Import [D] from Desktop"),
    ("a", "New chat (Project / No Project / Folder)"),
    ("r / d / e", "Rename / Delete / Export (.md) chat"),
    ("Alt+v", "Scroll & copy mode (j/k, /, v+y)"),
    ("Alt+s", "Toggle [CLI] vs [All] conversations"),
    ("Alt+e", "Pick 1+ files/images to insert into agy"),
    ("Alt+p", "Preview clipboard image/files"),
    ("Ctrl+h/l", "Switch focus (or Ctrl+← / Ctrl+→)"),
    ("Alt+r", "Refresh conversations & Model Quotas"),
    ("q", "Quit agy-tui"),
];

fn render_welcome(frame: &mut Frame, inner: Rect) {
    let cols = inner.width as usize;
    let rows = inner.height as usize;

    let mut content_height: u16 = 2; // Title + Subtitle
    let show_box = rows >= 16 && cols >= 32;
    let box_rows = (SHORTCUTS.len() + 2) as u16;
    if show_box {
        content_height += 1 + box_rows;
    }

    let top_pad = inner.height.saturating_sub(content_height) / 2;
    let vchunks = Layout::vertical([
        Constraint::Length(top_pad),
        Constraint::Length(2),
        Constraint::Length(if show_box { 1 } else { 0 }),
        Constraint::Length(if show_box { box_rows } else { 0 }),
        Constraint::Min(0),
    ])
    .split(inner);

    let title = Paragraph::new(vec![
        Line::from(Span::styled(
            truncate_text("✦ Antigravity CLI", cols),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            truncate_text(
                "Select a chat on the left or press 'a' in Sidebar to start",
                cols,
            ),
            Style::default().fg(MUTED),
        )),
    ])
    .alignment(Alignment::Center);
    frame.render_widget(title, vchunks[1]);

    if show_box {
        let box_w = (cols.saturating_sub(4)).clamp(28, 58).min(cols) as u16;
        let left_pad = inner.width.saturating_sub(box_w) / 2;
        let hchunks = Layout::horizontal([
            Constraint::Length(left_pad),
            Constraint::Length(box_w),
            Constraint::Min(0),
        ])
        .split(vchunks[3]);

        let box_block = Block::bordered()
            .border_type(BorderType::Plain)
            .border_style(Style::default().fg(MUTED));
        let box_inner = box_block.inner(hchunks[1]);
        frame.render_widget(box_block, hchunks[1]);

        let inner_w = box_inner.width as usize;
        let key_w = (inner_w / 4).clamp(6, 10);
        let desc_w = inner_w.saturating_sub(key_w + 3);
        let rows_lines: Vec<Line<'static>> = SHORTCUTS
            .iter()
            .take(box_inner.height as usize)
            .map(|(k, d)| {
                Line::from(vec![
                    Span::raw(" "),
                    Span::styled(pad_text(k, key_w), Style::default().fg(CYAN)),
                    Span::raw(" "),
                    Span::styled(pad_text(d, desc_w), Style::default().fg(INK)),
                ])
            })
            .collect();
        frame.render_widget(Paragraph::new(rows_lines), box_inner);
    }
}

fn render_active_placeholder(frame: &mut Frame, inner: Rect, app: &App) {
    let active_id = app.active_conv_id.as_deref().unwrap_or("");
    let active_item = app
        .groups
        .iter()
        .flat_map(|g| g.conversations.iter())
        .find(|c| c.id == active_id);

    let title_str = active_item.map(|c| c.title.as_str()).unwrap_or(active_id);
    let project_str = active_item
        .and_then(|c| c.project_dir.as_ref())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| app.paths.no_project_dir.display().to_string());

    let cols = inner.width as usize;
    let block_h = 5u16.min(inner.height);
    let top_pad = inner.height.saturating_sub(block_h) / 2;
    let vchunks = Layout::vertical([
        Constraint::Length(top_pad),
        Constraint::Length(block_h),
        Constraint::Min(0),
    ])
    .split(inner);

    let p = Paragraph::new(vec![
        Line::from(Span::styled(
            truncate_text(title_str, cols),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            truncate_text(&format!("Workspace: {project_str}"), cols),
            Style::default().fg(INK),
        )),
        Line::from(Span::styled(
            truncate_text(&format!("Session ID: {active_id}"), cols),
            Style::default().fg(MUTED),
        )),
        Line::default(),
        Line::from(Span::styled(
            truncate_text(
                "Phase 3 will attach live `agy` PTY here · Press Ctrl+h to return to Sidebar",
                cols,
            ),
            Style::default().fg(CYAN),
        )),
    ])
    .alignment(Alignment::Center);
    frame.render_widget(p, vchunks[1]);
}

/// Vẽ khung bên phải (màn hình Welcome hoặc PTY `agy` từ Phase 3 trở đi).
pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let border_color = if app.focus == Focus::Agent {
        GREEN
    } else {
        BORDER_DIM
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 10 || inner.height < 6 {
        return;
    }

    if app.active_conv_id.is_some() {
        render_active_placeholder(frame, inner, app);
    } else {
        render_welcome(frame, inner);
    }
}
