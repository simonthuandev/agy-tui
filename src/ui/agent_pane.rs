use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding, Paragraph};
use ratatui::Frame;

use crate::app::App;
use crate::keymap::Focus;
use crate::ui::text_input::{pad_text, truncate_text};
use crate::ui::{ACCENT, AMBER, BORDER_DIM, CYAN, GREEN, INK, MUTED};

const PANE_PADDING: Padding = Padding::horizontal(1);

const SHORTCUTS: &[(&str, &str)] = &[
    ("Enter", "Open chat / Import [D] from Desktop"),
    ("a", "New chat (Project / No Project / Folder)"),
    ("r / d / e", "Rename / Delete / Export (.md) chat"),
    ("Alt+v", "Scroll & copy mode (j/k, /, v+y)"),
    ("Alt+i", "Vim prompt composer (Ctrl+s / Alt+⏎)"),
    ("Alt+s", "Toggle [CLI] vs [All] conversations"),
    ("Alt+e", "Pick 1+ files/images to insert into agy"),
    ("Alt+p", "Preview clipboard image/files"),
    ("Alt+h/l", "Switch focus (or Alt+← / Alt+→)"),
    ("Alt+x", "Close active chat (back to Welcome)"),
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

/// Vẽ khung bên phải: Copy Mode (nếu đang bật), PTY `agy` live, hoặc màn hình Welcome.
pub fn render(frame: &mut Frame, area: Rect, app: &mut App) {
    if app.copy_mode.is_some() {
        let preview_inner_h = area
            .height
            .saturating_sub(2 + PANE_PADDING.top + PANE_PADDING.bottom);
        let (off, max_off) = if let Some(ref mut cm) = app.copy_mode {
            cm.sync_viewport(preview_inner_h);
            cm.scroll_offset_from_bottom()
        } else {
            (0, 0)
        };

        let border_color = if app.focus == Focus::Agent {
            Color::Yellow
        } else {
            BORDER_DIM
        };
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .padding(PANE_PADDING)
            .border_style(Style::default().fg(border_color))
            .title_top(Line::from(Span::styled(
                " COPY MODE · v/V/^v select · / search · y copy · q exit ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )))
            .title_top(
                Line::from(Span::styled(
                    format!(" [{off}/{max_off}] "),
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ))
                .right_aligned(),
            );

        let inner = block.inner(area);
        app.layout.agent_inner = inner;
        frame.render_widget(block, area);

        if inner.width >= 4 && inner.height >= 2 {
            if let Some(ref mut cm) = app.copy_mode {
                cm.render(frame, inner);
            }
        }
        return;
    }

    let border_color = if app.focus == Focus::Agent {
        GREEN
    } else {
        BORDER_DIM
    };
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .padding(PANE_PADDING)
        .border_style(Style::default().fg(border_color));

    let scrollback_lines = app
        .pty_session
        .as_ref()
        .and_then(|s| s.terminal().lock().ok().map(|vt| vt.scrollback()))
        .unwrap_or(0);

    if scrollback_lines > 0 {
        block = block.title(Line::from(Span::styled(
            format!(" Scrollback +{scrollback_lines} lines · type to snap back "),
            Style::default().fg(AMBER),
        )));
    } else if app.importing_desktop_id.is_some() {
        block = block.title(Line::from(Span::styled(
            " Importing from Desktop… ",
            Style::default().fg(CYAN),
        )));
    }
    if !app.composer_open && app.pty_session.is_some() && !app.composer.is_empty() {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" Draft ({}L) · Alt+i ", app.composer.line_count()),
                Style::default().fg(CYAN),
            ))
            .right_aligned(),
        );
    }

    let inner = block.inner(area);
    app.layout.agent_inner = inner;
    app.layout.composer_area = Rect::default();
    frame.render_widget(block, area);

    if inner.width < 4 || inner.height < 3 {
        return;
    }

    if let Some(ref mut session) = app.pty_session {
        session.resize(inner.height, inner.width);

        let mut cursor_info = None;
        if let Ok(vt) = session.terminal().lock() {
            vt.render_to_buffer(inner, frame.buffer_mut());
            if vt.scrollback() == 0 && !vt.hide_cursor() {
                cursor_info = Some(vt.cursor_position());
            }
        }

        let focused =
            app.focus == Focus::Agent && app.modal.is_none() && app.clip_preview.is_none();
        if app.composer_open {
            let max_h = ((inner.height as usize * 42) / 100)
                .clamp(5, 16)
                .min(inner.height as usize) as u16;
            let h = app.composer.desired_height(inner.width, max_h);
            let comp_rect = Rect {
                x: inner.x,
                y: inner.y + inner.height.saturating_sub(h),
                width: inner.width,
                height: h,
            };
            app.layout.composer_area = comp_rect;
            if let Some((cx, cy)) = app.composer.render(frame, comp_rect, focused) {
                if focused {
                    frame.set_cursor_position((cx, cy));
                }
            }
        } else if focused {
            if let Some((cur_r, cur_c)) = cursor_info {
                let cx = inner.x + cur_c.min(inner.width.saturating_sub(1));
                let cy = inner.y + cur_r.min(inner.height.saturating_sub(1));
                frame.set_cursor_position((cx, cy));
            }
        }
    } else {
        render_welcome(frame, inner);
    }
}
