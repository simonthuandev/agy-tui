pub mod context;
pub mod conversations;
pub mod export;
pub mod protobuf;
pub mod quota;

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use rusqlite::{Connection, OpenFlags};

/// Kết quả chạy lệnh ngoài có giới hạn timeout.
#[derive(Debug)]
pub struct TimedOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub enum ExecError {
    TimedOut,
    Io(std::io::Error),
}

impl std::fmt::Display for ExecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TimedOut => write!(f, "Command timed out"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ExecError {}

/// Mở kết nối SQLite ở chế độ chỉ đọc kèm `busy_timeout = 3000ms`.
pub fn open_sqlite_readonly(path: &Path) -> Option<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(3000));
    Some(conn)
}

/// Chạy tiến trình con với timeout cứng và luồng đọc stdout/stderr riêng để tránh deadlock pipe.
pub fn run_command_with_timeout(
    program: &Path,
    args: &[&str],
    custom_env: Option<&[(OsString, OsString)]>,
    timeout: Duration,
) -> Result<TimedOutput, ExecError> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(vars) = custom_env {
        cmd.env_clear();
        for (k, v) in vars {
            cmd.env(k, v);
        }
    }

    let mut child = cmd.spawn().map_err(ExecError::Io)?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(ExecError::TimedOut);
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(ExecError::Io(err));
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(TimedOutput {
        status,
        stdout,
        stderr,
    })
}

/// Kiểm tra chuỗi UUID chuẩn `8-4-4-4-12` (không phân biệt hoa/thường).
pub fn is_valid_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &b)| match idx {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

/// Kiểm tra ID conversation hợp lệ (`1..=128` ký tự ASCII `[A-Za-z0-9_-]`).
pub fn is_valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Chuyển `SystemTime` thành epoch milliseconds.
pub fn system_time_to_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Lấy `mtime` của file theo epoch milliseconds (trả `None` nếu file không tồn tại).
pub fn file_mtime_ms(path: &Path) -> Option<i64> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some(system_time_to_ms(modified))
}

/// Tạo fingerprint nhẹ `"mtime_ms:size"` để phát hiện file có thay đổi hay chưa.
pub fn file_fingerprint(path: &Path) -> String {
    let Ok(meta) = fs::metadata(path) else {
        return String::new();
    };
    let mtime = meta.modified().map(system_time_to_ms).unwrap_or(0);
    format!("{mtime}:{}", meta.len())
}

/// Lấy thời gian hiện tại theo epoch milliseconds.
pub fn now_ms() -> i64 {
    system_time_to_ms(SystemTime::now())
}

/// Parse timestamp RFC3339 hoặc định dạng SQLite (`YYYY-MM-DD HH:MM:SS.nnnnnn+00:00`)
/// thành epoch milliseconds. Trả về `0` nếu không parse được.
pub fn parse_timestamp_ms(value: &str) -> i64 {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let normalized = if trimmed.len() > 10 && trimmed.as_bytes()[10] == b' ' {
        format!("{}T{}", &trimmed[..10], &trimmed[11..])
    } else {
        trimmed.to_string()
    };
    if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
        return dt.timestamp_millis().max(0);
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(&normalized, fmt) {
            if let Some(dt) = Local.from_local_datetime(&naive).earliest() {
                return dt.timestamp_millis().max(0);
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_uuids_and_ids() {
        assert!(is_valid_uuid("5273e3c7-2c91-4983-bdc8-0c085ec346c9"));
        assert!(is_valid_uuid("B4A9A2BA-2657-41D1-8C4B-BBF8E1170B3E"));
        assert!(!is_valid_uuid("not-a-uuid"));
        assert!(!is_valid_uuid("5273e3c7-2c91-4983-bdc8-0c085ec346c"));

        assert!(is_valid_id("abc-123_XYZ"));
        assert!(!is_valid_id(""));
        assert!(!is_valid_id("../etc/passwd"));
    }

    #[test]
    fn parses_iso_and_sqlite_timestamps() {
        assert_eq!(parse_timestamp_ms(""), 0);
        assert_eq!(parse_timestamp_ms("garbage"), 0);
        let a = parse_timestamp_ms("2026-12-14T14:33:18.768Z");
        let b = parse_timestamp_ms("2026-12-14 14:33:18.768183036+00:00");
        assert_eq!(a, b);
        assert!(a > 1_700_000_000_000);
    }
}
