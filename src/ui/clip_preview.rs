use std::fs;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};

use crate::system::clipboard::{format_bytes, ClipFileEntry, ClipboardContent};
use crate::ui::text_input::{pad_text, truncate_text};
use crate::ui::{ACCENT, AMBER, BG_MODAL, CYAN, INK, MUTED};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipPreviewOutcome {
    Stay,
    Cancel,
    SaveAndInsertImage { bytes: Vec<u8>, ext: String },
    NativeCtrlV,
    InsertPaths(Vec<PathBuf>),
}

pub enum ClipPreviewKind {
    Image {
        bytes: Vec<u8>,
        ext: String,
        label: String,
        width: u32,
        height: u32,
        protocol: StatefulProtocol,
    },
    Files {
        entries: Vec<ClipFileEntry>,
        first_image: Option<(String, u32, u32, StatefulProtocol)>,
    },
    Empty {
        detected_mimes: Vec<String>,
    },
}

pub struct ClipPreviewState {
    pub kind: ClipPreviewKind,
    pub protocol_label: String,
}

fn format_protocol_label(picker: &Picker) -> String {
    match picker.protocol_type() {
        ProtocolType::Kitty => {
            if picker.tmux_detected() {
                "Kitty+tmux".to_string()
            } else {
                "Kitty".to_string()
            }
        }
        ProtocolType::Sixel => "Sixel".to_string(),
        ProtocolType::Iterm2 => "iTerm2".to_string(),
        ProtocolType::Halfblocks => "Halfblocks".to_string(),
    }
}

impl ClipPreviewState {
    pub fn from_content(content: ClipboardContent, picker: &Picker) -> Self {
        let protocol_label = format_protocol_label(picker);
        let kind = match content {
            ClipboardContent::Image { bytes, ext, label } => {
                match image::load_from_memory(&bytes) {
                    Ok(dyn_img) => {
                        let width = dyn_img.width();
                        let height = dyn_img.height();
                        let protocol = picker.new_resize_protocol(dyn_img);
                        ClipPreviewKind::Image {
                            bytes,
                            ext,
                            label,
                            width,
                            height,
                            protocol,
                        }
                    }
                    Err(err) => ClipPreviewKind::Empty {
                        detected_mimes: vec![format!("Decode error ({label}): {err}")],
                    },
                }
            }
            ClipboardContent::Files { entries } => {
                let first_image = entries
                    .iter()
                    .find(|e| e.is_image && e.path.is_file())
                    .and_then(|e| {
                        let raw = fs::read(&e.path).ok()?;
                        let dyn_img = image::load_from_memory(&raw).ok()?;
                        let w = dyn_img.width();
                        let h = dyn_img.height();
                        let name = e
                            .path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("image")
                            .to_string();
                        Some((name, w, h, picker.new_resize_protocol(dyn_img)))
                    });
                ClipPreviewKind::Files {
                    entries,
                    first_image,
                }
            }
            ClipboardContent::Empty { detected_mimes } => ClipPreviewKind::Empty { detected_mimes },
        };
        Self {
            kind,
            protocol_label,
        }
    }

    pub fn handle_key(&self, key: KeyEvent) -> ClipPreviewOutcome {
        let ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C'));

        match &self.kind {
            ClipPreviewKind::Image { bytes, ext, .. } => {
                if ctrl_c || matches!(key.code, KeyCode::Esc | KeyCode::Char('q' | 'Q')) {
                    return ClipPreviewOutcome::Cancel;
                }
                match key.code {
                    KeyCode::Enter => ClipPreviewOutcome::SaveAndInsertImage {
                        bytes: bytes.clone(),
                        ext: ext.clone(),
                    },
                    KeyCode::Char('c' | 'C') => ClipPreviewOutcome::NativeCtrlV,
                    _ => ClipPreviewOutcome::Stay,
                }
            }
            ClipPreviewKind::Files { entries, .. } => {
                if ctrl_c || matches!(key.code, KeyCode::Esc | KeyCode::Char('q' | 'Q')) {
                    return ClipPreviewOutcome::Cancel;
                }
                match key.code {
                    KeyCode::Enter => ClipPreviewOutcome::InsertPaths(
                        entries.iter().map(|e| e.path.clone()).collect(),
                    ),
                    _ => ClipPreviewOutcome::Stay,
                }
            }
            ClipPreviewKind::Empty { .. } => ClipPreviewOutcome::Cancel,
        }
    }
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    }
}

pub fn render(frame: &mut Frame, area: Rect, preview: &mut ClipPreviewState) {
    if area.width < 24 || area.height < 8 {
        return;
    }

    let proto = preview.protocol_label.clone();

    match &mut preview.kind {
        ClipPreviewKind::Image {
            bytes,
            label,
            width,
            height,
            protocol,
            ..
        } => {
            let max_w = area.width.saturating_sub(2).max(24);
            let max_h = area.height.saturating_sub(2).max(8);
            let popup_w = ((area.width as usize * 78) / 100)
                .max(40)
                .min(max_w as usize) as u16;
            let popup_h = ((area.height as usize * 80) / 100)
                .max(12)
                .min(max_h as usize) as u16;
            let popup = centered_rect(area, popup_w, popup_h);

            frame.render_widget(Clear, popup);
            let title = format!(
                " ✦ Clipboard Image · {label} · {width}×{height} · {} [{proto}] ",
                format_bytes(bytes.len() as u64)
            );
            let block = Block::bordered()
                .border_type(BorderType::Rounded)
                .title(truncate_text(
                    &title,
                    popup.width.saturating_sub(2) as usize,
                ))
                .border_style(Style::default().fg(ACCENT))
                .style(Style::default().bg(BG_MODAL));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            if inner.height < 2 || inner.width < 4 {
                return;
            }
            let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);

            frame.render_stateful_widget(
                StatefulImage::new().resize(Resize::Fit(None)),
                chunks[0],
                protocol,
            );

            let footer = Line::from(vec![
                Span::styled(" [Enter] ", Style::default().fg(CYAN).bg(BG_MODAL)),
                Span::styled(
                    "Save & insert path   ",
                    Style::default().fg(INK).bg(BG_MODAL),
                ),
                Span::styled("[c] ", Style::default().fg(AMBER).bg(BG_MODAL)),
                Span::styled("Native Ctrl+V   ", Style::default().fg(INK).bg(BG_MODAL)),
                Span::styled("[q/Esc] Cancel", Style::default().fg(MUTED).bg(BG_MODAL)),
            ]);
            frame.render_widget(
                Paragraph::new(footer).style(Style::default().bg(BG_MODAL)),
                chunks[1],
            );
        }
        ClipPreviewKind::Files {
            entries,
            first_image,
        } => {
            let has_img = first_image.is_some();
            let max_w = area.width.saturating_sub(2).max(24);
            let max_h = area.height.saturating_sub(2).max(8);
            let popup_w = ((area.width as usize * 76) / 100)
                .max(44)
                .min(max_w as usize) as u16;
            let desired_h = if has_img {
                ((area.height as usize * 80) / 100).max(14)
            } else {
                entries.len().clamp(2, 12) + 6
            };
            let popup_h = desired_h.min(max_h as usize) as u16;
            let popup = centered_rect(area, popup_w, popup_h);

            frame.render_widget(Clear, popup);
            let title = format!(" ✦ Clipboard Files ({}) ", entries.len());
            let block = Block::bordered()
                .border_type(BorderType::Rounded)
                .title(truncate_text(
                    &title,
                    popup.width.saturating_sub(2) as usize,
                ))
                .border_style(Style::default().fg(ACCENT))
                .style(Style::default().bg(BG_MODAL));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            if inner.height < 3 || inner.width < 6 {
                return;
            }

            let inner_w = inner.width as usize;
            let list_cap = if has_img {
                ((inner.height as usize) / 2).clamp(2, 7)
            } else {
                inner.height.saturating_sub(2) as usize
            };
            let max_items = if entries.len() > list_cap && list_cap >= 2 {
                list_cap - 1
            } else {
                entries.len().min(list_cap)
            };

            let mut list_lines: Vec<Line<'static>> = entries
                .iter()
                .take(max_items)
                .enumerate()
                .map(|(idx, entry)| {
                    let row = format!(
                        " {}. {} ({})",
                        idx + 1,
                        entry.path.display(),
                        entry.size_label
                    );
                    Line::from(Span::styled(
                        pad_text(&row, inner_w),
                        Style::default().fg(INK).bg(BG_MODAL),
                    ))
                })
                .collect();
            if entries.len() > max_items {
                let more = format!("   ... and {} more", entries.len() - max_items);
                list_lines.push(Line::from(Span::styled(
                    pad_text(&more, inner_w),
                    Style::default().fg(MUTED).bg(BG_MODAL),
                )));
            }

            let list_h = list_lines
                .len()
                .min(inner.height.saturating_sub(1) as usize) as u16;
            let chunks = Layout::vertical([
                Constraint::Length(list_h),
                Constraint::Min(0),
                Constraint::Length(1),
            ])
            .split(inner);

            frame.render_widget(Paragraph::new(list_lines), chunks[0]);

            if let Some((name, img_w, img_h, protocol)) = first_image {
                if chunks[1].height >= 4 {
                    let img_chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(3)])
                        .split(chunks[1]);
                    let cap = format!(" Preview: {name} ({img_w}×{img_h}) [{proto}]");
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            pad_text(&cap, inner_w),
                            Style::default().fg(CYAN).bg(BG_MODAL),
                        ))),
                        img_chunks[0],
                    );
                    frame.render_stateful_widget(
                        StatefulImage::new().resize(Resize::Fit(None)),
                        img_chunks[1],
                        protocol,
                    );
                }
            }

            let footer = Line::from(vec![
                Span::styled(" [Enter] ", Style::default().fg(CYAN).bg(BG_MODAL)),
                Span::styled(
                    "Insert path(s) into agy   ",
                    Style::default().fg(INK).bg(BG_MODAL),
                ),
                Span::styled("[q/Esc] Cancel", Style::default().fg(MUTED).bg(BG_MODAL)),
            ]);
            frame.render_widget(
                Paragraph::new(footer).style(Style::default().bg(BG_MODAL)),
                chunks[2],
            );
        }
        ClipPreviewKind::Empty { detected_mimes } => {
            let max_w = area.width.saturating_sub(2).max(24);
            let popup = centered_rect(area, 58.min(max_w), 7.min(area.height));

            frame.render_widget(Clear, popup);
            let block = Block::bordered()
                .border_type(BorderType::Rounded)
                .title(" ✦ Clipboard Preview ")
                .border_style(Style::default().fg(ACCENT))
                .style(Style::default().bg(BG_MODAL));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let inner_w = inner.width as usize;
            let mime_summary = if detected_mimes.is_empty() {
                "(empty)".to_string()
            } else {
                detected_mimes
                    .iter()
                    .take(8)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            };

            let lines = vec![
                Line::from(Span::styled(
                    pad_text(
                        " Clipboard does not contain an image or file paths",
                        inner_w,
                    ),
                    Style::default()
                        .fg(AMBER)
                        .bg(BG_MODAL)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    pad_text(&format!(" Detected types: {mime_summary}"), inner_w),
                    Style::default().fg(MUTED).bg(BG_MODAL),
                )),
                Line::from(Span::styled(
                    pad_text("", inner_w),
                    Style::default().bg(BG_MODAL),
                )),
                Line::from(Span::styled(
                    pad_text(" Press any key to close…", inner_w),
                    Style::default().fg(MUTED).bg(BG_MODAL),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbaImage};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::io::Cursor;
    use tempfile::TempDir;

    fn sample_png_bytes() -> Vec<u8> {
        let img = RgbaImage::from_pixel(4, 4, image::Rgba([255, 80, 40, 255]));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    fn buf_text(buf: &ratatui::buffer::Buffer) -> String {
        let area = buf.area;
        let mut out = String::new();
        for y in 0..area.height {
            for x in 0..area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_image_files_and_empty_preview_modals_on_halfblocks_picker() {
        let picker = Picker::halfblocks();
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();

        // 1. Image preview + key outcomes
        let png = sample_png_bytes();
        let mut img_state = ClipPreviewState::from_content(
            ClipboardContent::Image {
                bytes: png.clone(),
                ext: "png".into(),
                label: "PNG".into(),
            },
            &picker,
        );
        assert!(matches!(
            img_state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            ClipPreviewOutcome::SaveAndInsertImage { .. }
        ));
        assert_eq!(
            img_state.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE)),
            ClipPreviewOutcome::NativeCtrlV
        );
        assert_eq!(
            img_state.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            ClipPreviewOutcome::Cancel
        );

        terminal
            .draw(|f| render(f, f.area(), &mut img_state))
            .unwrap();
        let img_txt = buf_text(terminal.backend().buffer());
        assert!(img_txt.contains("Clipboard Image"));
        assert!(img_txt.contains("4×4"));
        assert!(img_txt.contains("Save & insert path"));

        // 2. Files preview (kèm 1 ảnh thật trên đĩa)
        let tmp = TempDir::new().unwrap();
        let img_path = tmp.path().join("shot.png");
        fs::write(&img_path, &png).unwrap();
        let txt_path = tmp.path().join("notes.md");
        fs::write(&txt_path, b"hello").unwrap();

        let mut files_state = ClipPreviewState::from_content(
            ClipboardContent::Files {
                entries: vec![
                    ClipFileEntry {
                        path: img_path.clone(),
                        size_label: "99 B".into(),
                        is_image: true,
                    },
                    ClipFileEntry {
                        path: txt_path.clone(),
                        size_label: "5 B".into(),
                        is_image: false,
                    },
                ],
            },
            &picker,
        );
        assert_eq!(
            files_state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            ClipPreviewOutcome::InsertPaths(vec![img_path, txt_path])
        );
        terminal
            .draw(|f| render(f, f.area(), &mut files_state))
            .unwrap();
        let files_txt = buf_text(terminal.backend().buffer());
        assert!(files_txt.contains("Clipboard Files (2)"));
        assert!(files_txt.contains("notes.md"));
        assert!(files_txt.contains("Preview: shot.png"));

        // 3. Empty clipboard state
        let mut empty_state = ClipPreviewState::from_content(
            ClipboardContent::Empty {
                detected_mimes: vec!["text/plain".into()],
            },
            &picker,
        );
        assert_eq!(
            empty_state.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE)),
            ClipPreviewOutcome::Cancel
        );
        terminal
            .draw(|f| render(f, f.area(), &mut empty_state))
            .unwrap();
        let empty_txt = buf_text(terminal.backend().buffer());
        assert!(empty_txt.contains("does not contain an image or file paths"));
        assert!(empty_txt.contains("text/plain"));
    }
}
