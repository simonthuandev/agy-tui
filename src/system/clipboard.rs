use std::io::Write;
use std::process::{Command, Stdio};

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Mã hóa Base64 chuẩn RFC 4648 không phụ thuộc crate ngoài.
pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(BASE64_TABLE[(triple >> 18) & 0x3f] as char);
        out.push(BASE64_TABLE[(triple >> 12) & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            BASE64_TABLE[(triple >> 6) & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64_TABLE[triple & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

/// Tạo chuỗi escape OSC 52 để đồng bộ clipboard qua Kitty, `tmux` (`set-clipboard on`) hoặc SSH.
pub fn format_osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64_encode(text.as_bytes()))
}

fn pipe_clipboard_cmd(program: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(text.as_bytes()).is_err() {
            let _ = child.wait();
            return false;
        }
        // Đóng stdin trước khi chờ để wl-copy nhận EOF ngay lập tức.
        drop(stdin);
    }

    child.wait().is_ok_and(|st| st.success())
}

/// Copy văn bản vào clipboard hệ thống qua `wl-copy` (hoặc fallback `xclip`).
/// Luôn đóng `stdout`/`stderr` bằng `Stdio::null()` để daemon nền của `wl-copy` không làm treo TUI.
pub fn copy_to_clipboard(text: &str) -> bool {
    if pipe_clipboard_cmd("wl-copy", &[], text) {
        return true;
    }
    pipe_clipboard_cmd("xclip", &["-selection", "clipboard"], text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_rfc4648_base64_and_osc52() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(
            base64_encode("Tiếng Việt".as_bytes()),
            "VGnhur9uZyBWaeG7h3Q="
        );
        assert_eq!(format_osc52("hi"), "\x1b]52;c;aGk=\x07");
    }
}
