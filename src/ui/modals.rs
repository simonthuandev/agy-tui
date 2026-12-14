use std::path::PathBuf;

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;

use crate::data::conversations::ConversationItem;
use crate::ui::text_input::{display_width, pad_text, TextInput};
use crate::ui::{ACCENT, AMBER, BG_MODAL, BG_SEL, CYAN, INK, MUTED, RED};

#[derive(Debug, Clone)]
pub enum ModalState {
    ImportConfirm {
        item: ConversationItem,
    },
    Rename {
        item: ConversationItem,
        input: TextInput,
        error: Option<String>,
    },
    DeleteConfirm {
        item: ConversationItem,
        busy: bool,
    },
    NewChat {
        current_dir: Option<PathBuf>,
        current_name: String,
        picking: bool,
    },
    NewChatPath {
        input: TextInput,
        error: Option<String>,
    },
}

fn input_field_line(input: &TextInput, inner_w: usize) -> Line<'static> {
    let field_w = inner_w.saturating_sub(2).max(4);
    let (before, at, after) = input.viewport_parts(field_w);
    let used = display_width(&before) + display_width(&at) + display_width(&after);
    let tail_pad = field_w.saturating_sub(used);

    let bg_field = Style::default().fg(CYAN).bg(BG_SEL);
    Line::from(vec![
        Span::styled(" ", Style::default().bg(BG_MODAL)),
        Span::styled(before, bg_field),
        Span::styled(at, bg_field.add_modifier(Modifier::REVERSED)),
        Span::styled(after, bg_field),
        Span::styled(" ".repeat(tail_pad), bg_field),
        Span::styled(" ", Style::default().bg(BG_MODAL)),
    ])
}

/// Vẽ popup modal căn giữa trong `host_area` (tự nới sang `frame.area()` nếu `host_area` quá hẹp).
pub fn render(frame: &mut Frame, host_area: Rect, modal: &ModalState) {
    let target_area = if host_area.width < 30 {
        frame.area()
    } else {
        host_area
    };

    let (title, desired_h): (&str, u16) = match modal {
        ModalState::ImportConfirm { .. } => (" Import Desktop Chat ", 5),
        ModalState::Rename { .. } => (" Rename Chat ", 4),
        ModalState::DeleteConfirm { .. } => (" Delete Chat ", 5),
        ModalState::NewChat { picking: true, .. } => (" New Conversation ", 3),
        ModalState::NewChat { picking: false, .. } => (" New Conversation ", 7),
        ModalState::NewChatPath { .. } => (" Project Folder Path ", 4),
    };

    let w = target_area
        .width
        .saturating_sub(2)
        .clamp(22, 46)
        .min(target_area.width);
    let h = desired_h.min(target_area.height);
    if w < 18 || h < 3 {
        return;
    }

    let popup = Rect {
        x: target_area.x + target_area.width.saturating_sub(w) / 2,
        y: target_area.y + target_area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    };

    frame.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(BG_MODAL));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let inner_w = inner.width as usize;
    let lines: Vec<Line<'static>> = match modal {
        ModalState::ImportConfirm { item } => vec![
            Line::from(Span::styled(
                pad_text(&format!(" {}", item.title), inner_w),
                Style::default()
                    .fg(INK)
                    .bg(BG_MODAL)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                pad_text(" Clones to CLI (Desktop safe)", inner_w),
                Style::default().fg(MUTED).bg(BG_MODAL),
            )),
            Line::from(Span::styled(
                pad_text(" [y] Import   [n] Cancel", inner_w),
                Style::default().fg(CYAN).bg(BG_MODAL),
            )),
        ],
        ModalState::Rename { input, error, .. } => {
            let (hint, hint_color) = match error {
                Some(err) => (format!(" {err}"), RED),
                None => (" [⏎] Save   [Esc] Cancel".to_string(), MUTED),
            };
            vec![
                input_field_line(input, inner_w),
                Line::from(Span::styled(
                    pad_text(&hint, inner_w),
                    Style::default().fg(hint_color).bg(BG_MODAL),
                )),
            ]
        }
        ModalState::DeleteConfirm { item, busy } => {
            let (footer, footer_color) = if *busy {
                (" Deleting…", CYAN)
            } else {
                (" [y] Delete   [n] Cancel", AMBER)
            };
            vec![
                Line::from(Span::styled(
                    pad_text(&format!(" {}", item.title), inner_w),
                    Style::default()
                        .fg(INK)
                        .bg(BG_MODAL)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    pad_text(" Delete CLI conversation?", inner_w),
                    Style::default().fg(RED).bg(BG_MODAL),
                )),
                Line::from(Span::styled(
                    pad_text(footer, inner_w),
                    Style::default().fg(footer_color).bg(BG_MODAL),
                )),
            ]
        }
        ModalState::NewChat {
            current_dir,
            current_name,
            picking,
        } => {
            if *picking {
                vec![Line::from(Span::styled(
                    pad_text(" Opening folder picker…", inner_w),
                    Style::default().fg(CYAN).bg(BG_MODAL),
                ))]
            } else {
                let current_label = if current_dir.is_some() {
                    format!(" [1] Current: {current_name}")
                } else {
                    " [1] No Project".to_string()
                };
                vec![
                    Line::from(Span::styled(
                        pad_text(&current_label, inner_w),
                        Style::default().fg(INK).bg(BG_MODAL),
                    )),
                    Line::from(Span::styled(
                        pad_text(" [2] No Project", inner_w),
                        Style::default().fg(INK).bg(BG_MODAL),
                    )),
                    Line::from(Span::styled(
                        pad_text(" [3] Pick folder… (GUI)", inner_w),
                        Style::default().fg(CYAN).bg(BG_MODAL),
                    )),
                    Line::from(Span::styled(
                        pad_text(" [4] Type path…", inner_w),
                        Style::default().fg(INK).bg(BG_MODAL),
                    )),
                    Line::from(Span::styled(
                        pad_text(" [Esc] Cancel", inner_w),
                        Style::default().fg(MUTED).bg(BG_MODAL),
                    )),
                ]
            }
        }
        ModalState::NewChatPath { input, error } => {
            let (hint, hint_color) = match error {
                Some(err) => (format!(" {err}"), RED),
                None => (" [⏎] Open   [Esc] Cancel".to_string(), MUTED),
            };
            vec![
                input_field_line(input, inner_w),
                Line::from(Span::styled(
                    pad_text(&hint, inner_w),
                    Style::default().fg(hint_color).bg(BG_MODAL),
                )),
            ]
        }
    };

    frame.render_widget(Paragraph::new(lines), inner);
}
