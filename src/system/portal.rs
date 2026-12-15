use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use ashpd::desktop::file_chooser::{FileFilter, OpenFileRequest, SaveFileRequest, SelectedFiles};
use ashpd::desktop::ResponseError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortalOutcome<T> {
    Selected(T),
    Cancelled,
    Unavailable(String),
}

static PORTAL_RT: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();

fn portal_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    let res = PORTAL_RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("agy-portal-rt")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
    });
    res.as_ref().map_err(Clone::clone)
}

/// Chạy future D-Bus của `ashpd`/`zbus` trên một runtime Tokio bền vững duy nhất.
/// `ashpd` cache `zbus::Connection` toàn cục trong `OnceLock`; giữ runtime sống suốt vòng đời app
/// đảm bảo các tác vụ D-Bus nền không bị chết sau lần mở hộp thoại đầu tiên.
fn run_portal_future<F: Future>(fut: F) -> Result<F::Output, String> {
    Ok(portal_runtime()?.block_on(fut))
}

/// Mở rộng tiền tố `~` hoặc `~/...` thành đường dẫn tuyệt đối theo `HOME`.
pub fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(h) = home {
        if trimmed == "~" {
            return h.to_path_buf();
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return h.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

fn map_portal_error<T>(err: ashpd::Error) -> PortalOutcome<T> {
    match err {
        ashpd::Error::Response(ResponseError::Cancelled | ResponseError::Other) => {
            PortalOutcome::Cancelled
        }
        other => PortalOutcome::Unavailable(other.to_string()),
    }
}

fn run_open_file(
    title: &str,
    current_dir: Option<&Path>,
    directory: bool,
    multiple: bool,
) -> Result<Result<SelectedFiles, ashpd::Error>, String> {
    let title_owned = title.to_string();
    let dir_opt = current_dir.filter(|p| p.is_dir()).map(Path::to_path_buf);

    run_portal_future(async move {
        let mut req = OpenFileRequest::default()
            .title(title_owned.as_str())
            .directory(directory)
            .multiple(multiple);
        if let Some(ref d) = dir_opt {
            req = req.current_folder(d)?;
        }
        req.send().await?.response()
    })
}

/// Mở hộp thoại chọn thư mục gốc qua D-Bus `xdg-desktop-portal` (tuân thủ cấu hình `niri-portals.conf`),
/// chỉ fallback sang `zenity` nếu D-Bus portal không khả dụng.
pub fn pick_directory(title: &str, current_dir: Option<&Path>) -> PortalOutcome<PathBuf> {
    match run_open_file(title, current_dir, true, false) {
        Err(msg) => {
            zenity_pick_directory(title, current_dir).unwrap_or(PortalOutcome::Unavailable(msg))
        }
        Ok(Ok(selected)) => {
            if let Some(uri) = selected.uris().first() {
                if let Ok(path) = uri.to_file_path() {
                    return PortalOutcome::Selected(path);
                }
            }
            PortalOutcome::Cancelled
        }
        Ok(Err(err)) => {
            let mapped = map_portal_error(err);
            if matches!(mapped, PortalOutcome::Unavailable(_)) {
                if let Some(fallback) = zenity_pick_directory(title, current_dir) {
                    return fallback;
                }
            }
            mapped
        }
    }
}

/// Mở hộp thoại chọn một hoặc nhiều tệp qua `xdg-desktop-portal` (fallback `zenity` nếu portal không khả dụng).
pub fn pick_files(title: &str, current_dir: Option<&Path>) -> PortalOutcome<Vec<PathBuf>> {
    match run_open_file(title, current_dir, false, true) {
        Err(msg) => {
            zenity_pick_files(title, current_dir).unwrap_or(PortalOutcome::Unavailable(msg))
        }
        Ok(Ok(selected)) => {
            let paths: Vec<PathBuf> = selected
                .uris()
                .iter()
                .filter_map(|u| u.to_file_path().ok())
                .collect();
            if paths.is_empty() {
                PortalOutcome::Cancelled
            } else {
                PortalOutcome::Selected(paths)
            }
        }
        Ok(Err(err)) => {
            let mapped = map_portal_error(err);
            if matches!(mapped, PortalOutcome::Unavailable(_)) {
                if let Some(fallback) = zenity_pick_files(title, current_dir) {
                    return fallback;
                }
            }
            mapped
        }
    }
}

/// Mở hộp thoại lưu file `.md` qua `xdg-desktop-portal` (fallback `zenity` nếu portal không khả dụng).
pub fn save_markdown_file(suggested_name: &str, title: &str) -> PortalOutcome<PathBuf> {
    let title_owned = title.to_string();
    let name_owned = suggested_name.to_string();

    let res = run_portal_future(async move {
        let md_filter = FileFilter::new("Markdown (*.md)").glob("*.md");
        let all_filter = FileFilter::new("All files (*)").glob("*");
        SaveFileRequest::default()
            .title(title_owned.as_str())
            .current_name(name_owned.as_str())
            .filters([md_filter.clone(), all_filter])
            .current_filter(md_filter)
            .send()
            .await?
            .response()
    });

    match res {
        Err(msg) => {
            zenity_save_markdown(suggested_name, title).unwrap_or(PortalOutcome::Unavailable(msg))
        }
        Ok(Ok(selected)) => {
            if let Some(uri) = selected.uris().first() {
                if let Ok(path) = uri.to_file_path() {
                    return PortalOutcome::Selected(path);
                }
            }
            PortalOutcome::Cancelled
        }
        Ok(Err(err)) => {
            let mapped = map_portal_error(err);
            if matches!(mapped, PortalOutcome::Unavailable(_)) {
                if let Some(fallback) = zenity_save_markdown(suggested_name, title) {
                    return fallback;
                }
            }
            mapped
        }
    }
}

fn append_zenity_dir_flag(cmd: &mut Command, current_dir: Option<&Path>) {
    if let Some(d) = current_dir.filter(|p| p.is_dir()) {
        let mut arg = d.display().to_string();
        if !arg.ends_with('/') {
            arg.push('/');
        }
        cmd.args(["--filename", &arg]);
    }
}

fn zenity_pick_files(
    title: &str,
    current_dir: Option<&Path>,
) -> Option<PortalOutcome<Vec<PathBuf>>> {
    let mut cmd = Command::new("zenity");
    cmd.args([
        "--file-selection",
        "--multiple",
        "--separator=\n",
        "--title",
        title,
    ]);
    append_zenity_dir_flag(&mut cmd, current_dir);
    let out = cmd.output().ok()?;
    if out.status.success() {
        let paths: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect();
        if paths.is_empty() {
            return Some(PortalOutcome::Cancelled);
        }
        return Some(PortalOutcome::Selected(paths));
    } else if out.status.code() == Some(1) {
        return Some(PortalOutcome::Cancelled);
    }
    None
}

fn zenity_pick_directory(
    title: &str,
    current_dir: Option<&Path>,
) -> Option<PortalOutcome<PathBuf>> {
    let mut cmd = Command::new("zenity");
    cmd.args(["--file-selection", "--directory", "--title", title]);
    append_zenity_dir_flag(&mut cmd, current_dir);
    let out = cmd.output().ok()?;
    if out.status.success() {
        let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !path_str.is_empty() {
            return Some(PortalOutcome::Selected(PathBuf::from(path_str)));
        }
    } else if out.status.code() == Some(1) {
        return Some(PortalOutcome::Cancelled);
    }
    None
}

fn zenity_save_markdown(suggested_name: &str, title: &str) -> Option<PortalOutcome<PathBuf>> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let default_target = home.join(suggested_name);
    let out = Command::new("zenity")
        .args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            "--title",
            title,
            "--filename",
            &default_target.display().to_string(),
            "--file-filter=Markdown (*.md) | *.md",
        ])
        .output()
        .ok()?;
    if out.status.success() {
        let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !path_str.is_empty() {
            return Some(PortalOutcome::Selected(PathBuf::from(path_str)));
        }
    } else if out.status.code() == Some(1) {
        return Some(PortalOutcome::Cancelled);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde_paths_cleanly() {
        let home = Path::new("/home/chennan");
        assert_eq!(
            expand_tilde("~", Some(home)),
            PathBuf::from("/home/chennan")
        );
        assert_eq!(
            expand_tilde("  ~/Projects/agy-tui  ", Some(home)),
            PathBuf::from("/home/chennan/Projects/agy-tui")
        );
        assert_eq!(
            expand_tilde("/tmp/demo", Some(home)),
            PathBuf::from("/tmp/demo")
        );
    }

    #[test]
    fn portal_runtime_keeps_background_tasks_alive_across_calls() {
        let (tx, rx) = std::sync::mpsc::channel();
        let first = std::thread::spawn(move || {
            run_portal_future(async move {
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                    let _ = tx.send(42u8);
                });
                1u8
            })
        })
        .join()
        .unwrap();
        assert_eq!(first, Ok(1));

        let val = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert_eq!(val, 42);

        let second = std::thread::spawn(|| {
            run_portal_future(async {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                99u8
            })
        })
        .join()
        .unwrap();
        assert_eq!(second, Ok(99));
    }
}
