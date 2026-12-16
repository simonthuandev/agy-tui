use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::num::NonZeroU16;

pub const SCROLLBACK_LEN: usize = 10_000;
const MAX_PASSTHROUGH_QUEUE: usize = 64;
const MAX_PENDING_OSC_LEN: usize = 16_384;

fn is_notification_osc(payload: &[u8]) -> bool {
    (payload.starts_with(b"9;") && !payload.starts_with(b"9;4;"))
        || payload.starts_with(b"99;")
        || payload.starts_with(b"777;notify;")
}

/// Bọc chuỗi escape OSC cho `tmux` (`\x1bPtmux;...\x1b\\`) khi chạy bên trong `tmux`.
/// Tín hiệu chuông độc lập `BEL` (`\x07`) được giữ nguyên vì `tmux` tự xử lý trực tiếp.
pub fn format_passthrough_for_terminal(seq: &[u8], in_tmux: bool) -> Vec<u8> {
    if !in_tmux || seq == [0x07] {
        return seq.to_vec();
    }
    let mut out = Vec::with_capacity(seq.len() + 16);
    out.extend_from_slice(b"\x1bPtmux;");
    for &b in seq {
        if b == 0x1b {
            out.push(0x1b);
        }
        out.push(b);
    }
    out.extend_from_slice(b"\x1b\\");
    out
}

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
    pending_esc: Vec<u8>,
    pending_passthrough: Vec<Vec<u8>>,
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
            pending_esc: Vec::new(),
            pending_passthrough: Vec::new(),
        }
    }

    fn push_passthrough(&mut self, seq: Vec<u8>) {
        if self.pending_passthrough.len() >= MAX_PASSTHROUGH_QUEUE {
            self.pending_passthrough.remove(0);
        }
        self.pending_passthrough.push(seq);
    }

    pub fn take_passthrough(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.pending_passthrough)
    }

    pub fn process(&mut self, bytes: &[u8]) {
        let owned;
        let data: &[u8] = if self.pending_esc.is_empty() {
            bytes
        } else {
            let mut buf = std::mem::take(&mut self.pending_esc);
            buf.extend_from_slice(bytes);
            owned = buf;
            &owned
        };

        let mut chunk_start = 0usize;
        let mut i = 0usize;

        while i < data.len() {
            let Some(rel) = data[i..].iter().position(|&b| b == 0x1b || b == 0x07) else {
                break;
            };
            i += rel;

            if data[i] == 0x07 {
                // BEL độc lập (không nằm cuối chuỗi OSC): chuyển tiếp ra terminal mẹ.
                self.push_passthrough(vec![0x07]);
                i += 1;
                continue;
            }

            if i + 1 >= data.len() {
                if chunk_start < i {
                    self.parser.process(&data[chunk_start..i]);
                }
                self.pending_esc.extend_from_slice(&data[i..]);
                return;
            }

            if data[i + 1] == b'[' {
                let mut j = i + 2;
                while j < data.len() && matches!(data[j], 0x20..=0x3f) {
                    j += 1;
                }

                if j >= data.len() {
                    if j - i < 32 {
                        if chunk_start < i {
                            self.parser.process(&data[chunk_start..i]);
                        }
                        self.pending_esc.extend_from_slice(&data[i..]);
                        return;
                    }
                    i = j;
                    continue;
                }

                let final_byte = data[j];
                let param_bytes = &data[i + 2..j];
                if matches!(final_byte, b'Z' | b'I')
                    && matches!(final_byte, 0x40..=0x7e)
                    && param_bytes.iter().all(|b| b.is_ascii_digit())
                {
                    if chunk_start < i {
                        self.parser.process(&data[chunk_start..i]);
                    }
                    let n = if param_bytes.is_empty() {
                        1
                    } else {
                        std::str::from_utf8(param_bytes)
                            .ok()
                            .and_then(|s| s.parse::<u16>().ok())
                            .unwrap_or(u16::MAX)
                            .max(1)
                    };
                    let (_, cur_col) = self.parser.screen().cursor_position();
                    let target_col = if final_byte == b'Z' {
                        let first_stop = if cur_col % 8 == 0 {
                            cur_col.saturating_sub(8)
                        } else {
                            cur_col - (cur_col % 8)
                        };
                        first_stop.saturating_sub((n - 1).saturating_mul(8))
                    } else {
                        let max_col = self.cols.saturating_sub(1);
                        ((cur_col / 8).saturating_add(n).saturating_mul(8)).min(max_col)
                    };
                    let cha = format!("\x1b[{}G", target_col + 1);
                    self.parser.process(cha.as_bytes());
                    i = j + 1;
                    chunk_start = i;
                } else {
                    i = j + 1;
                }
            } else if data[i + 1] == b']' {
                let mut j = i + 2;
                let mut found: Option<(usize, usize)> = None;
                let mut need_more = false;
                while j < data.len() {
                    if data[j] == 0x07 {
                        found = Some((j, j + 1));
                        break;
                    }
                    if data[j] == 0x1b {
                        if j + 1 >= data.len() {
                            need_more = true;
                            break;
                        }
                        if data[j + 1] == b'\\' {
                            found = Some((j, j + 2));
                            break;
                        }
                        j += 2;
                        continue;
                    }
                    j += 1;
                }
                if j >= data.len() {
                    need_more = true;
                }

                if let Some((payload_end, osc_end)) = found {
                    if is_notification_osc(&data[i + 2..payload_end]) {
                        if chunk_start < i {
                            self.parser.process(&data[chunk_start..i]);
                        }
                        self.push_passthrough(data[i..osc_end].to_vec());
                        i = osc_end;
                        chunk_start = i;
                    } else {
                        // OSC không phải thông báo (vd OSC 0/2, OSC 8, OSC 9;4;): đi qua parser
                        // và bỏ qua byte kết thúc 0x07 để tránh nhận nhầm thành BEL độc lập.
                        i = osc_end;
                    }
                } else if need_more && data.len() - i < MAX_PENDING_OSC_LEN {
                    if chunk_start < i {
                        self.parser.process(&data[chunk_start..i]);
                    }
                    self.pending_esc.extend_from_slice(&data[i..]);
                    return;
                } else {
                    i += 2;
                }
            } else {
                i += 2;
            }
        }

        if chunk_start < data.len() {
            self.parser.process(&data[chunk_start..]);
        }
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

    #[test]
    fn handles_cbt_and_cht_including_split_chunks() {
        let mut vt = VtTerminal::new(5, 60);

        // Đưa con trỏ tới cột 35 rồi phát CSI 4Z -> phải lùi về tab stop cột 8
        vt.process(b"\x1b[1;36H");
        assert_eq!(vt.cursor_position(), (0, 35));
        vt.process(b"\x1b[4Z");
        assert_eq!(vt.cursor_position(), (0, 8));

        // Đảm bảo text bên phải không bị ghi đè khi viết tiếp từ cột 8
        vt.process(b"\x1b[1;36HKEEP");
        vt.process(b"\x1b[1;36H\x1b[4ZX");
        let row0 = vt.screen_text();
        let line0 = row0.lines().next().unwrap_or("");
        assert!(
            line0.contains("X") && line0.contains("KEEP"),
            "line0: {line0:?}"
        );

        // Từ cột 16 lùi 1 tab (\x1b[Z) -> cột 8
        vt.process(b"\x1b[2;17H\x1b[Z");
        assert_eq!(vt.cursor_position(), (1, 8));

        // Từ cột 3 tiến 2 tab (\x1b[2I) -> cột 16
        vt.process(b"\x1b[3;4H\x1b[2I");
        assert_eq!(vt.cursor_position(), (2, 16));

        // Bị tách chunk ngay giữa chuỗi CSI \x1b[ | 4Z
        vt.process(b"\x1b[4;36H\x1b[");
        vt.process(b"4Z");
        assert_eq!(vt.cursor_position(), (3, 8));
    }

    #[test]
    fn intercepts_notification_oscs_and_standalone_bel_without_false_positives() {
        let mut vt = VtTerminal::new(5, 40);

        // OSC 0 đổi tiêu đề và OSC 9;4; progress KHÔNG được bắt nhầm (kể cả byte 0x07 cuối).
        vt.process(b"\x1b]0;Window Title\x07\x1b]9;4;1;50\x07Hello");
        assert!(vt.take_passthrough().is_empty());
        assert!(vt.screen_text().contains("Hello"));

        // Đủ 3 chuẩn OSC thông báo + BEL độc lập + tách qua nhiều chunk
        vt.process(b"\x1b]9;Done\x07");
        vt.process(b"\x1b]99;i=1:p=body;Hello\x1b");
        vt.process(b"\\Mid");
        vt.process(b"\x1b]777;notify;Title;Body\x07");
        vt.process(b"\x07Tail");

        let captured = vt.take_passthrough();
        assert_eq!(
            captured,
            vec![
                b"\x1b]9;Done\x07".to_vec(),
                b"\x1b]99;i=1:p=body;Hello\x1b\\".to_vec(),
                b"\x1b]777;notify;Title;Body\x07".to_vec(),
                b"\x07".to_vec(),
            ]
        );
        assert!(vt.take_passthrough().is_empty());

        let text = vt.screen_text();
        assert!(text.contains("Mid") && text.contains("Tail"), "{text:?}");
    }

    #[test]
    fn wraps_osc_for_tmux_passthrough_and_leaves_bel_raw() {
        assert_eq!(
            format_passthrough_for_terminal(b"\x1b]9;Hi\x07", false),
            b"\x1b]9;Hi\x07"
        );
        assert_eq!(
            format_passthrough_for_terminal(b"\x1b]9;Hi\x07", true),
            b"\x1bPtmux;\x1b\x1b]9;Hi\x07\x1b\\"
        );
        assert_eq!(
            format_passthrough_for_terminal(b"\x1b]99;i=1;Hi\x1b\\", true),
            b"\x1bPtmux;\x1b\x1b]99;i=1;Hi\x1b\x1b\\\x1b\\"
        );
        assert_eq!(format_passthrough_for_terminal(b"\x07", true), b"\x07");
    }
}
