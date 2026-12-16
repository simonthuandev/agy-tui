use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde_json::Value;

use crate::config::AppPaths;
use crate::data::now_ms;
use crate::data::quota::resolve_agy_executable;
use crate::pty::terminal::VtTerminal;

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn statusline_runtime_dir() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(env::temp_dir)
}

fn user_has_custom_statusline(cli_dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(cli_dir.join("settings.json")) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    let Some(sl) = val.get("statusLine").and_then(Value::as_object) else {
        return false;
    };
    let enabled = sl.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let has_cmd = sl
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    enabled && has_cmd
}

/// Quản lý một phiên PTY nhúng chạy tiến trình con (`agy`) kèm luồng đọc nền đổ vào `VtTerminal`.
pub struct PtySession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    terminal: Arc<Mutex<VtTerminal>>,
    exited: Arc<AtomicBool>,
    dirty: Arc<AtomicBool>,
    reader_thread: Option<JoinHandle<()>>,
    statusline_path: Option<PathBuf>,
    cwd: PathBuf,
    started_ms: i64,
    size: (u16, u16),
}

impl PtySession {
    pub fn spawn_command(
        program: &Path,
        args: &[&str],
        cwd: &Path,
        rows: u16,
        cols: u16,
    ) -> Result<Self> {
        let safe_rows = rows.max(1);
        let safe_cols = cols.max(1);
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows: safe_rows,
            cols: safe_cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.cwd(cwd);
        // Kế thừa toàn bộ biến môi trường hiện tại (PATH, WAYLAND_DISPLAY, DBUS, LANG...),
        // chỉ chuẩn hóa TERM/COLORTERM và gỡ biến của terminal mẹ để `agy` xuất ANSI chuẩn.
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env_remove("KITTY_WINDOW_ID");
        cmd.env_remove("KITTY_LISTEN_ON");
        cmd.env_remove("TMUX");
        cmd.env_remove("TMUX_PANE");

        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("Failed to spawn {}", program.display()))?;
        drop(pair.slave);

        let writer = pair.master.take_writer()?;
        let mut reader = pair.master.try_clone_reader()?;

        let terminal = Arc::new(Mutex::new(VtTerminal::new(safe_rows, safe_cols)));
        let exited = Arc::new(AtomicBool::new(false));
        let dirty = Arc::new(AtomicBool::new(true));

        let term_ref = Arc::clone(&terminal);
        let exited_ref = Arc::clone(&exited);
        let dirty_ref = Arc::clone(&dirty);

        let reader_thread = thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Ok(mut vt) = term_ref.lock() {
                            vt.process(&buf[..n]);
                        }
                        dirty_ref.store(true, Ordering::Release);
                    }
                    Err(_) => break,
                }
            }
            exited_ref.store(true, Ordering::Release);
            dirty_ref.store(true, Ordering::Release);
        });

        Ok(Self {
            master: pair.master,
            writer,
            child,
            terminal,
            exited,
            dirty,
            reader_thread: Some(reader_thread),
            statusline_path: None,
            cwd: cwd.to_path_buf(),
            started_ms: now_ms(),
            size: (safe_rows, safe_cols),
        })
    }

    pub fn spawn_agy(
        paths: &AppPaths,
        resume_id: Option<&str>,
        project_dir: Option<&Path>,
        rows: u16,
        cols: u16,
    ) -> Result<Self> {
        let program = resolve_agy_executable().unwrap_or_else(|| PathBuf::from("agy"));
        let target_cwd = match project_dir {
            Some(dir) if dir.is_dir() => dir.to_path_buf(),
            _ => {
                let _ = fs::create_dir_all(&paths.no_project_dir);
                if paths.no_project_dir.is_dir() {
                    paths.no_project_dir.clone()
                } else {
                    std::env::var_os("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("/"))
                }
            }
        };

        let mut args_owned: Vec<String> = Vec::new();
        if let Some(id) = resume_id.filter(|s| !s.is_empty()) {
            args_owned.push("-r".to_string());
            args_owned.push(id.to_string());
        }

        let mut statusline_path: Option<PathBuf> = None;
        if !user_has_custom_statusline(&paths.cli_dir) {
            if let Ok(self_exe) = env::current_exe() {
                let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
                let sl_path = statusline_runtime_dir()
                    .join(format!("agy-tui-sl-{}-{seq}.json", std::process::id()));
                let cmd_str = format!(
                    "{} --statusline-sink {}",
                    shell_single_quote(&self_exe.to_string_lossy()),
                    shell_single_quote(&sl_path.to_string_lossy())
                );
                let settings_val = serde_json::json!({
                    "statusLine": {
                        "type": "command",
                        "command": cmd_str,
                        "enabled": true,
                        "padding": 0,
                        "stack_with_default": true
                    }
                });
                args_owned.push("--settings".to_string());
                args_owned.push(settings_val.to_string());
                statusline_path = Some(sl_path);
            }
        }

        let arg_refs: Vec<&str> = args_owned.iter().map(String::as_str).collect();
        let mut session = Self::spawn_command(&program, &arg_refs, &target_cwd, rows, cols)?;
        session.statusline_path = statusline_path;
        Ok(session)
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        if let Ok(mut vt) = self.terminal.lock() {
            vt.reset_scrollback();
        }
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        self.dirty.store(true, Ordering::Release);
        Ok(())
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let safe_rows = rows.max(1);
        let safe_cols = cols.max(1);
        if self.size == (safe_rows, safe_cols) {
            return;
        }
        self.size = (safe_rows, safe_cols);
        let _ = self.master.resize(PtySize {
            rows: safe_rows,
            cols: safe_cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        if let Ok(mut vt) = self.terminal.lock() {
            vt.set_size(safe_rows, safe_cols);
        }
        self.dirty.store(true, Ordering::Release);
    }

    pub fn has_exited(&mut self) -> bool {
        if self.exited.load(Ordering::Acquire) {
            let _ = self.child.try_wait();
            return true;
        }
        match self.child.try_wait() {
            Ok(Some(_)) => {
                self.exited.store(true, Ordering::Release);
                true
            }
            _ => false,
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn terminal(&self) -> &Arc<Mutex<VtTerminal>> {
        &self.terminal
    }

    pub fn screen_text(&self) -> String {
        self.terminal
            .lock()
            .map(|vt| vt.screen_text())
            .unwrap_or_default()
    }

    pub fn take_passthrough(&self) -> Vec<Vec<u8>> {
        self.terminal
            .lock()
            .map(|mut vt| vt.take_passthrough())
            .unwrap_or_default()
    }

    pub fn statusline_path(&self) -> Option<&Path> {
        self.statusline_path.as_deref()
    }

    pub fn started_ms(&self) -> i64 {
        self.started_ms
    }

    #[allow(dead_code)]
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn shutdown(&mut self) {
        if !self.has_exited() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        let _ = self.reader_thread.take();
        if let Some(sl_path) = self.statusline_path.take() {
            let _ = fs::remove_file(&sl_path);
            if let (Some(parent), Some(fname)) = (
                sl_path.parent(),
                sl_path.file_name().and_then(|s| s.to_str()),
            ) {
                let tmp_prefix = format!("{fname}.tmp.");
                if let Ok(entries) = fs::read_dir(parent) {
                    for entry in entries.flatten() {
                        if entry
                            .file_name()
                            .to_str()
                            .is_some_and(|n| n.starts_with(&tmp_prefix))
                        {
                            let _ = fs::remove_file(entry.path());
                        }
                    }
                }
            }
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn spawns_real_pty_reads_utf8_and_cleans_up() {
        let mut session = PtySession::spawn_command(
            Path::new("/bin/sh"),
            &["-c", "printf 'Xin chào tiếng Việt\\n'"],
            Path::new("/tmp"),
            10,
            60,
        )
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_text = false;
        while Instant::now() < deadline {
            if session.screen_text().contains("Xin chào tiếng Việt") && session.has_exited() {
                saw_text = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_text, "screen was: {}", session.screen_text());
        session.shutdown();
        assert!(session.has_exited());
    }

    #[test]
    fn custom_statusline_detection_and_quoting_behave_safely() {
        assert_eq!(shell_single_quote("/tmp/a'b c"), "'/tmp/a'\\''b c'");

        let tmp = tempfile::TempDir::new().unwrap();
        assert!(!user_has_custom_statusline(tmp.path()));

        fs::write(
            tmp.path().join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"my-sl.sh","enabled":false}}"#,
        )
        .unwrap();
        assert!(!user_has_custom_statusline(tmp.path()));

        fs::write(
            tmp.path().join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"my-sl.sh","enabled":true}}"#,
        )
        .unwrap();
        assert!(user_has_custom_statusline(tmp.path()));
    }
}
