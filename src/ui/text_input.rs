use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Tính bề rộng hiển thị theo cột terminal (tính đúng tiếng Việt tổ hợp và ký tự rộng/emoji).
pub fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Cắt chuỗi theo đúng ranh giới grapheme để không vượt quá `max_cols` cột, thêm `…` nếu bị cắt.
pub fn truncate_text(s: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if display_width(s) <= max_cols {
        return s.to_string();
    }
    if max_cols == 1 {
        return "…".to_string();
    }

    let limit = max_cols - 1;
    let mut out = String::new();
    let mut width = 0usize;
    for g in s.graphemes(true) {
        let gw = display_width(g);
        if width + gw > limit {
            break;
        }
        out.push_str(g);
        width += gw;
    }
    out.push('…');
    out
}

/// Căn chỉnh chuỗi vừa khít `width` cột (cắt nếu dư, đệm dấu cách nếu thiếu).
pub fn pad_text(s: &str, width: usize) -> String {
    let cut = truncate_text(s, width);
    let gap = width.saturating_sub(display_width(&cut));
    if gap == 0 {
        cut
    } else {
        format!("{cut}{}", " ".repeat(gap))
    }
}

/// Ô nhập liệu an toàn tuyệt đối với chuỗi Unicode / tiếng Việt (`fcitx5-lotus`),
/// đánh chỉ mục con trỏ theo grapheme cluster thay vì byte offset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub struct TextInput {
    value: String,
    cursor: usize,
}

#[allow(dead_code)]
impl TextInput {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_value(s: impl Into<String>) -> Self {
        let value = s.into().replace(['\r', '\n'], " ");
        let cursor = value.graphemes(true).count();
        Self { value, cursor }
    }

    pub fn as_str(&self) -> &str {
        &self.value
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn clear(&mut self) {
        self.value.clear();
        self.cursor = 0;
    }

    fn grapheme_count(&self) -> usize {
        self.value.graphemes(true).count()
    }

    fn byte_index_at_grapheme(&self, grapheme_idx: usize) -> usize {
        if grapheme_idx == 0 {
            return 0;
        }
        self.value
            .grapheme_indices(true)
            .nth(grapheme_idx)
            .map(|(idx, _)| idx)
            .unwrap_or(self.value.len())
    }

    pub fn insert_char(&mut self, ch: char) {
        if ch == '\r' || ch == '\n' || ch.is_control() {
            return;
        }
        let byte_idx = self.byte_index_at_grapheme(self.cursor);
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        self.value.insert_str(byte_idx, s);
        let target_byte = byte_idx + s.len();
        self.cursor = self
            .value
            .grapheme_indices(true)
            .take_while(|(idx, _)| *idx < target_byte)
            .count();
    }

    pub fn insert_str(&mut self, s: &str) {
        let clean: String = s
            .chars()
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
        if clean.is_empty() {
            return;
        }
        let byte_idx = self.byte_index_at_grapheme(self.cursor);
        self.value.insert_str(byte_idx, &clean);
        let target_byte = byte_idx + clean.len();
        self.cursor = self
            .value
            .grapheme_indices(true)
            .take_while(|(idx, _)| *idx < target_byte)
            .count();
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = self.byte_index_at_grapheme(self.cursor - 1);
        let end = self.byte_index_at_grapheme(self.cursor);
        self.value.replace_range(start..end, "");
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        let count = self.grapheme_count();
        if self.cursor >= count {
            return;
        }
        let start = self.byte_index_at_grapheme(self.cursor);
        let end = self.byte_index_at_grapheme(self.cursor + 1);
        self.value.replace_range(start..end, "");
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        let count = self.grapheme_count();
        if self.cursor < count {
            self.cursor += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.grapheme_count();
    }

    pub fn delete_word_back(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let graphemes: Vec<&str> = self.value.graphemes(true).collect();
        let mut idx = self.cursor.min(graphemes.len());
        while idx > 0 && graphemes[idx - 1].chars().all(char::is_whitespace) {
            idx -= 1;
        }
        while idx > 0 && !graphemes[idx - 1].chars().all(char::is_whitespace) {
            idx -= 1;
        }
        let start = self.byte_index_at_grapheme(idx);
        let end = self.byte_index_at_grapheme(self.cursor);
        self.value.replace_range(start..end, "");
        self.cursor = idx;
    }

    pub fn clear_to_start(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = self.byte_index_at_grapheme(self.cursor);
        self.value.replace_range(0..end, "");
        self.cursor = 0;
    }

    /// Trả về chuỗi đuôi vừa vặn trong `max_cols` cột quanh/kết thúc tại con trỏ.
    pub fn visible_tail(&self, max_cols: usize) -> String {
        if max_cols == 0 || self.value.is_empty() {
            return String::new();
        }
        let (before, at, after) = self.viewport_parts(max_cols);
        let mut combined = before;
        if self.cursor < self.grapheme_count() {
            combined.push_str(&at);
            combined.push_str(&after);
        }
        combined
    }

    /// Chia phần hiển thị vừa `max_cols` cột thành `(before_cursor, at_cursor, after_cursor)`
    /// để render con trỏ chính xác kể cả khi di chuyển vào giữa chuỗi tiếng Việt.
    pub fn viewport_parts(&self, max_cols: usize) -> (String, String, String) {
        let graphemes: Vec<&str> = self.value.graphemes(true).collect();
        let cur = self.cursor.min(graphemes.len());
        if max_cols == 0 {
            return (String::new(), String::new(), String::new());
        }

        let at_str = graphemes.get(cur).copied().unwrap_or(" ");
        let at_w = display_width(at_str).max(1);
        let mut used = at_w.min(max_cols);

        // Ưu tiên lấy phần trước con trỏ, rồi nới dần về hai phía trong giới hạn `max_cols`.
        let mut start = cur;
        while start > 0 {
            let gw = display_width(graphemes[start - 1]);
            if used + gw > max_cols {
                break;
            }
            used += gw;
            start -= 1;
        }

        let mut end = (cur + 1).min(graphemes.len());
        while end < graphemes.len() {
            let gw = display_width(graphemes[end]);
            if used + gw > max_cols {
                break;
            }
            used += gw;
            end += 1;
        }

        let before = graphemes[start..cur].concat();
        let at = if cur < graphemes.len() {
            graphemes[cur].to_string()
        } else {
            " ".to_string()
        };
        let after = if cur + 1 < end {
            graphemes[cur + 1..end].concat()
        } else {
            String::new()
        };
        (before, at, after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_vietnamese_grapheme_editing_safely() {
        let mut input = TextInput::new();
        for ch in "Tiếng Việt".chars() {
            input.insert_char(ch);
        }
        assert_eq!(input.as_str(), "Tiếng Việt");
        assert_eq!(input.cursor(), 10);

        // Xóa chữ 't', rồi chèn 't' lại, di chuyển về giữa và chèn thêm
        input.backspace();
        assert_eq!(input.as_str(), "Tiếng Việ");
        input.insert_char('t');
        input.move_home();
        for _ in 0..5 {
            input.move_right();
        }
        input.insert_str(" mới");
        assert_eq!(input.as_str(), "Tiếng mới Việt");

        input.move_end();
        input.delete_word_back();
        assert_eq!(input.as_str(), "Tiếng mới ");

        input.clear_to_start();
        assert_eq!(input.as_str(), "");
    }

    #[test]
    fn truncates_and_pads_multibyte_and_emoji_widths() {
        assert_eq!(truncate_text("Tiếng Việt", 10), "Tiếng Việt");
        assert_eq!(truncate_text("Tiếng Việt dài quá", 8), "Tiếng V…");
        assert_eq!(pad_text("abc", 5), "abc  ");
        assert!(display_width(&truncate_text("🚀 Dự án", 6)) <= 6);
    }
}
