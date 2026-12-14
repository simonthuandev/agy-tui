use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::CellDiffOption;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::keymap::{apply_input_edit, map_text_input_key};
use crate::pty::terminal::{CopyBuffer, CopyCell};
use crate::ui::text_input::{display_width, TextInput};
use crate::ui::{CYAN, INK, MUTED};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    Char,
    Line,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyOutcome {
    Stay,
    Exit,
    Yank { text: String, lines: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
}

fn classify_cell(cell: &CopyCell) -> CharClass {
    let ch = cell.symbol.chars().next().unwrap_or(' ');
    if ch.is_whitespace() {
        CharClass::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

/// Built-in Vim Copy Mode tương tự `tmux copy-mode-vi`:
/// cho phép cuộn toàn bộ 10.000 dòng scrollback, di chuyển con trỏ tự do kể cả vùng trống,
/// bôi đen highlight vàng (`v`/`V`/`Ctrl+v`), tìm kiếm `/` và yank sạch không dính border Sidebar.
pub struct CopyModeState {
    buffer: CopyBuffer,
    pub cursor: Pos,
    pub top_line: usize,
    viewport_rows: usize,
    pub selection: Option<(SelectionMode, Pos)>,
    pub search_mode: bool,
    pub search_input: TextInput,
    pub search_query: String,
    pub matches: Vec<(usize, usize, usize)>,
    pub current_match: Option<usize>,
}

impl CopyModeState {
    pub fn enter(
        buffer: CopyBuffer,
        term_cursor_row: u16,
        term_cursor_col: u16,
        initial_scrollback: usize,
    ) -> Self {
        let viewport_rows = (buffer.viewport_rows as usize).max(1);
        let max_top = buffer.lines.len().saturating_sub(viewport_rows);
        let top_line = max_top.saturating_sub(initial_scrollback);
        let max_line = buffer.lines.len().saturating_sub(1);
        let max_col = (buffer.cols as usize).saturating_sub(1);

        let cursor = Pos {
            line: (top_line + term_cursor_row as usize).min(max_line),
            col: (term_cursor_col as usize).min(max_col),
        };

        Self {
            buffer,
            cursor,
            top_line,
            viewport_rows,
            selection: None,
            search_mode: false,
            search_input: TextInput::new(),
            search_query: String::new(),
            matches: Vec::new(),
            current_match: None,
        }
    }

    fn max_line(&self) -> usize {
        self.buffer.lines.len().saturating_sub(1)
    }

    fn max_col(&self) -> usize {
        (self.buffer.cols as usize).saturating_sub(1)
    }

    fn max_top(&self) -> usize {
        self.buffer.lines.len().saturating_sub(self.viewport_rows)
    }

    pub fn scroll_offset_from_bottom(&self) -> (usize, usize) {
        let max_top = self.max_top();
        (max_top.saturating_sub(self.top_line), max_top)
    }

    pub fn sync_viewport(&mut self, inner_height: u16) {
        let content_rows = if self.search_mode {
            inner_height.saturating_sub(1).max(1)
        } else {
            inner_height.max(1)
        } as usize;
        self.viewport_rows = content_rows;
        self.top_line = self.top_line.min(self.max_top());
        self.ensure_cursor_visible();
    }

    fn ensure_cursor_visible(&mut self) {
        if self.cursor.line < self.top_line {
            self.top_line = self.cursor.line;
        } else {
            let bottom = self.top_line + self.viewport_rows.saturating_sub(1);
            if self.cursor.line > bottom {
                self.top_line = self.cursor.line + 1 - self.viewport_rows;
            }
        }
        self.top_line = self.top_line.min(self.max_top());
    }

    pub fn scroll_view(&mut self, delta_lines: isize) {
        let next_top = if delta_lines < 0 {
            self.top_line.saturating_sub(delta_lines.unsigned_abs())
        } else {
            (self.top_line + delta_lines as usize).min(self.max_top())
        };
        self.top_line = next_top;
        let bottom = self.top_line + self.viewport_rows.saturating_sub(1);
        self.cursor.line = self.cursor.line.clamp(self.top_line, bottom);
    }

    fn last_non_blank_col(&self, line_idx: usize) -> usize {
        let Some(row) = self.buffer.lines.get(line_idx) else {
            return 0;
        };
        for c in (0..row.len()).rev() {
            let cell = &row[c];
            if !cell.is_wide_continuation && cell.symbol.trim() != "" {
                return c;
            }
        }
        0
    }

    fn first_non_blank_col(&self, line_idx: usize) -> usize {
        let Some(row) = self.buffer.lines.get(line_idx) else {
            return 0;
        };
        for (c, cell) in row.iter().enumerate() {
            if !cell.is_wide_continuation && cell.symbol.trim() != "" {
                return c;
            }
        }
        0
    }

    fn cell_at(&self, line: usize, col: usize) -> Option<&CopyCell> {
        self.buffer.lines.get(line).and_then(|r| r.get(col))
    }

    fn move_word_forward(&mut self) {
        let max_line = self.max_line();
        let max_col = self.max_col();
        let mut l = self.cursor.line;
        let mut c = self.cursor.col;

        let cur_class = self
            .cell_at(l, c)
            .map(classify_cell)
            .unwrap_or(CharClass::Space);

        // Nếu đang ở giữa từ hoặc cụm dấu, đi hết cụm hiện tại
        if cur_class != CharClass::Space {
            while c < max_col {
                let next_c = c + 1;
                if let Some(cell) = self.cell_at(l, next_c) {
                    if !cell.is_wide_continuation && classify_cell(cell) != cur_class {
                        c = next_c;
                        break;
                    }
                }
                c = next_c;
                if c == max_col {
                    if l < max_line {
                        l += 1;
                        c = 0;
                    }
                    break;
                }
            }
        }

        // Bỏ qua khoảng trắng (và dòng trống) tới đầu từ kế tiếp
        loop {
            if let Some(cell) = self.cell_at(l, c) {
                if !cell.is_wide_continuation && classify_cell(cell) != CharClass::Space {
                    break;
                }
            }
            if c < max_col {
                c += 1;
            } else if l < max_line {
                l += 1;
                c = 0;
            } else {
                break;
            }
        }

        self.cursor = Pos { line: l, col: c };
    }

    fn move_word_backward(&mut self) {
        let max_col = self.max_col();
        let mut l = self.cursor.line;
        let mut c = self.cursor.col;

        let step_back = |l: &mut usize, c: &mut usize| -> bool {
            if *c > 0 {
                *c -= 1;
                true
            } else if *l > 0 {
                *l -= 1;
                *c = max_col;
                true
            } else {
                false
            }
        };

        if !step_back(&mut l, &mut c) {
            return;
        }
        // Lùi qua khoảng trắng
        while let Some(cell) = self.cell_at(l, c) {
            if !cell.is_wide_continuation && classify_cell(cell) != CharClass::Space {
                break;
            }
            if !step_back(&mut l, &mut c) {
                self.cursor = Pos { line: 0, col: 0 };
                return;
            }
        }

        let target_class = self
            .cell_at(l, c)
            .map(classify_cell)
            .unwrap_or(CharClass::Word);
        loop {
            let (pl, pc) = (l, c);
            if !step_back(&mut l, &mut c) {
                self.cursor = Pos { line: pl, col: pc };
                return;
            }
            if let Some(cell) = self.cell_at(l, c) {
                if !cell.is_wide_continuation && classify_cell(cell) != target_class {
                    self.cursor = Pos { line: pl, col: pc };
                    return;
                }
            }
        }
    }

    fn move_word_end(&mut self) {
        let max_line = self.max_line();
        let max_col = self.max_col();
        let mut l = self.cursor.line;
        let mut c = self.cursor.col;

        let step_fwd = |l: &mut usize, c: &mut usize| -> bool {
            if *c < max_col {
                *c += 1;
                true
            } else if *l < max_line {
                *l += 1;
                *c = 0;
                true
            } else {
                false
            }
        };

        if !step_fwd(&mut l, &mut c) {
            return;
        }
        while let Some(cell) = self.cell_at(l, c) {
            if !cell.is_wide_continuation && classify_cell(cell) != CharClass::Space {
                break;
            }
            if !step_fwd(&mut l, &mut c) {
                self.cursor = Pos { line: l, col: c };
                return;
            }
        }

        let target_class = self
            .cell_at(l, c)
            .map(classify_cell)
            .unwrap_or(CharClass::Word);
        loop {
            let (pl, pc) = (l, c);
            if !step_fwd(&mut l, &mut c) {
                self.cursor = Pos { line: pl, col: pc };
                return;
            }
            if let Some(cell) = self.cell_at(l, c) {
                if !cell.is_wide_continuation && classify_cell(cell) != target_class {
                    self.cursor = Pos { line: pl, col: pc };
                    return;
                }
            }
        }
    }

    fn run_search(&mut self, query: &str) {
        self.search_query = query.to_string();
        self.matches.clear();
        self.current_match = None;

        let q_lower = query.trim().to_lowercase();
        if q_lower.is_empty() {
            return;
        }

        for (line_idx, row) in self.buffer.lines.iter().enumerate() {
            let mut lowered = String::new();
            // Lưu ánh xạ `(byte_offset_start, col_idx)` của từng ký tự không phải continuation
            let mut offsets: Vec<(usize, usize)> = Vec::new();
            for (col, cell) in row.iter().enumerate() {
                if cell.is_wide_continuation {
                    continue;
                }
                let start_byte = lowered.len();
                let piece = if cell.symbol.is_empty() {
                    " ".to_string()
                } else {
                    cell.symbol.to_lowercase()
                };
                offsets.push((start_byte, col));
                lowered.push_str(&piece);
            }

            let mut search_from = 0usize;
            while search_from < lowered.len() {
                let Some(rel_idx) = lowered[search_from..].find(&q_lower) else {
                    break;
                };
                let match_start = search_from + rel_idx;
                let match_end = match_start + q_lower.len();

                let col_start = offsets
                    .iter()
                    .find(|(b, _)| *b >= match_start)
                    .map(|(_, c)| *c)
                    .unwrap_or(0);
                let col_end = offsets
                    .iter()
                    .find(|(b, _)| *b >= match_end)
                    .map(|(_, c)| *c)
                    .unwrap_or(row.len());

                if col_end > col_start {
                    self.matches.push((line_idx, col_start, col_end));
                }
                if match_end > search_from {
                    search_from = match_end;
                } else {
                    break;
                }
            }
        }

        if self.matches.is_empty() {
            return;
        }
        // Nhảy tới kết quả gần nhất từ vị trí con trỏ hiện tại
        let idx = self
            .matches
            .iter()
            .position(|&(l, c, _)| (l, c) >= (self.cursor.line, self.cursor.col))
            .unwrap_or(0);
        self.jump_to_match(idx);
    }

    fn jump_to_match(&mut self, idx: usize) {
        if let Some(&(line, col_start, _)) = self.matches.get(idx) {
            self.current_match = Some(idx);
            self.cursor = Pos {
                line: line.min(self.max_line()),
                col: col_start.min(self.max_col()),
            };
            self.ensure_cursor_visible();
        }
    }

    fn step_match(&mut self, forward: bool) {
        if self.matches.is_empty() {
            return;
        }
        let next = match self.current_match {
            None => 0,
            Some(cur) if forward => (cur + 1) % self.matches.len(),
            Some(cur) => (cur + self.matches.len() - 1) % self.matches.len(),
        };
        self.jump_to_match(next);
    }

    fn toggle_selection(&mut self, mode: SelectionMode) {
        match self.selection {
            Some((cur_mode, _)) if cur_mode == mode => self.selection = None,
            Some((_, anchor)) => self.selection = Some((mode, anchor)),
            None => self.selection = Some((mode, self.cursor)),
        }
    }

    pub fn is_selected(&self, line: usize, col: usize) -> bool {
        let Some((mode, anchor)) = self.selection else {
            return false;
        };
        match mode {
            SelectionMode::Line => {
                let (lo, hi) = if anchor.line <= self.cursor.line {
                    (anchor.line, self.cursor.line)
                } else {
                    (self.cursor.line, anchor.line)
                };
                (lo..=hi).contains(&line)
            }
            SelectionMode::Block => {
                let (l0, l1) = if anchor.line <= self.cursor.line {
                    (anchor.line, self.cursor.line)
                } else {
                    (self.cursor.line, anchor.line)
                };
                let (c0, c1) = if anchor.col <= self.cursor.col {
                    (anchor.col, self.cursor.col)
                } else {
                    (self.cursor.col, anchor.col)
                };
                (l0..=l1).contains(&line) && (c0..=c1).contains(&col)
            }
            SelectionMode::Char => {
                let (start, end) = if anchor <= self.cursor {
                    (anchor, self.cursor)
                } else {
                    (self.cursor, anchor)
                };
                if line < start.line || line > end.line {
                    false
                } else if start.line == end.line {
                    col >= start.col && col <= end.col
                } else if line == start.line {
                    col >= start.col
                } else if line == end.line {
                    col <= end.col
                } else {
                    true
                }
            }
        }
    }

    fn is_in_search_match(&self, line: usize, col: usize) -> Option<bool> {
        for (idx, &(ml, c0, c1)) in self.matches.iter().enumerate() {
            if ml == line && col >= c0 && col < c1 {
                return Some(self.current_match == Some(idx));
            }
        }
        None
    }

    fn slice_line(&self, line_idx: usize, col_start: usize, col_end_inclusive: usize) -> String {
        let Some(row) = self.buffer.lines.get(line_idx) else {
            return String::new();
        };
        if row.is_empty() || col_start >= row.len() {
            return String::new();
        }
        let end = col_end_inclusive.min(row.len() - 1);
        let mut s = String::new();
        for cell in &row[col_start..=end] {
            if !cell.is_wide_continuation {
                s.push_str(&cell.symbol);
            }
        }
        s.trim_end().to_string()
    }

    pub fn extract_selected_text(&self) -> (String, usize) {
        let max_c = self.max_col();
        let Some((mode, anchor)) = self.selection else {
            return (self.slice_line(self.cursor.line, 0, max_c), 1);
        };

        match mode {
            SelectionMode::Line => {
                let (l0, l1) = if anchor.line <= self.cursor.line {
                    (anchor.line, self.cursor.line)
                } else {
                    (self.cursor.line, anchor.line)
                };
                let parts: Vec<String> = (l0..=l1).map(|l| self.slice_line(l, 0, max_c)).collect();
                (parts.join("\n"), parts.len())
            }
            SelectionMode::Block => {
                let (l0, l1) = if anchor.line <= self.cursor.line {
                    (anchor.line, self.cursor.line)
                } else {
                    (self.cursor.line, anchor.line)
                };
                let (c0, c1) = if anchor.col <= self.cursor.col {
                    (anchor.col, self.cursor.col)
                } else {
                    (self.cursor.col, anchor.col)
                };
                let parts: Vec<String> = (l0..=l1).map(|l| self.slice_line(l, c0, c1)).collect();
                (parts.join("\n"), parts.len())
            }
            SelectionMode::Char => {
                let (start, end) = if anchor <= self.cursor {
                    (anchor, self.cursor)
                } else {
                    (self.cursor, anchor)
                };
                if start.line == end.line {
                    (self.slice_line(start.line, start.col, end.col), 1)
                } else {
                    let mut parts = Vec::with_capacity(end.line - start.line + 1);
                    parts.push(self.slice_line(start.line, start.col, max_c));
                    for l in (start.line + 1)..end.line {
                        parts.push(self.slice_line(l, 0, max_c));
                    }
                    parts.push(self.slice_line(end.line, 0, end.col));
                    let count = parts.len();
                    (parts.join("\n"), count)
                }
            }
        }
    }

    pub fn handle_key(&mut self, event: KeyEvent) -> CopyOutcome {
        let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
        let alt = event.modifiers.contains(KeyModifiers::ALT);

        if self.search_mode {
            match event.code {
                KeyCode::Esc => {
                    self.search_mode = false;
                }
                KeyCode::Enter => {
                    self.search_mode = false;
                    let query = self.search_input.as_str().to_string();
                    self.run_search(&query);
                }
                KeyCode::Char('c' | 'C') if ctrl => {
                    self.search_mode = false;
                }
                _ => {
                    if let Some(edit) = map_text_input_key(event) {
                        apply_input_edit(&mut self.search_input, edit);
                    }
                }
            }
            return CopyOutcome::Stay;
        }

        if ctrl && !alt {
            match event.code {
                KeyCode::Char('c' | 'C') => return CopyOutcome::Exit,
                KeyCode::Char('v' | 'V') => {
                    self.toggle_selection(SelectionMode::Block);
                    return CopyOutcome::Stay;
                }
                KeyCode::Char('u' | 'U') => {
                    let half = (self.viewport_rows / 2).max(1);
                    self.cursor.line = self.cursor.line.saturating_sub(half);
                    self.top_line = self.top_line.saturating_sub(half);
                    self.ensure_cursor_visible();
                    return CopyOutcome::Stay;
                }
                KeyCode::Char('d' | 'D') => {
                    let half = (self.viewport_rows / 2).max(1);
                    self.cursor.line = (self.cursor.line + half).min(self.max_line());
                    self.top_line = (self.top_line + half).min(self.max_top());
                    self.ensure_cursor_visible();
                    return CopyOutcome::Stay;
                }
                _ => {}
            }
        }

        match event.code {
            KeyCode::Char('q') => return CopyOutcome::Exit,
            KeyCode::Esc => {
                if self.selection.is_some() {
                    self.selection = None;
                    return CopyOutcome::Stay;
                }
                return CopyOutcome::Exit;
            }
            KeyCode::Char('v') => self.toggle_selection(SelectionMode::Char),
            KeyCode::Char('V') => self.toggle_selection(SelectionMode::Line),
            KeyCode::Char('o') => {
                if let Some((mode, anchor)) = self.selection {
                    let old_cur = self.cursor;
                    self.cursor = anchor;
                    self.selection = Some((mode, old_cur));
                    self.ensure_cursor_visible();
                }
            }
            KeyCode::Char('y') | KeyCode::Enter => {
                let (text, lines) = self.extract_selected_text();
                return CopyOutcome::Yank { text, lines };
            }
            KeyCode::Char('/') => {
                self.search_mode = true;
                self.search_input.clear();
            }
            KeyCode::Char('n') => self.step_match(true),
            KeyCode::Char('N') => self.step_match(false),
            KeyCode::Char('h') | KeyCode::Left => {
                self.cursor.col = self.cursor.col.saturating_sub(1);
            }
            KeyCode::Char('l') | KeyCode::Right => {
                self.cursor.col = (self.cursor.col + 1).min(self.max_col());
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.cursor.line = self.cursor.line.saturating_sub(1);
                self.ensure_cursor_visible();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.cursor.line = (self.cursor.line + 1).min(self.max_line());
                self.ensure_cursor_visible();
            }
            KeyCode::Char('0') | KeyCode::Home => {
                self.cursor.col = 0;
            }
            KeyCode::Char('^') => {
                self.cursor.col = self.first_non_blank_col(self.cursor.line);
            }
            KeyCode::Char('$') | KeyCode::End => {
                self.cursor.col = self.last_non_blank_col(self.cursor.line);
            }
            KeyCode::Char('w') => {
                self.move_word_forward();
                self.ensure_cursor_visible();
            }
            KeyCode::Char('b') => {
                self.move_word_backward();
                self.ensure_cursor_visible();
            }
            KeyCode::Char('e') => {
                self.move_word_end();
                self.ensure_cursor_visible();
            }
            KeyCode::Char('g') => {
                self.cursor.line = 0;
                self.cursor.col = 0;
                self.ensure_cursor_visible();
            }
            KeyCode::Char('G') => {
                self.cursor.line = self.max_line();
                self.ensure_cursor_visible();
            }
            KeyCode::Char('H') => {
                self.cursor.line = self.top_line.min(self.max_line());
            }
            KeyCode::Char('M') => {
                self.cursor.line = (self.top_line + self.viewport_rows / 2).min(self.max_line());
            }
            KeyCode::Char('L') => {
                self.cursor.line =
                    (self.top_line + self.viewport_rows.saturating_sub(1)).min(self.max_line());
            }
            KeyCode::PageUp => {
                let step = self.viewport_rows.saturating_sub(2).max(1);
                self.cursor.line = self.cursor.line.saturating_sub(step);
                self.top_line = self.top_line.saturating_sub(step);
                self.ensure_cursor_visible();
            }
            KeyCode::PageDown => {
                let step = self.viewport_rows.saturating_sub(2).max(1);
                self.cursor.line = (self.cursor.line + step).min(self.max_line());
                self.top_line = (self.top_line + step).min(self.max_top());
                self.ensure_cursor_visible();
            }
            _ => {}
        }

        CopyOutcome::Stay
    }

    pub fn handle_paste(&mut self, text: &str) {
        if self.search_mode {
            self.search_input.insert_str(text);
        }
    }

    /// Vẽ nội dung snapshot kèm highlight vàng vùng chọn / kết quả tìm kiếm và con trỏ tự do.
    pub fn render(&mut self, frame: &mut Frame, inner: Rect) {
        self.sync_viewport(inner.height);
        let content_h = self.viewport_rows.min(inner.height as usize);
        let buf = frame.buffer_mut();

        for r in 0..content_h {
            let line_idx = self.top_line + r;
            let row_cells = self.buffer.lines.get(line_idx);
            for c in 0..inner.width {
                let col_idx = c as usize;
                let Some(target) = buf.cell_mut((inner.x + c, inner.y + r as u16)) else {
                    continue;
                };
                let orig = row_cells.and_then(|row| row.get(col_idx));

                let mut style = orig.map(|cell| cell.style).unwrap_or_default();
                let is_cur = line_idx == self.cursor.line && col_idx == self.cursor.col;
                let selected = self.is_selected(line_idx, col_idx);

                if is_cur {
                    style = if selected {
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::White)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                            .fg(Color::Black)
                            .bg(CYAN)
                            .add_modifier(Modifier::BOLD)
                    };
                } else if selected {
                    style = Style::default().fg(Color::Black).bg(Color::Yellow);
                } else if let Some(is_active_match) = self.is_in_search_match(line_idx, col_idx) {
                    style = if is_active_match {
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Indexed(214))
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                            .fg(Color::Indexed(229))
                            .bg(Color::Indexed(58))
                    };
                }

                if orig.is_some_and(|cell| cell.is_wide_continuation) {
                    target.reset();
                    target.set_diff_option(CellDiffOption::Skip);
                    target.set_style(style);
                    continue;
                }

                let sym = orig.map(|cell| cell.symbol.as_str()).unwrap_or(" ");
                target.set_symbol(if sym.is_empty() { " " } else { sym });
                target.set_style(style);
            }
        }

        if self.search_mode && inner.height >= 1 {
            let search_rect = Rect {
                x: inner.x,
                y: inner.y + inner.height - 1,
                width: inner.width,
                height: 1,
            };
            let field_w = (inner.width as usize).saturating_sub(14).max(4);
            let tail = self.search_input.visible_tail(field_w);
            let left_str = format!("/{tail}█");
            let right_str = " [⏎] Find  [Esc] ";
            let gap = (inner.width as usize)
                .saturating_sub(display_width(&left_str) + display_width(right_str));
            let line = Line::from(vec![
                Span::styled(
                    left_str,
                    Style::default().fg(Color::Black).bg(Color::Yellow),
                ),
                Span::styled(
                    " ".repeat(gap),
                    Style::default().fg(INK).bg(Color::Indexed(235)),
                ),
                Span::styled(
                    right_str,
                    Style::default().fg(MUTED).bg(Color::Indexed(235)),
                ),
            ]);
            frame.render_widget(Paragraph::new(line), search_rect);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_buffer(lines_text: &[&str], cols: u16, viewport_rows: u16) -> CopyBuffer {
        let mut lines = Vec::new();
        for text in lines_text {
            let mut row = Vec::with_capacity(cols as usize);
            let mut col = 0usize;
            for ch in text.chars() {
                if col >= cols as usize {
                    break;
                }
                row.push(CopyCell {
                    symbol: ch.to_string(),
                    style: Style::default(),
                    is_wide_continuation: false,
                });
                col += 1;
            }
            while col < cols as usize {
                row.push(CopyCell {
                    symbol: " ".to_string(),
                    style: Style::default(),
                    is_wide_continuation: false,
                });
                col += 1;
            }
            lines.push(row);
        }
        CopyBuffer {
            cols,
            viewport_rows,
            lines,
        }
    }

    #[test]
    fn supports_free_cursor_movements_and_char_line_block_yanks() {
        let buf = make_buffer(
            &[
                "alpha beta gamma",
                "second line Tiếng Việt",
                "third line here",
            ],
            30,
            3,
        );
        let mut cm = CopyModeState::enter(buf, 0, 0, 0);

        // Con trỏ di chuyển tự do sang cả vùng trống cuối dòng
        for _ in 0..25 {
            cm.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        }
        assert_eq!(cm.cursor.col, 25);

        // '$' nhảy tới cuối nội dung, '0' về 0, 'w' sang từ kế tiếp
        cm.handle_key(KeyEvent::new(KeyCode::Char('$'), KeyModifiers::NONE));
        assert_eq!(cm.cursor.col, 15);
        cm.handle_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
        cm.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        assert_eq!(cm.cursor.col, 6);

        // Chọn theo ký tự v từ "beta" sang dòng 2
        cm.handle_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE));
        cm.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        let outcome = cm.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert_eq!(
            outcome,
            CopyOutcome::Yank {
                text: "beta gamma\nsecond".into(),
                lines: 2
            }
        );

        // Chọn theo dòng V
        cm.selection = None;
        cm.cursor = Pos { line: 1, col: 0 };
        cm.handle_key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::NONE));
        cm.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(
            cm.extract_selected_text(),
            ("second line Tiếng Việt\nthird line here".into(), 2)
        );

        // Chọn khối Ctrl+v
        cm.selection = None;
        cm.cursor = Pos { line: 0, col: 0 };
        cm.handle_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL));
        cm.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        cm.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        cm.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        assert_eq!(cm.extract_selected_text(), ("alp\nsec".into(), 2));
    }

    #[test]
    fn searches_vietnamese_navigates_matches_and_esc_unselects_first() {
        let buf = make_buffer(
            &[
                "dòng 1 có Tiếng Việt",
                "dòng 2 bình thường",
                "dòng 3 lặp lại tiếng việt",
            ],
            32,
            2,
        );
        let mut cm = CopyModeState::enter(buf, 1, 0, 0);

        cm.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        assert!(cm.search_mode);
        for ch in "tiếng việt".chars() {
            cm.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        cm.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!cm.search_mode);
        assert_eq!(cm.matches.len(), 2);
        assert_eq!(cm.cursor.line, 2);

        cm.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert_eq!(cm.cursor.line, 0);

        // Esc lần 1 chỉ hủy selection nếu đang bôi đen, Esc lần 2 mới thoát
        cm.handle_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE));
        assert!(cm.selection.is_some());
        assert_eq!(
            cm.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            CopyOutcome::Stay
        );
        assert!(cm.selection.is_none());
        assert_eq!(
            cm.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            CopyOutcome::Exit
        );
    }
}
