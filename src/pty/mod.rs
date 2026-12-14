pub mod importer;
pub mod session;
pub mod terminal;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

fn xterm_modifier_code(mods: KeyModifiers) -> u8 {
    let mut code = 1u8;
    if mods.contains(KeyModifiers::SHIFT) {
        code += 1;
    }
    if mods.contains(KeyModifiers::ALT) {
        code += 2;
    }
    if mods.contains(KeyModifiers::CONTROL) {
        code += 4;
    }
    code
}

fn csi_key_with_mod(final_ch: char, mods: KeyModifiers) -> Vec<u8> {
    let m = xterm_modifier_code(mods);
    if m == 1 {
        format!("\x1b[{final_ch}").into_bytes()
    } else {
        format!("\x1b[1;{m}{final_ch}").into_bytes()
    }
}

fn tilde_key_with_mod(num: u8, mods: KeyModifiers) -> Vec<u8> {
    let m = xterm_modifier_code(mods);
    if m == 1 {
        format!("\x1b[{num}~").into_bytes()
    } else {
        format!("\x1b[{num};{m}~").into_bytes()
    }
}

/// Mã hóa sự kiện bàn phím `crossterm` thành chuỗi byte ANSI/UTF-8 gửi vào PTY.
/// Hỗ trợ trọn vẹn tiếng Việt UTF-8 từ `fcitx5-lotus`, `Shift+Tab`, `Alt+...` và `Ctrl+...`.
pub fn encode_key_event(event: KeyEvent, app_cursor: bool) -> Vec<u8> {
    let mods = event.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let alt = mods.contains(KeyModifiers::ALT);
    let shift = mods.contains(KeyModifiers::SHIFT);

    match event.code {
        KeyCode::Char(c) => {
            if ctrl {
                let lower = c.to_ascii_lowercase();
                let ctrl_byte = match lower {
                    'a'..='z' => Some((lower as u8) - b'a' + 1),
                    '@' | ' ' => Some(0x00),
                    '[' => Some(0x1b),
                    '\\' => Some(0x1c),
                    ']' => Some(0x1d),
                    '^' => Some(0x1e),
                    '_' | '/' => Some(0x1f),
                    _ => None,
                };
                if let Some(b) = ctrl_byte {
                    return if alt { vec![0x1b, b] } else { vec![b] };
                }
            }

            let mut utf8 = [0u8; 4];
            let s = c.encode_utf8(&mut utf8);
            if alt {
                let mut out = Vec::with_capacity(1 + s.len());
                out.push(0x1b);
                out.extend_from_slice(s.as_bytes());
                out
            } else {
                s.as_bytes().to_vec()
            }
        }
        KeyCode::Enter => {
            if shift || alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            }
        }
        KeyCode::Backspace => {
            if alt {
                b"\x1b\x7f".to_vec()
            } else if ctrl {
                b"\x08".to_vec()
            } else {
                b"\x7f".to_vec()
            }
        }
        KeyCode::Tab => {
            if shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        }
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => b"\x1b".to_vec(),
        KeyCode::Up => {
            if mods.is_empty() && app_cursor {
                b"\x1bOA".to_vec()
            } else {
                csi_key_with_mod('A', mods)
            }
        }
        KeyCode::Down => {
            if mods.is_empty() && app_cursor {
                b"\x1bOB".to_vec()
            } else {
                csi_key_with_mod('B', mods)
            }
        }
        KeyCode::Right => {
            if mods.is_empty() && app_cursor {
                b"\x1bOC".to_vec()
            } else {
                csi_key_with_mod('C', mods)
            }
        }
        KeyCode::Left => {
            if mods.is_empty() && app_cursor {
                b"\x1bOD".to_vec()
            } else {
                csi_key_with_mod('D', mods)
            }
        }
        KeyCode::Home => {
            if mods.is_empty() && app_cursor {
                b"\x1bOH".to_vec()
            } else {
                csi_key_with_mod('H', mods)
            }
        }
        KeyCode::End => {
            if mods.is_empty() && app_cursor {
                b"\x1bOF".to_vec()
            } else {
                csi_key_with_mod('F', mods)
            }
        }
        KeyCode::Insert => tilde_key_with_mod(2, mods),
        KeyCode::Delete => tilde_key_with_mod(3, mods),
        KeyCode::PageUp => tilde_key_with_mod(5, mods),
        KeyCode::PageDown => tilde_key_with_mod(6, mods),
        KeyCode::F(n) => {
            let m = xterm_modifier_code(mods);
            match n {
                1..=4 => {
                    let final_ch = (b'P' + (n - 1)) as char;
                    if m == 1 {
                        format!("\x1bO{final_ch}").into_bytes()
                    } else {
                        format!("\x1b[1;{m}{final_ch}").into_bytes()
                    }
                }
                5 => tilde_key_with_mod(15, mods),
                6..=10 => tilde_key_with_mod(17 + (n - 6), mods),
                11 | 12 => tilde_key_with_mod(23 + (n - 11), mods),
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// Mã hóa văn bản dán vào PTY (bọc Bracketed Paste khi terminal con bật chế độ này).
pub fn encode_paste(text: &str, bracketed_paste: bool) -> Vec<u8> {
    if bracketed_paste {
        let mut out = Vec::with_capacity(text.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(text.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        text.as_bytes().to_vec()
    }
}

fn mouse_btn_code(btn: MouseButton) -> u8 {
    match btn {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

/// Mã hóa sự kiện chuột vào PTY khi tiến trình con (`agy`) đăng ký mouse tracking.
pub fn encode_mouse_event(
    event: MouseEvent,
    col_1based: u16,
    row_1based: u16,
    mode: MouseProtocolMode,
    encoding: MouseProtocolEncoding,
) -> Option<Vec<u8>> {
    if mode == MouseProtocolMode::None {
        return None;
    }

    let (base_code, is_release, is_motion) = match event.kind {
        MouseEventKind::Down(b) => (mouse_btn_code(b), false, false),
        MouseEventKind::Up(b) => {
            if mode == MouseProtocolMode::Press {
                return None;
            }
            (mouse_btn_code(b), true, false)
        }
        MouseEventKind::Drag(b) => {
            if !matches!(
                mode,
                MouseProtocolMode::ButtonMotion | MouseProtocolMode::AnyMotion
            ) {
                return None;
            }
            (mouse_btn_code(b) + 32, false, true)
        }
        MouseEventKind::Moved => {
            if mode != MouseProtocolMode::AnyMotion {
                return None;
            }
            (35, false, true)
        }
        MouseEventKind::ScrollUp => (64, false, false),
        MouseEventKind::ScrollDown => (65, false, false),
        MouseEventKind::ScrollLeft => (66, false, false),
        MouseEventKind::ScrollRight => (67, false, false),
    };

    let mut code = base_code;
    if event.modifiers.contains(KeyModifiers::SHIFT) {
        code |= 4;
    }
    if event.modifiers.contains(KeyModifiers::ALT) {
        code |= 8;
    }
    if event.modifiers.contains(KeyModifiers::CONTROL) {
        code |= 16;
    }

    match encoding {
        MouseProtocolEncoding::Sgr => {
            let suffix = if is_release { 'm' } else { 'M' };
            Some(format!("\x1b[<{code};{col_1based};{row_1based}{suffix}").into_bytes())
        }
        MouseProtocolEncoding::Default | MouseProtocolEncoding::Utf8 => {
            let cb = if is_release && !is_motion { 3 } else { code } + 32;
            let cx = (col_1based.min(223) as u8) + 32;
            let cy = (row_1based.min(223) as u8) + 32;
            Some(vec![0x1b, b'[', b'M', cb, cx, cy])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_keys_including_vietnamese_shift_tab_and_arrows() {
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Char('ế'), KeyModifiers::NONE), false),
            "ế".as_bytes()
        );
        assert_eq!(
            encode_key_event(
                KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL),
                false
            ),
            vec![0x16]
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT), false),
            b"\x1b[Z"
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT), false),
            b"\x1b\r"
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), true),
            b"\x1bOA"
        );
        assert_eq!(
            encode_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), false),
            b"\x1b[A"
        );
    }

    #[test]
    fn encodes_bracketed_paste_and_sgr_mouse() {
        assert_eq!(
            encode_paste("xin chào", true),
            b"\x1b[200~xin ch\xc3\xa0o\x1b[201~"
        );

        let down = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            encode_mouse_event(
                down,
                4,
                2,
                MouseProtocolMode::ButtonMotion,
                MouseProtocolEncoding::Sgr
            ),
            Some(b"\x1b[<0;4;2M".to_vec())
        );

        assert_eq!(
            encode_mouse_event(
                down,
                4,
                2,
                MouseProtocolMode::None,
                MouseProtocolEncoding::Sgr
            ),
            None
        );
    }
}
