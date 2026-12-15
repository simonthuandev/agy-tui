use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Result;
use chrono::Local;

use crate::config::AppPaths;
use crate::data::is_valid_uuid;

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub const IMAGE_MIMES: &[(&str, &str, &str)] = &[
    ("image/png", "png", "PNG"),
    ("image/jpeg", "jpg", "JPEG"),
    ("image/webp", "webp", "WebP"),
    ("image/gif", "gif", "GIF"),
    ("image/bmp", "bmp", "BMP"),
];

const IMAGE_FILE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipFileEntry {
    pub path: PathBuf,
    pub size_label: String,
    pub is_image: bool,
}

#[derive(Debug, Clone)]
pub enum ClipboardContent {
    Image {
        bytes: Vec<u8>,
        ext: String,
        label: String,
    },
    Files {
        entries: Vec<ClipFileEntry>,
    },
    Empty {
        detected_mimes: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardBackend {
    WlPaste,
    Xclip,
}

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

pub fn format_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

fn needs_shell_quoting(s: &str) -> bool {
    s.chars().any(|ch| {
        ch.is_whitespace()
            || matches!(
                ch,
                '"' | '\''
                    | '\\'
                    | '$'
                    | '`'
                    | '!'
                    | '*'
                    | '?'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | ';'
                    | '&'
                    | '|'
                    | '<'
                    | '>'
            )
    })
}

/// Định dạng danh sách đường dẫn an toàn (quote khi chứa khoảng trắng hoặc ký tự shell đặc biệt)
/// để dán trực tiếp vào khung nhập của `agy`.
pub fn format_paths_for_prompt<P: AsRef<Path>>(paths: &[P]) -> String {
    let mut formatted = Vec::new();
    for raw in paths {
        let s = raw.as_ref().to_string_lossy();
        let p = s.trim();
        if p.is_empty() {
            continue;
        }
        if needs_shell_quoting(p) {
            let escaped = p.replace('\\', "\\\\").replace('"', "\\\"");
            formatted.push(format!("\"{escaped}\""));
        } else {
            formatted.push(p.to_string());
        }
    }
    if formatted.is_empty() {
        String::new()
    } else {
        format!("{} ", formatted.join(" "))
    }
}

pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| IMAGE_FILE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Giải mã URI `file:///...` hoặc `file://localhost/...` thành đường dẫn cục bộ (hỗ trợ UTF-8 %XX).
pub fn uri_to_local_path(uri: &str) -> Option<PathBuf> {
    let trimmed = uri.trim();
    let rest = trimmed.strip_prefix("file://")?;
    let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path_part.starts_with('/') {
        return None;
    }

    let raw = path_part.as_bytes();
    let mut decoded = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let (Some(hi), Some(lo)) = (hex_val(raw[i + 1]), hex_val(raw[i + 2])) {
                decoded.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        decoded.push(raw[i]);
        i += 1;
    }

    let s = String::from_utf8(decoded).ok()?;
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(local) = uri_to_local_path(line) {
            if local.exists() {
                paths.push(fs::canonicalize(&local).unwrap_or(local));
            }
        }
    }
    paths
}

pub fn parse_plain_paths(text: &str) -> Vec<PathBuf> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return Vec::new();
    }

    let mut resolved = Vec::with_capacity(lines.len());
    for mut line in lines {
        let bytes = line.as_bytes();
        if bytes.len() >= 2
            && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
                || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
        {
            line = &line[1..line.len() - 1];
        }
        if line.is_empty() {
            return Vec::new();
        }
        let p = Path::new(line);
        if !p.exists() {
            return Vec::new();
        }
        resolved.push(fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
    }
    resolved
}

fn list_clipboard_mimes() -> Option<(ClipboardBackend, Vec<String>)> {
    if let Ok(out) = Command::new("wl-paste")
        .arg("--list-types")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        if out.status.success() {
            let mimes = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToString::to_string)
                .collect();
            return Some((ClipboardBackend::WlPaste, mimes));
        }
    }

    if let Ok(out) = Command::new("xclip")
        .args(["-selection", "clipboard", "-o", "-t", "TARGETS"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        if out.status.success() {
            let mimes = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToString::to_string)
                .collect();
            return Some((ClipboardBackend::Xclip, mimes));
        }
    }

    None
}

fn read_clipboard_bytes(backend: ClipboardBackend, mime: &str) -> Vec<u8> {
    let out = match backend {
        ClipboardBackend::WlPaste => Command::new("wl-paste")
            .args(["--no-newline", "--type", mime])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output(),
        ClipboardBackend::Xclip => Command::new("xclip")
            .args(["-selection", "clipboard", "-o", "-t", mime])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output(),
    };
    match out {
        Ok(res) if res.status.success() => res.stdout,
        _ => Vec::new(),
    }
}

fn build_file_entries(paths: Vec<PathBuf>) -> Vec<ClipFileEntry> {
    paths
        .into_iter()
        .map(|path| {
            let size_label = if path.is_dir() {
                "dir".to_string()
            } else {
                fs::metadata(&path)
                    .map(|m| format_bytes(m.len()))
                    .unwrap_or_else(|_| "?".to_string())
            };
            let is_image = path.is_file() && is_image_path(&path);
            ClipFileEntry {
                path,
                size_label,
                is_image,
            }
        })
        .collect()
}

/// Đọc ảnh, `text/uri-list` hoặc danh sách đường dẫn từ clipboard hệ thống (`wl-paste`/`xclip`).
pub fn read_clipboard_content() -> ClipboardContent {
    let Some((backend, mimes)) = list_clipboard_mimes() else {
        return ClipboardContent::Empty {
            detected_mimes: Vec::new(),
        };
    };

    for &(mime, ext, label) in IMAGE_MIMES {
        if mimes.iter().any(|m| m == mime) {
            let bytes = read_clipboard_bytes(backend, mime);
            if !bytes.is_empty() {
                return ClipboardContent::Image {
                    bytes,
                    ext: ext.to_string(),
                    label: label.to_string(),
                };
            }
        }
    }

    let mut file_paths = Vec::new();
    if mimes.iter().any(|m| m == "text/uri-list") {
        let raw = read_clipboard_bytes(backend, "text/uri-list");
        let txt = String::from_utf8_lossy(&raw);
        file_paths = parse_uri_list(&txt);
    }
    if file_paths.is_empty() {
        for candidate in ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"] {
            if mimes.iter().any(|m| m == candidate) {
                let raw = read_clipboard_bytes(backend, candidate);
                let txt = String::from_utf8_lossy(&raw);
                file_paths = parse_plain_paths(&txt);
                if !file_paths.is_empty() {
                    break;
                }
            }
        }
    }

    if !file_paths.is_empty() {
        return ClipboardContent::Files {
            entries: build_file_entries(file_paths),
        };
    }

    ClipboardContent::Empty {
        detected_mimes: mimes,
    }
}

/// Lưu ảnh từ clipboard vào `<cli_dir>/brain/<id>/.user_uploaded/clip-*.<ext>`
/// (hoặc thư mục tạm nếu chưa có cuộc trò chuyện CLI đang mở).
pub fn save_clipboard_image(
    paths: &AppPaths,
    active_conv_id: Option<&str>,
    data: &[u8],
    ext: &str,
) -> Result<PathBuf> {
    let clean_ext = ext.trim().trim_start_matches('.');
    let clean_ext = if clean_ext.is_empty() {
        "png"
    } else {
        clean_ext
    };
    let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();

    let (target_dir, prefix) = match active_conv_id.filter(|id| is_valid_uuid(id)) {
        Some(conv_id) => {
            let dir = paths.brain_dir.join(conv_id).join(".user_uploaded");
            fs::create_dir_all(&dir)?;
            (dir, format!("clip-{stamp}"))
        }
        None => (std::env::temp_dir(), format!("agy-clip-{stamp}")),
    };

    let mut dest = target_dir.join(format!("{prefix}.{clean_ext}"));
    let mut counter = 1usize;
    while dest.exists() {
        dest = target_dir.join(format!("{prefix}-{counter}.{clean_ext}"));
        counter += 1;
    }

    fs::write(&dest, data)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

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

    #[test]
    fn formats_paths_with_proper_shell_quoting() {
        let plain = PathBuf::from("/home/chennan/demo/file_1.rs");
        let spaced = PathBuf::from("/tmp/Ảnh chụp/màn hình (1).png");
        let empty: Vec<PathBuf> = Vec::new();
        assert_eq!(format_paths_for_prompt(&empty), "");
        assert_eq!(
            format_paths_for_prompt(&[&plain, &spaced]),
            "/home/chennan/demo/file_1.rs \"/tmp/Ảnh chụp/màn hình (1).png\" "
        );
    }

    #[test]
    fn parses_uri_list_and_plain_paths_with_vietnamese_utf8() {
        let tmp = TempDir::new().unwrap();
        let vn_file = tmp.path().join("Tài liệu test.png");
        fs::write(&vn_file, b"png").unwrap();

        let encoded_dir = tmp.path().to_string_lossy();
        let uri = format!(
            "# comment line\nfile://{encoded_dir}/T%C3%A0i%20li%E1%BB%87u%20test.png\nfile:///nonexistent_xyz_123\n"
        );
        let parsed = parse_uri_list(&uri);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0], fs::canonicalize(&vn_file).unwrap());
        assert!(is_image_path(&parsed[0]));

        let quoted = format!("\"{}\"", vn_file.display());
        let plain_ok = parse_plain_paths(&quoted);
        assert_eq!(plain_ok, vec![fs::canonicalize(&vn_file).unwrap()]);

        let mixed = format!("{}\n/nonexistent_line_here", vn_file.display());
        assert!(parse_plain_paths(&mixed).is_empty());
    }

    #[test]
    fn saves_clipboard_image_into_brain_user_uploaded_with_dedup() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let conv_id = "11111111-1111-1111-1111-111111111111";

        let p1 = save_clipboard_image(&paths, Some(conv_id), b"PNG1", "png").unwrap();
        let p2 = save_clipboard_image(&paths, Some(conv_id), b"PNG2", ".png").unwrap();

        assert_ne!(p1, p2);
        assert!(p1.starts_with(paths.brain_dir.join(conv_id).join(".user_uploaded")));
        assert_eq!(fs::read(&p1).unwrap(), b"PNG1");
        assert_eq!(fs::read(&p2).unwrap(), b"PNG2");
    }
}
