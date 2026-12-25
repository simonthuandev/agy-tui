use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
use ratatui::Frame;
use unicode_segmentation::UnicodeSegmentation;

use crate::ui::text_input::{display_width, truncate_text};
use crate::ui::{BORDER_DIM, CYAN, GREEN, INK, MUTED};

const MAX_UNDO: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerMode {
    Insert,
    Normal,
    VisualChar,
    VisualLine,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerOutcome {
    Stay,
    Hide,
    Send { text: String, clear_after: bool },
    Yanked { text: String, lines: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingOp {
    None,
    G,
    D,
    DG,
    C,
    CG,
    Y,
    YG,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    lines: Vec<String>,
    cursor_line: usize,
    cursor_col: usize,
}

struct VisualRow<'a> {
    logical_line: usize,
    start_g: usize,
    text: &'a str,
    graphemes: Vec<(usize, &'a str, usize)>, // (grapheme_idx, sym, width)
}

fn grapheme_count(s: &str) -> usize {
    s.graphemes(true).count()
}

fn byte_at_grapheme(s: &str, g: usize) -> usize {
    if g == 0 {
        return 0;
    }
    s.grapheme_indices(true)
        .nth(g)
        .map(|(i, _)| i)
        .unwrap_or(s.len())
}

fn grapheme_class(g: &str) -> u8 {
    let ch = g.chars().next().unwrap_or(' ');
    if ch.is_whitespace() {
        0
    } else if ch.is_alphanumeric() || ch == '_' {
        1
    } else {
        2
    }
}

fn first_non_blank(s: &str) -> usize {
    s.graphemes(true)
        .position(|g| !g.chars().all(char::is_whitespace))
        .unwrap_or(0)
}

fn wrap_lines(lines: &[String], content_w: usize) -> Vec<VisualRow<'_>> {
    let width = content_w.max(1);
    let mut rows = Vec::new();
    for (line_idx, line) in lines.iter().enumerate() {
        if line.is_empty() {
            rows.push(VisualRow {
                logical_line: line_idx,
                start_g: 0,
                text: "",
                graphemes: Vec::new(),
            });
            continue;
        }
        let mut row_start_byte = 0usize;
        let mut row_start_g = 0usize;
        let mut row_w = 0usize;
        let mut row_g: Vec<(usize, &str, usize)> = Vec::new();

        for (g_idx, (b_idx, g)) in line.grapheme_indices(true).enumerate() {
            let gw = display_width(g).max(1);
            if !row_g.is_empty() && row_w + gw > width {
                rows.push(VisualRow {
                    logical_line: line_idx,
                    start_g: row_start_g,
                    text: &line[row_start_byte..b_idx],
                    graphemes: std::mem::take(&mut row_g),
                });
                row_start_byte = b_idx;
                row_start_g = g_idx;
                row_w = 0;
            }
            row_g.push((g_idx, g, gw));
            row_w += gw;
        }

        rows.push(VisualRow {
            logical_line: line_idx,
            start_g: row_start_g,
            text: &line[row_start_byte..],
            graphemes: row_g,
        });
    }
    rows
}

/// Floating Bottom Vim Prompt Composer tích hợp sẵn trong `agy-tui`:
/// hỗ trợ 3 mode `INSERT` / `NORMAL` / `VISUAL` (`v`/`V`), tiếng Việt UTF-8 theo grapheme,
/// Undo/Redo (`u`/`Ctrl+r`), các lệnh Vim thiết yếu (`ggdG`, `ggVG`+`d`, `dd`, `dw`, `yy`, `p`/`P`),
/// `Ctrl+s` (gửi & giữ nháp) và `Alt+Enter` (gửi & xóa nháp).
#[derive(Debug, Clone)]
pub struct ComposerState {
    lines: Vec<String>,
    pub cursor_line: usize,
    pub cursor_col: usize,
    pub mode: ComposerMode,
    visual_anchor: Option<(usize, usize)>,
    pending_op: PendingOp,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
    yank_text: String,
    yank_linewise: bool,
    scroll_row: usize,
    insert_dirty: bool,
    pub native_images: usize,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self::new()
    }
}

impl ComposerState {
    pub fn new() -> Self {
        Self {
            lines: vec![String::new()],
            cursor_line: 0,
            cursor_col: 0,
            mode: ComposerMode::Insert,
            visual_anchor: None,
            pending_op: PendingOp::None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            yank_text: String::new(),
            yank_linewise: false,
            scroll_row: 0,
            insert_dirty: false,
            native_images: 0,
        }
    }

    pub fn has_text(&self) -> bool {
        self.lines.iter().any(|l| !l.is_empty())
    }

    pub fn is_empty(&self) -> bool {
        !self.has_text() && self.native_images == 0
    }

    pub fn line_count(&self) -> usize {
        self.lines.len().max(1)
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn on_open(&mut self) {
        self.pending_op = PendingOp::None;
        self.visual_anchor = None;
        self.insert_dirty = false;
        if !self.has_text() {
            self.mode = ComposerMode::Insert;
            self.cursor_line = 0;
            self.cursor_col = 0;
        } else {
            self.clamp_cursor();
        }
    }

    pub fn reset_native_images(&mut self) {
        self.native_images = 0;
    }

    pub fn scroll_view(&mut self, delta: isize) {
        if delta < 0 {
            self.scroll_row = self.scroll_row.saturating_sub(delta.unsigned_abs());
        } else {
            self.scroll_row = self.scroll_row.saturating_add(delta as usize);
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            lines: self.lines.clone(),
            cursor_line: self.cursor_line,
            cursor_col: self.cursor_col,
        }
    }

    fn push_undo(&mut self) {
        let snap = self.snapshot();
        if self.undo_stack.last() == Some(&snap) {
            return;
        }
        if self.undo_stack.len() >= MAX_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snap);
        self.redo_stack.clear();
    }

    fn ensure_insert_undo(&mut self) {
        if !self.insert_dirty {
            self.push_undo();
            self.insert_dirty = true;
        }
    }

    fn undo(&mut self) {
        let Some(prev) = self.undo_stack.pop() else {
            return;
        };
        let cur = self.snapshot();
        if self.redo_stack.len() >= MAX_UNDO {
            self.redo_stack.remove(0);
        }
        self.redo_stack.push(cur);
        self.lines = if prev.lines.is_empty() {
            vec![String::new()]
        } else {
            prev.lines
        };
        self.cursor_line = prev.cursor_line;
        self.cursor_col = prev.cursor_col;
        self.clamp_cursor();
    }

    fn redo(&mut self) {
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        let cur = self.snapshot();
        if self.undo_stack.len() >= MAX_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(cur);
        self.lines = if next.lines.is_empty() {
            vec![String::new()]
        } else {
            next.lines
        };
        self.cursor_line = next.cursor_line;
        self.cursor_col = next.cursor_col;
        self.clamp_cursor();
    }

    fn max_col_for(&self, line_idx: usize) -> usize {
        let len = self.lines.get(line_idx).map_or(0, |l| grapheme_count(l));
        if self.mode == ComposerMode::Insert {
            len
        } else {
            len.saturating_sub(1)
        }
    }

    fn clamp_cursor(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.cursor_line = self.cursor_line.min(self.lines.len() - 1);
        let max_c = self.max_col_for(self.cursor_line);
        self.cursor_col = self.cursor_col.min(max_c);
    }

    /// Chèn chuỗi một hoặc nhiều dòng tại đúng vị trí con trỏ (dùng cho paste, `Alt+e`, `Alt+p`).
    pub fn insert_text(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let clean: String = normalized
            .chars()
            .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
            .collect();
        if clean.is_empty() {
            return;
        }
        if matches!(
            self.mode,
            ComposerMode::VisualChar | ComposerMode::VisualLine
        ) {
            self.delete_visual_selection(false);
        } else {
            self.push_undo();
        }
        self.mode = ComposerMode::Insert;
        self.visual_anchor = None;
        self.pending_op = PendingOp::None;
        self.insert_dirty = false;

        let parts: Vec<&str> = clean.split('\n').collect();
        let line = &mut self.lines[self.cursor_line];
        let byte_idx = byte_at_grapheme(line, self.cursor_col);
        let tail = line[byte_idx..].to_string();
        line.truncate(byte_idx);

        if parts.len() == 1 {
            let chunk = parts[0];
            line.push_str(chunk);
            let new_col = self.cursor_col + grapheme_count(chunk);
            line.push_str(&tail);
            self.cursor_col = new_col;
        } else {
            line.push_str(parts[0]);
            let last_idx = parts.len() - 1;
            for (i, part) in parts[1..].iter().enumerate() {
                let is_last = i + 1 == last_idx;
                let mut new_line = (*part).to_string();
                if is_last {
                    self.cursor_col = grapheme_count(&new_line);
                    new_line.push_str(&tail);
                }
                self.lines.insert(self.cursor_line + 1 + i, new_line);
            }
            self.cursor_line += last_idx;
        }
        self.clamp_cursor();
    }

    /// Xóa nháp sau khi gửi bằng `Alt+Enter` nhưng vẫn lưu 1 mốc Undo để cứu lại bằng `u`.
    pub fn clear_after_send(&mut self) {
        if self.has_text() {
            self.push_undo();
        }
        self.lines = vec![String::new()];
        self.cursor_line = 0;
        self.cursor_col = 0;
        self.mode = ComposerMode::Insert;
        self.visual_anchor = None;
        self.pending_op = PendingOp::None;
        self.scroll_row = 0;
        self.insert_dirty = false;
        self.native_images = 0;
    }

    fn insert_char_at_cursor(&mut self, ch: char) {
        self.ensure_insert_undo();
        let line = &mut self.lines[self.cursor_line];
        let byte_idx = byte_at_grapheme(line, self.cursor_col);
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        line.insert_str(byte_idx, s);
        let target_byte = byte_idx + s.len();
        self.cursor_col = line
            .grapheme_indices(true)
            .take_while(|(idx, _)| *idx < target_byte)
            .count();
    }

    fn split_line_at_cursor(&mut self) {
        self.push_undo();
        self.insert_dirty = false;
        let line = &mut self.lines[self.cursor_line];
        let byte_idx = byte_at_grapheme(line, self.cursor_col);
        let tail = line[byte_idx..].to_string();
        line.truncate(byte_idx);
        self.cursor_line += 1;
        self.lines.insert(self.cursor_line, tail);
        self.cursor_col = 0;
    }

    fn backspace(&mut self) {
        if self.cursor_col > 0 {
            self.ensure_insert_undo();
            let line = &mut self.lines[self.cursor_line];
            let start = byte_at_grapheme(line, self.cursor_col - 1);
            let end = byte_at_grapheme(line, self.cursor_col);
            line.replace_range(start..end, "");
            self.cursor_col -= 1;
        } else if self.cursor_line > 0 {
            self.ensure_insert_undo();
            let cur_text = self.lines.remove(self.cursor_line);
            self.cursor_line -= 1;
            let prev = &mut self.lines[self.cursor_line];
            let join_col = grapheme_count(prev);
            prev.push_str(&cur_text);
            self.cursor_col = join_col;
        }
    }

    fn delete_char_forward(&mut self, record_undo: bool) {
        let len = grapheme_count(&self.lines[self.cursor_line]);
        if self.cursor_col < len {
            if record_undo {
                self.push_undo();
            } else {
                self.ensure_insert_undo();
            }
            let line = &mut self.lines[self.cursor_line];
            let start = byte_at_grapheme(line, self.cursor_col);
            let end = byte_at_grapheme(line, self.cursor_col + 1);
            let removed = line[start..end].to_string();
            if record_undo {
                self.yank_text = removed;
                self.yank_linewise = false;
            }
            line.replace_range(start..end, "");
            self.clamp_cursor();
        } else if self.mode == ComposerMode::Insert && self.cursor_line + 1 < self.lines.len() {
            self.ensure_insert_undo();
            let next = self.lines.remove(self.cursor_line + 1);
            self.lines[self.cursor_line].push_str(&next);
        }
    }

    fn delete_word_back_insert(&mut self) {
        if self.cursor_col == 0 {
            self.backspace();
            return;
        }
        self.push_undo();
        self.insert_dirty = false;
        let line = &mut self.lines[self.cursor_line];
        let gs: Vec<&str> = line.graphemes(true).collect();
        let mut idx = self.cursor_col.min(gs.len());
        while idx > 0 && grapheme_class(gs[idx - 1]) == 0 {
            idx -= 1;
        }
        let target_cls = if idx > 0 {
            grapheme_class(gs[idx - 1])
        } else {
            0
        };
        while idx > 0 && grapheme_class(gs[idx - 1]) == target_cls {
            idx -= 1;
        }
        let start = byte_at_grapheme(line, idx);
        let end = byte_at_grapheme(line, self.cursor_col);
        line.replace_range(start..end, "");
        self.cursor_col = idx;
    }

    fn clear_to_line_start_insert(&mut self) {
        if self.cursor_col == 0 {
            return;
        }
        self.push_undo();
        self.insert_dirty = false;
        let line = &mut self.lines[self.cursor_line];
        let end = byte_at_grapheme(line, self.cursor_col);
        line.replace_range(0..end, "");
        self.cursor_col = 0;
    }

    fn move_word_forward(&mut self) {
        let mut l = self.cursor_line;
        let mut c = self.cursor_col;
        let gs: Vec<&str> = self.lines[l].graphemes(true).collect();
        if c >= gs.len() {
            if l + 1 < self.lines.len() {
                self.cursor_line = l + 1;
                self.cursor_col = first_non_blank(&self.lines[l + 1]);
            }
            return;
        }
        let start_cls = grapheme_class(gs[c]);
        if start_cls != 0 {
            while c < gs.len() && grapheme_class(gs[c]) == start_cls {
                c += 1;
            }
        }
        while c < gs.len() && grapheme_class(gs[c]) == 0 {
            c += 1;
        }
        if c >= gs.len() && l + 1 < self.lines.len() {
            l += 1;
            c = first_non_blank(&self.lines[l]);
        }
        self.cursor_line = l;
        self.cursor_col = c;
        self.clamp_cursor();
    }

    fn move_word_end(&mut self) {
        let mut l = self.cursor_line;
        let mut c = self.cursor_col;
        let mut gs: Vec<&str> = self.lines[l].graphemes(true).collect();
        if gs.is_empty() || c + 1 >= gs.len() {
            if l + 1 < self.lines.len() {
                l += 1;
                gs = self.lines[l].graphemes(true).collect();
                c = 0;
            } else {
                self.clamp_cursor();
                return;
            }
        } else {
            c += 1;
        }
        while c < gs.len() && grapheme_class(gs[c]) == 0 {
            c += 1;
        }
        if c < gs.len() {
            let cls = grapheme_class(gs[c]);
            while c + 1 < gs.len() && grapheme_class(gs[c + 1]) == cls {
                c += 1;
            }
        }
        self.cursor_line = l;
        self.cursor_col = c;
        self.clamp_cursor();
    }

    fn move_word_back(&mut self) {
        let mut l = self.cursor_line;
        let mut c = self.cursor_col;
        if c == 0 {
            if l > 0 {
                l -= 1;
                c = grapheme_count(&self.lines[l]).saturating_sub(1);
                self.cursor_line = l;
                self.cursor_col = c;
            }
            return;
        }
        let gs: Vec<&str> = self.lines[l].graphemes(true).collect();
        c = c.min(gs.len());
        c = c.saturating_sub(1);
        while c > 0 && grapheme_class(gs[c]) == 0 {
            c -= 1;
        }
        let cls = grapheme_class(gs[c]);
        while c > 0 && grapheme_class(gs[c - 1]) == cls {
            c -= 1;
        }
        self.cursor_line = l;
        self.cursor_col = c;
    }

    fn delete_line_range(&mut self, start_l: usize, end_l_incl: usize) -> (String, usize) {
        self.push_undo();
        let s = start_l.min(self.lines.len() - 1);
        let e = end_l_incl.min(self.lines.len() - 1).max(s);
        let removed: Vec<String> = self.lines.drain(s..=e).collect();
        let count = removed.len();
        let text = removed.join("\n");
        self.yank_text = text.clone();
        self.yank_linewise = true;
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.cursor_line = s.min(self.lines.len() - 1);
        self.cursor_col = first_non_blank(&self.lines[self.cursor_line]);
        self.clamp_cursor();
        (text, count)
    }

    fn yank_line_range(&mut self, start_l: usize, end_l_incl: usize) -> (String, usize) {
        let s = start_l.min(self.lines.len() - 1);
        let e = end_l_incl.min(self.lines.len() - 1).max(s);
        let text = self.lines[s..=e].join("\n");
        self.yank_text = text.clone();
        self.yank_linewise = true;
        (text, e - s + 1)
    }

    fn delete_to_eol(&mut self) {
        let len = grapheme_count(&self.lines[self.cursor_line]);
        if self.cursor_col >= len {
            return;
        }
        self.push_undo();
        let line = &mut self.lines[self.cursor_line];
        let start = byte_at_grapheme(line, self.cursor_col);
        self.yank_text = line[start..].to_string();
        self.yank_linewise = false;
        line.truncate(start);
    }

    fn delete_word_forward(&mut self) {
        let line_len = grapheme_count(&self.lines[self.cursor_line]);
        if self.cursor_col >= line_len {
            if self.cursor_line + 1 < self.lines.len() {
                self.push_undo();
                let next = self.lines.remove(self.cursor_line + 1);
                self.lines[self.cursor_line].push_str(&next);
            }
            return;
        }
        let gs: Vec<&str> = self.lines[self.cursor_line].graphemes(true).collect();
        let mut end_g = self.cursor_col;
        let start_cls = grapheme_class(gs[end_g]);
        if start_cls != 0 {
            while end_g < gs.len() && grapheme_class(gs[end_g]) == start_cls {
                end_g += 1;
            }
        }
        while end_g < gs.len() && grapheme_class(gs[end_g]) == 0 {
            end_g += 1;
        }
        self.push_undo();
        let line = &mut self.lines[self.cursor_line];
        let s = byte_at_grapheme(line, self.cursor_col);
        let e = byte_at_grapheme(line, end_g);
        self.yank_text = line[s..e].to_string();
        self.yank_linewise = false;
        line.replace_range(s..e, "");
        self.clamp_cursor();
    }

    fn ordered_visual_bounds(&self) -> Option<((usize, usize), (usize, usize))> {
        let anchor = self.visual_anchor?;
        let cur = (self.cursor_line, self.cursor_col);
        if anchor <= cur {
            Some((anchor, cur))
        } else {
            Some((cur, anchor))
        }
    }

    fn extract_visual_text(&self) -> Option<(String, usize, bool)> {
        let ((sl, sc), (el, ec)) = self.ordered_visual_bounds()?;
        if self.mode == ComposerMode::VisualLine {
            let text = self.lines[sl..=el].join("\n");
            return Some((text, el - sl + 1, true));
        }
        if sl == el {
            let line = &self.lines[sl];
            let s = byte_at_grapheme(line, sc);
            let e = byte_at_grapheme(line, ec.saturating_add(1));
            return Some((line[s..e].to_string(), 1, false));
        }
        let mut parts = Vec::with_capacity(el - sl + 1);
        let first = &self.lines[sl];
        parts.push(first[byte_at_grapheme(first, sc)..].to_string());
        for mid in &self.lines[(sl + 1)..el] {
            parts.push(mid.clone());
        }
        let last = &self.lines[el];
        parts.push(last[..byte_at_grapheme(last, ec.saturating_add(1))].to_string());
        Some((parts.join("\n"), el - sl + 1, false))
    }

    fn delete_visual_selection(&mut self, enter_insert: bool) {
        let Some(((sl, sc), (el, ec))) = self.ordered_visual_bounds() else {
            return;
        };
        if let Some((text, _, linewise)) = self.extract_visual_text() {
            self.yank_text = text;
            self.yank_linewise = linewise;
        }
        if self.mode == ComposerMode::VisualLine {
            let _ = self.delete_line_range(sl, el);
            if enter_insert {
                self.mode = ComposerMode::Insert;
                self.cursor_col = 0;
            } else {
                self.mode = ComposerMode::Normal;
            }
        } else {
            self.push_undo();
            if sl == el {
                let line = &mut self.lines[sl];
                let s = byte_at_grapheme(line, sc);
                let e = byte_at_grapheme(line, ec.saturating_add(1));
                line.replace_range(s..e, "");
            } else {
                let prefix = {
                    let first = &self.lines[sl];
                    first[..byte_at_grapheme(first, sc)].to_string()
                };
                let suffix = {
                    let last = &self.lines[el];
                    last[byte_at_grapheme(last, ec.saturating_add(1))..].to_string()
                };
                self.lines.drain((sl + 1)..=el);
                self.lines[sl] = format!("{prefix}{suffix}");
            }
            self.cursor_line = sl;
            self.cursor_col = sc;
            self.mode = if enter_insert {
                ComposerMode::Insert
            } else {
                ComposerMode::Normal
            };
            self.clamp_cursor();
        }
        self.visual_anchor = None;
        self.pending_op = PendingOp::None;
    }

    fn paste_yank(&mut self, after: bool) {
        if self.yank_text.is_empty() {
            return;
        }
        self.push_undo();
        if self.yank_linewise {
            let insert_at = if after {
                self.cursor_line + 1
            } else {
                self.cursor_line
            };
            let new_lines: Vec<String> = self.yank_text.split('\n').map(str::to_string).collect();
            for (offset, l) in new_lines.into_iter().enumerate() {
                self.lines.insert(insert_at + offset, l);
            }
            self.cursor_line = insert_at;
            self.cursor_col = first_non_blank(&self.lines[self.cursor_line]);
        } else {
            let line_len = grapheme_count(&self.lines[self.cursor_line]);
            let col = if after && line_len > 0 {
                (self.cursor_col + 1).min(line_len)
            } else {
                self.cursor_col.min(line_len)
            };
            let parts: Vec<&str> = self.yank_text.split('\n').collect();
            let line = &mut self.lines[self.cursor_line];
            let byte_idx = byte_at_grapheme(line, col);
            let tail = line[byte_idx..].to_string();
            line.truncate(byte_idx);
            if parts.len() == 1 {
                line.push_str(parts[0]);
                let end_col = col + grapheme_count(parts[0]);
                line.push_str(&tail);
                self.cursor_col = end_col.saturating_sub(1);
            } else {
                line.push_str(parts[0]);
                let last_idx = parts.len() - 1;
                for (i, part) in parts[1..].iter().enumerate() {
                    let mut nl = (*part).to_string();
                    if i + 1 == last_idx {
                        nl.push_str(&tail);
                    }
                    self.lines.insert(self.cursor_line + 1 + i, nl);
                }
                self.cursor_col = col;
            }
        }
        self.clamp_cursor();
    }

    fn apply_motion(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('h') | KeyCode::Left => {
                self.cursor_col = self.cursor_col.saturating_sub(1);
                true
            }
            KeyCode::Char('l') | KeyCode::Right => {
                self.cursor_col = self.cursor_col.saturating_add(1);
                self.clamp_cursor();
                true
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.cursor_line + 1 < self.lines.len() {
                    self.cursor_line += 1;
                    self.clamp_cursor();
                }
                true
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.cursor_line = self.cursor_line.saturating_sub(1);
                self.clamp_cursor();
                true
            }
            KeyCode::Char('0') | KeyCode::Home => {
                self.cursor_col = 0;
                true
            }
            KeyCode::Char('^') => {
                self.cursor_col = first_non_blank(&self.lines[self.cursor_line]);
                true
            }
            KeyCode::Char('$') | KeyCode::End => {
                self.cursor_col = self.max_col_for(self.cursor_line);
                true
            }
            KeyCode::Char('w') => {
                self.move_word_forward();
                true
            }
            KeyCode::Char('b') => {
                self.move_word_back();
                true
            }
            KeyCode::Char('e') => {
                self.move_word_end();
                true
            }
            KeyCode::Char('G') => {
                self.cursor_line = self.lines.len() - 1;
                self.cursor_col = self.max_col_for(self.cursor_line);
                true
            }
            _ => false,
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> ComposerOutcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        // Phím gửi hoạt động thống nhất ở cả INSERT, NORMAL và VISUAL:
        // - Ctrl+s: gửi sang agy và GIỮ nguyên nháp
        // - Alt+Enter: gửi sang agy và XÓA nháp (vẫn giữ Undo)
        if ctrl && !alt && matches!(key.code, KeyCode::Char('s' | 'S')) {
            self.pending_op = PendingOp::None;
            self.insert_dirty = false;
            return ComposerOutcome::Send {
                text: self.text(),
                clear_after: false,
            };
        }
        if alt && !ctrl && key.code == KeyCode::Enter {
            self.pending_op = PendingOp::None;
            self.insert_dirty = false;
            return ComposerOutcome::Send {
                text: self.text(),
                clear_after: true,
            };
        }

        match self.mode {
            ComposerMode::Insert => self.handle_insert_key(key, ctrl, alt),
            ComposerMode::Normal => self.handle_normal_key(key, ctrl, alt),
            ComposerMode::VisualChar | ComposerMode::VisualLine => self.handle_visual_key(key),
        }
    }

    fn handle_insert_key(&mut self, key: KeyEvent, ctrl: bool, alt: bool) -> ComposerOutcome {
        if ctrl && !alt {
            match key.code {
                KeyCode::Char('w' | 'W') => self.delete_word_back_insert(),
                KeyCode::Char('u' | 'U') => self.clear_to_line_start_insert(),
                _ => {}
            }
            return ComposerOutcome::Stay;
        }
        if alt {
            return ComposerOutcome::Stay;
        }
        match key.code {
            KeyCode::Esc => {
                self.mode = ComposerMode::Normal;
                self.cursor_col = self.cursor_col.saturating_sub(1);
                self.clamp_cursor();
                self.insert_dirty = false;
                self.pending_op = PendingOp::None;
            }
            KeyCode::Enter => self.split_line_at_cursor(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete_char_forward(false),
            KeyCode::Left => {
                if self.cursor_col > 0 {
                    self.cursor_col -= 1;
                } else if self.cursor_line > 0 {
                    self.cursor_line -= 1;
                    self.cursor_col = grapheme_count(&self.lines[self.cursor_line]);
                }
            }
            KeyCode::Right => {
                let len = grapheme_count(&self.lines[self.cursor_line]);
                if self.cursor_col < len {
                    self.cursor_col += 1;
                } else if self.cursor_line + 1 < self.lines.len() {
                    self.cursor_line += 1;
                    self.cursor_col = 0;
                }
            }
            KeyCode::Up => {
                if self.cursor_line > 0 {
                    self.cursor_line -= 1;
                    self.clamp_cursor();
                }
            }
            KeyCode::Down => {
                if self.cursor_line + 1 < self.lines.len() {
                    self.cursor_line += 1;
                    self.clamp_cursor();
                }
            }
            KeyCode::Home => self.cursor_col = 0,
            KeyCode::End => self.cursor_col = grapheme_count(&self.lines[self.cursor_line]),
            KeyCode::Tab => {
                self.insert_char_at_cursor(' ');
                self.insert_char_at_cursor(' ');
            }
            KeyCode::Char(c) if !c.is_control() => self.insert_char_at_cursor(c),
            _ => {}
        }
        ComposerOutcome::Stay
    }

    fn handle_normal_key(&mut self, key: KeyEvent, ctrl: bool, alt: bool) -> ComposerOutcome {
        if ctrl && !alt {
            if matches!(key.code, KeyCode::Char('r' | 'R')) {
                self.redo();
            }
            return ComposerOutcome::Stay;
        }
        if alt {
            return ComposerOutcome::Stay;
        }

        if key.code == KeyCode::Esc {
            if self.pending_op != PendingOp::None {
                self.pending_op = PendingOp::None;
                return ComposerOutcome::Stay;
            }
            return ComposerOutcome::Hide;
        }

        if self.pending_op != PendingOp::None {
            let op = self.pending_op;
            self.pending_op = PendingOp::None;
            return self.handle_pending_op(op, key);
        }

        match key.code {
            KeyCode::Char('g') => {
                self.pending_op = PendingOp::G;
            }
            KeyCode::Char('d') => {
                self.pending_op = PendingOp::D;
            }
            KeyCode::Char('c') => {
                self.pending_op = PendingOp::C;
            }
            KeyCode::Char('y') => {
                self.pending_op = PendingOp::Y;
            }
            KeyCode::Char('u') => self.undo(),
            KeyCode::Char('x') => self.delete_char_forward(true),
            KeyCode::Char('D') => self.delete_to_eol(),
            KeyCode::Char('C') => {
                self.delete_to_eol();
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            KeyCode::Char('J') => {
                if self.cursor_line + 1 < self.lines.len() {
                    self.push_undo();
                    let next = self.lines.remove(self.cursor_line + 1);
                    let cur = &mut self.lines[self.cursor_line];
                    let join_col = grapheme_count(cur);
                    let trimmed = next.trim_start();
                    if !cur.is_empty() && !trimmed.is_empty() {
                        cur.push(' ');
                    }
                    cur.push_str(trimmed);
                    self.cursor_col = join_col;
                    self.clamp_cursor();
                }
            }
            KeyCode::Char('p') => self.paste_yank(true),
            KeyCode::Char('P') => self.paste_yank(false),
            KeyCode::Char('i') => {
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            KeyCode::Char('a') => {
                self.mode = ComposerMode::Insert;
                let len = grapheme_count(&self.lines[self.cursor_line]);
                if len > 0 {
                    self.cursor_col = (self.cursor_col + 1).min(len);
                }
                self.insert_dirty = false;
            }
            KeyCode::Char('I') => {
                self.cursor_col = first_non_blank(&self.lines[self.cursor_line]);
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            KeyCode::Char('A') => {
                self.cursor_col = grapheme_count(&self.lines[self.cursor_line]);
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            KeyCode::Char('o') => {
                self.push_undo();
                self.cursor_line += 1;
                self.lines.insert(self.cursor_line, String::new());
                self.cursor_col = 0;
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            KeyCode::Char('O') => {
                self.push_undo();
                self.lines.insert(self.cursor_line, String::new());
                self.cursor_col = 0;
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            KeyCode::Char('v') => {
                self.mode = ComposerMode::VisualChar;
                self.visual_anchor = Some((self.cursor_line, self.cursor_col));
            }
            KeyCode::Char('V') => {
                self.mode = ComposerMode::VisualLine;
                self.visual_anchor = Some((self.cursor_line, self.cursor_col));
            }
            _ => {
                let _ = self.apply_motion(key);
            }
        }
        ComposerOutcome::Stay
    }

    fn handle_pending_op(&mut self, op: PendingOp, key: KeyEvent) -> ComposerOutcome {
        match (op, key.code) {
            (PendingOp::G, KeyCode::Char('g')) => {
                self.cursor_line = 0;
                self.cursor_col = 0;
                if matches!(
                    self.mode,
                    ComposerMode::VisualChar | ComposerMode::VisualLine
                ) {
                    return ComposerOutcome::Stay;
                }
            }
            (PendingOp::D, KeyCode::Char('d')) => {
                let _ = self.delete_line_range(self.cursor_line, self.cursor_line);
            }
            (PendingOp::D, KeyCode::Char('G')) => {
                let _ = self.delete_line_range(self.cursor_line, self.lines.len() - 1);
            }
            (PendingOp::D, KeyCode::Char('g')) => {
                self.pending_op = PendingOp::DG;
            }
            (PendingOp::DG, KeyCode::Char('g')) => {
                let _ = self.delete_line_range(0, self.cursor_line);
            }
            (PendingOp::D, KeyCode::Char('w')) => self.delete_word_forward(),
            (PendingOp::D, KeyCode::Char('$')) => self.delete_to_eol(),
            (PendingOp::D, KeyCode::Char('0')) => self.clear_to_line_start_insert(),
            (PendingOp::C, KeyCode::Char('c')) => {
                self.push_undo();
                self.yank_text = std::mem::take(&mut self.lines[self.cursor_line]);
                self.yank_linewise = true;
                self.cursor_col = 0;
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            (PendingOp::C, KeyCode::Char('G')) => {
                let _ = self.delete_line_range(self.cursor_line, self.lines.len() - 1);
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            (PendingOp::C, KeyCode::Char('g')) => {
                self.pending_op = PendingOp::CG;
            }
            (PendingOp::CG, KeyCode::Char('g')) => {
                let _ = self.delete_line_range(0, self.cursor_line);
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            (PendingOp::C, KeyCode::Char('w')) => {
                self.delete_word_forward();
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            (PendingOp::C, KeyCode::Char('$')) => {
                self.delete_to_eol();
                self.mode = ComposerMode::Insert;
                self.insert_dirty = false;
            }
            (PendingOp::Y, KeyCode::Char('y')) => {
                let (text, lines) = self.yank_line_range(self.cursor_line, self.cursor_line);
                return ComposerOutcome::Yanked { text, lines };
            }
            (PendingOp::Y, KeyCode::Char('G')) => {
                let (text, lines) = self.yank_line_range(self.cursor_line, self.lines.len() - 1);
                return ComposerOutcome::Yanked { text, lines };
            }
            (PendingOp::Y, KeyCode::Char('g')) => {
                self.pending_op = PendingOp::YG;
            }
            (PendingOp::YG, KeyCode::Char('g')) => {
                let (text, lines) = self.yank_line_range(0, self.cursor_line);
                return ComposerOutcome::Yanked { text, lines };
            }
            (PendingOp::Y, KeyCode::Char('$')) => {
                let line = &self.lines[self.cursor_line];
                let s = byte_at_grapheme(line, self.cursor_col);
                let text = line[s..].to_string();
                self.yank_text = text.clone();
                self.yank_linewise = false;
                return ComposerOutcome::Yanked { text, lines: 1 };
            }
            _ => {}
        }
        ComposerOutcome::Stay
    }

    fn handle_visual_key(&mut self, key: KeyEvent) -> ComposerOutcome {
        if self.pending_op == PendingOp::G {
            self.pending_op = PendingOp::None;
            if key.code == KeyCode::Char('g') {
                self.cursor_line = 0;
                self.cursor_col = 0;
            }
            return ComposerOutcome::Stay;
        }
        match key.code {
            KeyCode::Esc => {
                self.mode = ComposerMode::Normal;
                self.visual_anchor = None;
                self.pending_op = PendingOp::None;
                self.clamp_cursor();
            }
            KeyCode::Char('v') => {
                if self.mode == ComposerMode::VisualChar {
                    self.mode = ComposerMode::Normal;
                    self.visual_anchor = None;
                    self.clamp_cursor();
                } else {
                    self.mode = ComposerMode::VisualChar;
                }
            }
            KeyCode::Char('V') => {
                if self.mode == ComposerMode::VisualLine {
                    self.mode = ComposerMode::Normal;
                    self.visual_anchor = None;
                    self.clamp_cursor();
                } else {
                    self.mode = ComposerMode::VisualLine;
                }
            }
            KeyCode::Char('o') => {
                if let Some(anchor) = self.visual_anchor {
                    self.visual_anchor = Some((self.cursor_line, self.cursor_col));
                    self.cursor_line = anchor.0;
                    self.cursor_col = anchor.1;
                    self.clamp_cursor();
                }
            }
            KeyCode::Char('g') => {
                self.pending_op = PendingOp::G;
            }
            KeyCode::Char('d' | 'x') => {
                self.delete_visual_selection(false);
            }
            KeyCode::Char('c') => {
                self.delete_visual_selection(true);
            }
            KeyCode::Char('y') => {
                let extracted = self.extract_visual_text();
                self.mode = ComposerMode::Normal;
                self.visual_anchor = None;
                self.clamp_cursor();
                if let Some((text, lines, linewise)) = extracted {
                    self.yank_text = text.clone();
                    self.yank_linewise = linewise;
                    return ComposerOutcome::Yanked { text, lines };
                }
            }
            _ => {
                let _ = self.apply_motion(key);
            }
        }
        ComposerOutcome::Stay
    }

    pub fn desired_height(&self, width: u16, max_height: u16) -> u16 {
        let content_w = width.saturating_sub(4).max(1) as usize;
        let wrapped = wrap_lines(&self.lines, content_w).len();
        let wanted = (wrapped + 2).max(5) as u16;
        wanted.min(max_height.max(3))
    }

    fn is_selected(&self, line_idx: usize, g_idx: usize) -> bool {
        let Some(((sl, sc), (el, ec))) = self.ordered_visual_bounds() else {
            return false;
        };
        match self.mode {
            ComposerMode::VisualLine => line_idx >= sl && line_idx <= el,
            ComposerMode::VisualChar => {
                if line_idx < sl || line_idx > el {
                    false
                } else if sl == el {
                    g_idx >= sc && g_idx <= ec
                } else if line_idx == sl {
                    g_idx >= sc
                } else if line_idx == el {
                    g_idx <= ec
                } else {
                    true
                }
            }
            _ => false,
        }
    }

    fn locate_cursor_visual(&self, vrows: &[VisualRow<'_>]) -> (usize, usize) {
        let mut fallback = (0usize, 0usize);
        for (vi, vr) in vrows.iter().enumerate() {
            if vr.logical_line != self.cursor_line {
                continue;
            }
            let row_end_g = vr.start_g + vr.graphemes.len();
            if self.cursor_col >= vr.start_g && self.cursor_col < row_end_g {
                let col_w: usize = vr
                    .graphemes
                    .iter()
                    .take_while(|(g, _, _)| *g < self.cursor_col)
                    .map(|(_, _, w)| *w)
                    .sum();
                return (vi, col_w);
            }
            let end_w: usize = vr.graphemes.iter().map(|(_, _, w)| *w).sum();
            fallback = (vi, end_w);
        }
        fallback
    }

    /// Vẽ khung Composer nổi ở đáy `area` và trả về tọa độ con trỏ màn hình.
    pub fn render(&mut self, frame: &mut Frame, area: Rect, focused: bool) -> Option<(u16, u16)> {
        if area.width < 8 || area.height < 3 {
            return None;
        }

        let (mode_label, mode_color) = match self.mode {
            ComposerMode::Insert => (" INSERT ", CYAN),
            ComposerMode::Normal => (" NORMAL ", GREEN),
            ComposerMode::VisualChar => (" VISUAL ", Color::Yellow),
            ComposerMode::VisualLine => (" V-LINE ", Color::Yellow),
        };
        let border_color = if focused { mode_color } else { BORDER_DIM };

        let op_tag = match self.pending_op {
            PendingOp::None => "",
            PendingOp::G => " g",
            PendingOp::D => " d",
            PendingOp::DG => " dg",
            PendingOp::C => " c",
            PendingOp::CG => " cg",
            PendingOp::Y => " y",
            PendingOp::YG => " yg",
        };
        let pos_badge = format!(
            " L{}:C{}{op_tag} ",
            self.cursor_line + 1,
            self.cursor_col + 1
        );
        let hint_max = area.width.saturating_sub(4) as usize;
        let hint = truncate_text(
            " Ctrl+s Send(keep) · Alt+⏎ Send(clear) · Esc×2 Hide ",
            hint_max,
        );

        let mut top_spans = vec![Span::styled(
            mode_label,
            Style::default()
                .fg(Color::Black)
                .bg(border_color)
                .add_modifier(Modifier::BOLD),
        )];
        if self.native_images > 0 {
            top_spans.push(Span::styled(
                format!(" [+{} img] ", self.native_images),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .padding(Padding::horizontal(1))
            .border_style(Style::default().fg(border_color))
            .title_top(Line::from(top_spans))
            .title_top(
                Line::from(Span::styled(pos_badge, Style::default().fg(MUTED))).right_aligned(),
            )
            .title_bottom(Line::from(Span::styled(hint, Style::default().fg(MUTED))));

        frame.render_widget(Clear, area);
        let inner = block.inner(area);
        frame.render_widget(block, area);

        if inner.width == 0 || inner.height == 0 {
            return None;
        }

        let content_w = inner.width as usize;
        let viewport_h = inner.height as usize;
        let vrows = wrap_lines(&self.lines, content_w);
        let (cur_vrow, cur_vcol) = self.locate_cursor_visual(&vrows);

        if cur_vrow < self.scroll_row {
            self.scroll_row = cur_vrow;
        } else if cur_vrow >= self.scroll_row + viewport_h {
            self.scroll_row = cur_vrow + 1 - viewport_h;
        }
        let max_scroll = vrows.len().saturating_sub(viewport_h);
        self.scroll_row = self.scroll_row.min(max_scroll);

        let show_placeholder = !self.has_text() && self.mode == ComposerMode::Insert;
        let render_lines: Vec<Line<'static>> = if show_placeholder {
            vec![Line::from(Span::styled(
                truncate_text(
                    "Draft prompt here (Vim keys · Alt+e files · Alt+p clipboard)…",
                    content_w,
                ),
                Style::default().fg(MUTED),
            ))]
        } else {
            let visual_active = matches!(
                self.mode,
                ComposerMode::VisualChar | ComposerMode::VisualLine
            );
            vrows
                .iter()
                .skip(self.scroll_row)
                .take(viewport_h)
                .map(|vr| {
                    if !visual_active {
                        return Line::from(Span::styled(
                            vr.text.to_string(),
                            Style::default().fg(INK),
                        ));
                    }
                    let mut spans: Vec<Span<'static>> = Vec::new();
                    let mut buf = String::new();
                    let mut buf_sel = false;
                    for &(g_idx, sym, _) in &vr.graphemes {
                        let sel = self.is_selected(vr.logical_line, g_idx);
                        if !buf.is_empty() && sel != buf_sel {
                            let st = if buf_sel {
                                Style::default().fg(Color::Black).bg(Color::Yellow)
                            } else {
                                Style::default().fg(INK)
                            };
                            spans.push(Span::styled(std::mem::take(&mut buf), st));
                        }
                        buf_sel = sel;
                        buf.push_str(sym);
                    }
                    if !buf.is_empty() {
                        let st = if buf_sel {
                            Style::default().fg(Color::Black).bg(Color::Yellow)
                        } else {
                            Style::default().fg(INK)
                        };
                        spans.push(Span::styled(buf, st));
                    } else if self.mode == ComposerMode::VisualLine
                        && self.is_selected(vr.logical_line, 0)
                    {
                        spans.push(Span::styled(
                            " ",
                            Style::default().fg(Color::Black).bg(Color::Yellow),
                        ));
                    }
                    Line::from(spans)
                })
                .collect()
        };

        frame.render_widget(Paragraph::new(render_lines), inner);

        let vis_row = cur_vrow.saturating_sub(self.scroll_row) as u16;
        let cx = inner.x + (cur_vcol as u16).min(inner.width.saturating_sub(1));
        let cy = inner.y + vis_row.min(inner.height.saturating_sub(1));
        Some((cx, cy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    fn alt(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::ALT)
    }

    #[test]
    fn handles_vietnamese_multiline_editing_and_undo_redo() {
        let mut c = ComposerState::new();
        for ch in "Xin chào".chars() {
            c.handle_key(key(KeyCode::Char(ch)));
        }
        c.handle_key(key(KeyCode::Enter));
        for ch in "Tiếng Việt".chars() {
            c.handle_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(c.text(), "Xin chào\nTiếng Việt");
        assert_eq!(c.line_count(), 2);

        // Esc -> Normal, undo xóa dòng 2 -> redo lấy lại
        assert_eq!(c.handle_key(key(KeyCode::Esc)), ComposerOutcome::Stay);
        assert_eq!(c.mode, ComposerMode::Normal);
        c.handle_key(key(KeyCode::Char('u')));
        assert_eq!(c.text(), "Xin chào\n");
        c.handle_key(ctrl('r'));
        assert_eq!(c.text(), "Xin chào\nTiếng Việt");
    }

    #[test]
    fn supports_vim_ggdg_ggvg_d_dd_dw_yy_p_and_visual_yank() {
        let mut c = ComposerState::new();
        c.insert_text("one two\nthree four\nfive");
        c.handle_key(key(KeyCode::Esc));

        // yy + p
        c.handle_key(key(KeyCode::Char('g')));
        c.handle_key(key(KeyCode::Char('g')));
        let out = c.handle_key(key(KeyCode::Char('y')));
        assert_eq!(out, ComposerOutcome::Stay);
        let yank = c.handle_key(key(KeyCode::Char('y')));
        assert_eq!(
            yank,
            ComposerOutcome::Yanked {
                text: "one two".into(),
                lines: 1
            }
        );
        c.handle_key(key(KeyCode::Char('p')));
        assert_eq!(c.text(), "one two\none two\nthree four\nfive");

        // dd xóa dòng vừa paste (con trỏ đang ở dòng "three four"), rồi gg + dw xóa "one "
        c.handle_key(key(KeyCode::Char('d')));
        c.handle_key(key(KeyCode::Char('d')));
        assert_eq!(c.text(), "one two\nthree four\nfive");
        c.handle_key(key(KeyCode::Char('g')));
        c.handle_key(key(KeyCode::Char('g')));
        c.handle_key(key(KeyCode::Char('d')));
        c.handle_key(key(KeyCode::Char('w')));
        assert_eq!(c.text(), "two\nthree four\nfive");

        // ggdG xóa sạch toàn bộ nháp
        c.handle_key(key(KeyCode::Char('g')));
        c.handle_key(key(KeyCode::Char('g')));
        c.handle_key(key(KeyCode::Char('d')));
        c.handle_key(key(KeyCode::Char('G')));
        assert_eq!(c.text(), "");
        assert!(c.is_empty());

        // Undo khôi phục rồi thử ggVG + d
        c.handle_key(key(KeyCode::Char('u')));
        assert_eq!(c.text(), "two\nthree four\nfive");
        c.handle_key(key(KeyCode::Char('g')));
        c.handle_key(key(KeyCode::Char('g')));
        c.handle_key(key(KeyCode::Char('V')));
        c.handle_key(key(KeyCode::Char('G')));
        c.handle_key(key(KeyCode::Char('d')));
        assert!(c.is_empty());
    }

    #[test]
    fn esc_once_enters_normal_and_esc_twice_hides_preserving_draft() {
        let mut c = ComposerState::new();
        c.insert_text("keep this draft");
        assert_eq!(c.handle_key(key(KeyCode::Esc)), ComposerOutcome::Stay);
        assert_eq!(c.mode, ComposerMode::Normal);
        assert_eq!(c.handle_key(key(KeyCode::Esc)), ComposerOutcome::Hide);
        assert_eq!(c.text(), "keep this draft");
    }

    #[test]
    fn ctrl_s_and_alt_enter_work_in_insert_normal_and_visual_modes() {
        let mut c = ComposerState::new();
        c.insert_text("hello world");

        // INSERT mode
        assert_eq!(
            c.handle_key(ctrl('s')),
            ComposerOutcome::Send {
                text: "hello world".into(),
                clear_after: false
            }
        );
        assert_eq!(
            c.handle_key(alt(KeyCode::Enter)),
            ComposerOutcome::Send {
                text: "hello world".into(),
                clear_after: true
            }
        );

        // NORMAL mode
        c.handle_key(key(KeyCode::Esc));
        assert_eq!(c.mode, ComposerMode::Normal);
        assert_eq!(
            c.handle_key(ctrl('s')),
            ComposerOutcome::Send {
                text: "hello world".into(),
                clear_after: false
            }
        );
        assert_eq!(
            c.handle_key(alt(KeyCode::Enter)),
            ComposerOutcome::Send {
                text: "hello world".into(),
                clear_after: true
            }
        );

        // VISUAL mode
        c.handle_key(key(KeyCode::Char('v')));
        assert_eq!(c.mode, ComposerMode::VisualChar);
        assert_eq!(
            c.handle_key(ctrl('s')),
            ComposerOutcome::Send {
                text: "hello world".into(),
                clear_after: false
            }
        );
    }

    #[test]
    fn inserts_paths_at_cursor_and_clear_after_send_is_undoable() {
        let mut c = ComposerState::new();
        c.insert_text("Check file: ");
        c.insert_text("/tmp/clip-1.png ");
        assert_eq!(c.text(), "Check file: /tmp/clip-1.png ");

        c.clear_after_send();
        assert!(c.is_empty());
        c.handle_key(key(KeyCode::Esc));
        c.handle_key(key(KeyCode::Char('u')));
        assert_eq!(c.text(), "Check file: /tmp/clip-1.png ");
    }
}
