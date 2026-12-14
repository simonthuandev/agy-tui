use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::num::NonZeroU16;

pub const SCROLLBACK_LEN: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyCell {
    pub symbol: String,
    pub style: Style,
    pub is_wide_continuation: bool,
}

#[derive(Debug, Clone)]
pub struct CopyBuffer {
    pub cols: u16,
    pub viewport_rows: u16,
    pub lines: Vec<Vec<CopyCell>>,
}

/// Lớp bọc bộ giả lập VT (`vt100::Parser`) kèm bộ nhớ cuộn 10.000 dòng.
/// Mọi mã gọi bên ngoài chỉ tương tác qua struct này để dễ thay backend sau này nếu cần.
pub struct VtTerminal {
    parser: vt100::Parser,
    rows: u16,
    cols: u16,
}

fn nz_u16(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap_or(NonZeroU16::MIN)
}

impl VtTerminal {
    pub fn new(rows: u16, cols: u16) -> Self {
        let safe_rows = rows.max(1);
        let safe_cols = cols.max(1);
        Self {
            parser: vt100::Parser::new(nz_u16(safe_rows), nz_u16(safe_cols), SCROLLBACK_LEN),
            rows: safe_rows,
            cols: safe_cols,
        }
    }

    pub fn process(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub fn set_size(&mut self, rows: u16, cols: u16) {
        let safe_rows = rows.max(1);
        let safe_cols = cols.max(1);
        if safe_rows != self.rows || safe_cols != self.cols {
            self.rows = safe_rows;
            self.cols = safe_cols;
            self.parser
                .screen_mut()
                .set_size(nz_u16(safe_rows), nz_u16(safe_cols));
        }
    }

    #[allow(dead_code)]
    pub fn size(&self) -> (u16, u16) {
        (self.rows, self.cols)
    }

    pub fn screen_text(&self) -> String {
        self.parser.screen().contents()
    }

    pub fn cursor_position(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    pub fn hide_cursor(&self) -> bool {
        self.parser.screen().hide_cursor()
    }

    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    pub fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    pub fn mouse_protocol_mode(&self) -> vt100::MouseProtocolMode {
        self.parser.screen().mouse_protocol_mode()
    }

    pub fn mouse_protocol_encoding(&self) -> vt100::MouseProtocolEncoding {
        self.parser.screen().mouse_protocol_encoding()
    }

    pub fn scrollback(&self) -> usize {
        self.parser.screen().scrollback()
    }

    pub fn scroll_up(&mut self, lines: usize) {
        let next = self.scrollback().saturating_add(lines);
        self.parser.screen_mut().set_scrollback(next);
    }

    pub fn scroll_down(&mut self, lines: usize) {
        let next = self.scrollback().saturating_sub(lines);
        self.parser.screen_mut().set_scrollback(next);
    }

    pub fn reset_scrollback(&mut self) {
        if self.scrollback() > 0 {
            self.parser.screen_mut().set_scrollback(0);
        }
    }

    /// Đọc toàn bộ lưới ký tự đang hiển thị sang buffer của `ratatui` (hỗ trợ TrueColor, 256-màu, ký tự rộng).
    pub fn render_to_buffer(&self, area: Rect, buf: &mut Buffer) {
        let screen = self.parser.screen();
        let (s_rows, s_cols) = screen.size();
        let draw_rows = area.height.min(s_rows.get());
        let draw_cols = area.width.min(s_cols.get());

        for r in 0..draw_rows {
            for c in 0..draw_cols {
                let Some(cell) = screen.cell(r, c) else {
                    continue;
                };
                let Some(target) = buf.cell_mut((area.x + c, area.y + r)) else {
                    continue;
                };

                let extracted = extract_cell(cell);
                if extracted.is_wide_continuation {
                    target.reset();
                    target.set_diff_option(CellDiffOption::Skip);
                    target.set_style(extracted.style);
                    continue;
                }

                target.set_symbol(&extracted.symbol);
                target.set_style(extracted.style);
            }
        }
    }

    /// Chụp nhanh toàn bộ các dòng trong bộ nhớ cuộn (scrollback + viewport hiện tại)
    /// theo thứ tự từ trên xuống dưới để phục vụ Copy Mode mà không giữ Mutex của PTY.
    pub fn snapshot_all_lines(&mut self) -> CopyBuffer {
        let prev_sb = self.scrollback();
        self.parser.screen_mut().set_scrollback(usize::MAX);
        let max_sb = self.parser.screen().scrollback();

        let rows = self.rows.max(1) as usize;
        let cols = self.cols.max(1) as usize;
        let total = max_sb + rows;
        let mut lines = Vec::with_capacity(total);

        let mut cursor_line = 0usize;
        while cursor_line < total {
            let desired_sb = (total - cursor_line).saturating_sub(rows).min(max_sb);
            self.parser.screen_mut().set_scrollback(desired_sb);
            let screen = self.parser.screen();
            let actual_sb = screen.scrollback();
            let top_global = max_sb.saturating_sub(actual_sb);
            let start_r = cursor_line.saturating_sub(top_global);
            if start_r >= rows {
                break;
            }

            for r in start_r..rows {
                if cursor_line >= total {
                    break;
                }
                let mut row_cells = Vec::with_capacity(cols);
                for c in 0..cols {
                    if let Some(cell) = screen.cell(r as u16, c as u16) {
                        row_cells.push(extract_cell(cell));
                    } else {
                        row_cells.push(CopyCell {
                            symbol: " ".to_string(),
                            style: Style::default(),
                            is_wide_continuation: false,
                        });
                    }
                }
                lines.push(row_cells);
                cursor_line += 1;
            }
        }

        self.parser.screen_mut().set_scrollback(prev_sb);
        CopyBuffer {
            cols: cols as u16,
            viewport_rows: rows as u16,
            lines,
        }
    }
}

fn extract_cell(cell: &vt100::Cell) -> CopyCell {
    let style = cell_style(cell);
    let is_wide_continuation = cell.is_wide_continuation();
    let sym = cell.contents();
    let symbol = if is_wide_continuation {
        String::new()
    } else if sym.is_empty() {
        " ".to_string()
    } else {
        sym.to_string()
    };
    CopyCell {
        symbol,
        style,
        is_wide_continuation,
    }
}

fn map_color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn cell_style(cell: &vt100::Cell) -> Style {
    let mut style = Style::default()
        .fg(map_color(cell.fgcolor()))
        .bg(map_color(cell.bgcolor()));

    let mut mods = Modifier::empty();
    if cell.bold() {
        mods |= Modifier::BOLD;
    }
    if cell.italic() {
        mods |= Modifier::ITALIC;
    }
    if cell.underline() {
        mods |= Modifier::UNDERLINED;
    }
    if cell.inverse() {
        mods |= Modifier::REVERSED;
    }
    if !mods.is_empty() {
        style = style.add_modifier(mods);
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn renders_truecolor_vietnamese_and_scrollback_clamping() {
        let mut vt = VtTerminal::new(5, 30);
        vt.process(b"\x1b[1;38;2;120;200;255mTi\xe1\xba\xbfng Vi\xe1\xbb\x87t\x1b[0m\r\n");
        for i in 1..=10 {
            vt.process(format!("line {i}\r\n").as_bytes());
        }

        let backend = TestBackend::new(30, 5);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| {
            let area = f.area();
            vt.render_to_buffer(area, f.buffer_mut());
        })
        .unwrap();

        let buf = term.backend().buffer();
        let last_nonempty: String = (0..30).map(|x| buf[(x, 3)].symbol()).collect();
        assert!(last_nonempty.contains("line 10"));

        vt.scroll_up(50);
        assert!(vt.scrollback() > 0);
        term.draw(|f| {
            let area = f.area();
            vt.render_to_buffer(area, f.buffer_mut());
        })
        .unwrap();
        vt.scroll_down(3);
        vt.reset_scrollback();
        assert_eq!(vt.scrollback(), 0);

        vt.set_size(8, 40);
        assert_eq!(vt.size(), (8, 40));
    }

    #[test]
    fn snapshots_entire_scrollback_in_exact_chronological_order() {
        let mut vt = VtTerminal::new(5, 24);
        for i in 0..25 {
            vt.process(format!("ROW_{i:02}\r\n").as_bytes());
        }
        vt.scroll_up(3);

        let snap = vt.snapshot_all_lines();
        // Khôi phục đúng scrollback trước khi chụp
        assert_eq!(vt.scrollback(), 3);

        let text_lines: Vec<String> = snap
            .lines
            .iter()
            .map(|row| {
                row.iter()
                    .map(|c| c.symbol.as_str())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .filter(|s| !s.is_empty())
            .collect();

        let expected: Vec<String> = (0..25).map(|i| format!("ROW_{i:02}")).collect();
        assert_eq!(text_lines, expected);
    }
}
