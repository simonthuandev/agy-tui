use std::env;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};

const REPO: &str = "simonthuandev/agy-tui";
const BIN_NAME: &str = "agy-tui";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Các thao tác tự quản lý vòng đời binary (`--update`, `--install-version`, `--uninstall`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfAction {
    Update { force: bool },
    InstallVersion { version: String },
    Uninstall { yes: bool },
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create() -> Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            env::temp_dir().join(format!("{BIN_NAME}-update-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path)
            .with_context(|| format!("Failed to create temp directory {}", path.display()))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Chuẩn hóa tag phiên bản (`0.1.1` -> `v0.1.1`, `V0.1.1` -> `v0.1.1`) và chặn ký tự bất thường.
pub fn normalize_tag(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Version cannot be empty");
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        bail!("Invalid version tag: {trimmed}");
    }
    if let Some(rest) = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
    {
        if rest.is_empty() {
            bail!("Invalid version tag: {trimmed}");
        }
        Ok(format!("v{rest}"))
    } else {
        Ok(format!("v{trimmed}"))
    }
}

pub fn current_version_tag() -> String {
    format!("v{CURRENT_VERSION}")
}

pub fn is_same_version(current_ver: &str, target_tag: &str) -> bool {
    let lhs = current_ver.trim().trim_start_matches(['v', 'V']);
    let rhs = target_tag.trim().trim_start_matches(['v', 'V']);
    !lhs.is_empty() && lhs == rhs
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub is_stable: bool,
    pub pre: String,
}

/// Phân tích chuỗi phiên bản `vX.Y.Z` (hoặc `X.Y.Z-rc.1`) thành `SemVer` để so sánh chuẩn.
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    if s.is_empty() {
        return None;
    }
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, p.to_string()),
        None => (s, String::new()),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        is_stable: pre.is_empty(),
        pre,
    })
}

/// Trả về `true` nếu phiên bản đang cài đã bằng hoặc mới hơn bản `latest` trên GitHub.
pub fn is_up_to_date(installed: &str, latest: &str) -> bool {
    match (parse_semver(installed), parse_semver(latest)) {
        (Some(inst), Some(lat)) => inst >= lat,
        _ => is_same_version(installed, latest),
    }
}

/// Trích tag phiên bản từ output của lệnh `agy-tui --version` (`"agy-tui 0.1.1"` -> `"v0.1.1"`).
pub fn parse_version_output(stdout: &str) -> Option<String> {
    let mut parts = stdout.split_whitespace();
    let _bin = parts.next()?;
    let ver = parts.next()?;
    normalize_tag(ver).ok()
}

fn read_installed_version(dest: &Path) -> Option<String> {
    if !dest.is_file() {
        return None;
    }
    let output = Command::new(dest).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_version_output(&stdout)
}

pub fn target_triple_for_arch(arch: &str) -> Result<&'static str> {
    match arch {
        "x86_64" | "amd64" => Ok("x86_64-unknown-linux-musl"),
        "aarch64" | "arm64" => Ok("aarch64-unknown-linux-musl"),
        other => bail!("Unsupported CPU architecture: {other}"),
    }
}

/// Tìm mã băm SHA-256 của `archive_name` trong nội dung file `SHA256SUMS.txt`.
pub fn parse_sha256_entry(sums_content: &str, archive_name: &str) -> Option<String> {
    for line in sums_content.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        let clean_name = raw_name.trim_start_matches('*').trim_start_matches("./");
        if clean_name == archive_name {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Phát hiện binary đang nằm trong thư mục build của Cargo (`target/debug`, `target/release`...).
pub fn is_dev_build_path(exe_path: &Path) -> bool {
    let comps: Vec<String> = exe_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str().map(|t| t.to_string()),
            _ => None,
        })
        .collect();

    comps.windows(2).any(|w| {
        w[0] == "target"
            && matches!(
                w[1].as_str(),
                "debug" | "release" | "x86_64-unknown-linux-musl" | "aarch64-unknown-linux-musl"
            )
    })
}

fn default_user_bin_path() -> Result<PathBuf> {
    let home = env::var_os("HOME").context("HOME environment variable is not set")?;
    Ok(PathBuf::from(home)
        .join(".local")
        .join("bin")
        .join(BIN_NAME))
}

/// Xác định đường dẫn binary đích theo thứ tự:
/// 1. `AGY_TUI_INSTALL_DIR` (nếu có đặt)
/// 2. Chính `current_exe` (nếu không phải artifact trong `target/`)
/// 3. Fallback `~/.local/bin/agy-tui` khi đang chạy thử từ `target/debug|release`.
pub fn resolve_install_target(
    install_dir_override: Option<&Path>,
    current_exe: Option<&Path>,
) -> Result<(PathBuf, bool)> {
    if let Some(dir) = install_dir_override.filter(|p| !p.as_os_str().is_empty()) {
        return Ok((dir.join(BIN_NAME), false));
    }
    if let Some(exe) = current_exe {
        if !is_dev_build_path(exe) {
            let resolved = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
            return Ok((resolved, false));
        }
    }
    let fallback = default_user_bin_path()?;
    Ok((fallback, true))
}

fn run_tool(program: &str, args: &[&str], missing_hint: &str) -> Result<std::process::Output> {
    let output = Command::new(program).args(args).output().map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            anyhow::anyhow!("Required tool `{program}` not found. {missing_hint}")
        } else {
            anyhow::anyhow!("Failed to run `{program}`: {err}")
        }
    })?;
    Ok(output)
}

fn resolve_latest_tag() -> Result<String> {
    let latest_url = format!("https://github.com/{REPO}/releases/latest");
    let output = run_tool(
        "curl",
        &[
            "-fsSL",
            "-o",
            "/dev/null",
            "-w",
            "%{url_effective}",
            &latest_url,
        ],
        "Install curl to use --update / --install-version.",
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "Failed to resolve latest release from GitHub: {}",
            stderr.trim()
        );
    }
    let effective = String::from_utf8_lossy(&output.stdout);
    let raw_tag = effective.trim().rsplit('/').next().unwrap_or("");
    if raw_tag.is_empty() || raw_tag == "latest" || raw_tag == "releases" {
        bail!("Could not resolve latest release tag for {REPO}");
    }
    normalize_tag(raw_tag)
}

fn download_file(url: &str, dest: &Path) -> Result<()> {
    let dest_str = dest.to_str().context("Non-UTF-8 temporary file path")?;
    let output = run_tool(
        "curl",
        &["-fsSL", url, "-o", dest_str],
        "Install curl to use --update / --install-version.",
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("Failed to download {url}: {}", stderr.trim());
    }
    Ok(())
}

fn compute_sha256(file_path: &Path) -> Result<String> {
    let file_str = file_path.to_str().context("Non-UTF-8 archive path")?;
    if let Ok(output) = Command::new("sha256sum").arg(file_str).output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(hash) = stdout.split_whitespace().next() {
                return Ok(hash.to_ascii_lowercase());
            }
        }
    }
    let output = run_tool(
        "shasum",
        &["-a", "256", file_str],
        "Install coreutils (sha256sum) or perl (shasum) to verify downloads.",
    )?;
    if !output.status.success() {
        bail!(
            "Failed to compute SHA-256 checksum for {}",
            file_path.display()
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .split_whitespace()
        .next()
        .map(|h| h.to_ascii_lowercase())
        .context("Empty output from checksum command")
}

fn find_extracted_binary(tmp_dir: &Path) -> Result<PathBuf> {
    let direct = tmp_dir.join(BIN_NAME);
    if direct.is_file() {
        return Ok(direct);
    }
    for entry in fs::read_dir(tmp_dir)? {
        let path = entry?.path();
        if path.is_dir() {
            let candidate = path.join(BIN_NAME);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    bail!("Binary `{BIN_NAME}` not found inside extracted release archive")
}

fn ensure_release_exists(tag: &str) -> Result<()> {
    let tag_url = format!("https://github.com/{REPO}/releases/tag/{tag}");
    let output = run_tool(
        "curl",
        &["-sSLI", "-o", "/dev/null", "-w", "%{http_code}", &tag_url],
        "Install curl to use --update / --install-version.",
    )?;
    if !output.status.success() {
        return Ok(());
    }
    let status = String::from_utf8_lossy(&output.stdout);
    if status.trim() == "404" {
        if let Ok(latest) = resolve_latest_tag() {
            bail!("Release {tag} not found on GitHub (latest available: {latest}).");
        }
        bail!("Release {tag} not found on GitHub.");
    }
    Ok(())
}

fn install_tag(tag: &str, dest: &Path) -> Result<()> {
    ensure_release_exists(tag)?;

    let target = target_triple_for_arch(env::consts::ARCH)?;
    let archive_name = format!("{BIN_NAME}-{tag}-{target}.tar.gz");
    let base_url = format!("https://github.com/{REPO}/releases/download/{tag}");

    let tmp = TempDirGuard::create()?;
    let archive_path = tmp.path().join(&archive_name);
    let sums_path = tmp.path().join("SHA256SUMS.txt");

    println!("Downloading {BIN_NAME} ({tag}) for {target}...");
    download_file(&format!("{base_url}/{archive_name}"), &archive_path)?;
    download_file(&format!("{base_url}/SHA256SUMS.txt"), &sums_path)?;

    let sums_text = fs::read_to_string(&sums_path)
        .with_context(|| format!("Failed to read {}", sums_path.display()))?;
    let expected = parse_sha256_entry(&sums_text, &archive_name)
        .with_context(|| format!("Checksum entry for {archive_name} missing in SHA256SUMS.txt"))?;
    let actual = compute_sha256(&archive_path)?;
    if expected != actual {
        bail!("SHA-256 mismatch for {archive_name}\n  expected: {expected}\n  actual:   {actual}");
    }

    let archive_str = archive_path.to_str().context("Non-UTF-8 archive path")?;
    let tmp_str = tmp.path().to_str().context("Non-UTF-8 temp dir path")?;
    let tar_out = run_tool(
        "tar",
        &["-xzf", archive_str, "-C", tmp_str],
        "Install tar to extract release archives.",
    )?;
    if !tar_out.status.success() {
        let stderr = String::from_utf8_lossy(&tar_out.stderr);
        bail!("Failed to extract {archive_name}: {}", stderr.trim());
    }

    let extracted = find_extracted_binary(tmp.path())?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .context("Invalid install destination path")?;
    fs::create_dir_all(parent)
        .with_context(|| format!("Failed to create directory {}", parent.display()))?;

    let tmp_dest = parent.join(format!(".{BIN_NAME}.tmp.{}", std::process::id()));
    let copy_res = fs::copy(&extracted, &tmp_dest)
        .with_context(|| format!("Failed to write temporary binary {}", tmp_dest.display()));
    if let Err(err) = copy_res {
        let _ = fs::remove_file(&tmp_dest);
        return Err(err);
    }
    let perm = fs::Permissions::from_mode(0o755);
    if let Err(err) = fs::set_permissions(&tmp_dest, perm) {
        let _ = fs::remove_file(&tmp_dest);
        return Err(err).context("Failed to set executable permissions");
    }
    if let Err(err) = fs::rename(&tmp_dest, dest) {
        let _ = fs::remove_file(&tmp_dest);
        return Err(err).with_context(|| {
            format!(
                "Failed to replace binary at {} (check directory permissions)",
                dest.display()
            )
        });
    }

    println!("Installed {BIN_NAME} {tag} -> {}", dest.display());
    Ok(())
}

fn uninstall_binary(dest: &Path, used_dev_fallback: bool, yes: bool) -> Result<()> {
    if is_dev_build_path(dest) {
        bail!(
            "Refusing to delete Cargo build artifact at {}",
            dest.display()
        );
    }
    if fs::symlink_metadata(dest).is_err() {
        if used_dev_fallback {
            println!(
                "{BIN_NAME} is not installed at {} (refusing to delete dev build in target/)",
                dest.display()
            );
        } else {
            println!("{BIN_NAME} is not installed at {}", dest.display());
        }
        return Ok(());
    }

    if !yes {
        print!("Remove {}? [y/N] ", dest.display());
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        let ans = answer.trim().to_ascii_lowercase();
        if !matches!(ans.as_str(), "y" | "yes") {
            println!("Uninstall cancelled.");
            return Ok(());
        }
    }

    fs::remove_file(dest).with_context(|| format!("Failed to remove {}", dest.display()))?;
    println!("Uninstalled {}", dest.display());
    Ok(())
}

pub fn run_self_action(action: SelfAction) -> Result<()> {
    let install_dir_override = env::var_os("AGY_TUI_INSTALL_DIR").map(PathBuf::from);
    let current_exe = env::current_exe().ok();
    let (dest, used_dev_fallback) =
        resolve_install_target(install_dir_override.as_deref(), current_exe.as_deref())?;

    match action {
        SelfAction::Update { force } => {
            if used_dev_fallback {
                println!(
                    "Note: running from a Cargo build directory; targeting {}",
                    dest.display()
                );
            }
            let installed_ver = if used_dev_fallback || install_dir_override.is_some() {
                read_installed_version(&dest)
            } else {
                Some(current_version_tag())
            };
            let latest = resolve_latest_tag()?;
            if !force {
                if let Some(ref inst) = installed_ver {
                    if is_up_to_date(inst, &latest) {
                        if is_same_version(inst, &latest) {
                            println!(
                                "{BIN_NAME} is already up to date ({inst}) at {} — nothing to update.",
                                dest.display()
                            );
                        } else {
                            println!(
                                "{BIN_NAME} is already ahead of latest release (installed {inst}, latest {latest}) at {} — nothing to update.",
                                dest.display()
                            );
                        }
                        return Ok(());
                    }
                }
            }
            install_tag(&latest, &dest)
        }
        SelfAction::InstallVersion { version } => {
            let tag = normalize_tag(&version)?;
            if used_dev_fallback {
                println!(
                    "Note: running from a Cargo build directory; targeting {}",
                    dest.display()
                );
            }
            install_tag(&tag, &dest)
        }
        SelfAction::Uninstall { yes } => uninstall_binary(&dest, used_dev_fallback, yes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_validates_version_tags() {
        assert_eq!(normalize_tag("0.1.1").unwrap(), "v0.1.1");
        assert_eq!(normalize_tag("v0.1.2").unwrap(), "v0.1.2");
        assert_eq!(normalize_tag("V0.2.0-rc.1").unwrap(), "v0.2.0-rc.1");
        assert_eq!(normalize_tag("  0.1.0  ").unwrap(), "v0.1.0");

        assert!(normalize_tag("").is_err());
        assert!(normalize_tag("v").is_err());
        assert!(normalize_tag("v0.1.0;rm -rf /").is_err());
        assert!(normalize_tag("../v0.1.0").is_err());
    }

    #[test]
    fn detects_same_version_and_arch_targets() {
        assert!(is_same_version("0.1.1", "v0.1.1"));
        assert!(is_same_version("v0.1.1", "0.1.1"));
        assert!(!is_same_version("0.1.1", "v0.1.2"));

        assert_eq!(
            target_triple_for_arch("x86_64").unwrap(),
            "x86_64-unknown-linux-musl"
        );
        assert_eq!(
            target_triple_for_arch("aarch64").unwrap(),
            "aarch64-unknown-linux-musl"
        );
        assert!(target_triple_for_arch("riscv64").is_err());
    }

    #[test]
    fn parses_sha256sums_entries_with_and_without_asterisk() {
        let sums = "\
ABCDEF123456  agy-tui-v0.1.1-x86_64-unknown-linux-musl.tar.gz
deadbeef0000 *./agy-tui-v0.1.1-aarch64-unknown-linux-musl.tar.gz
";
        assert_eq!(
            parse_sha256_entry(sums, "agy-tui-v0.1.1-x86_64-unknown-linux-musl.tar.gz"),
            Some("abcdef123456".to_string())
        );
        assert_eq!(
            parse_sha256_entry(sums, "agy-tui-v0.1.1-aarch64-unknown-linux-musl.tar.gz"),
            Some("deadbeef0000".to_string())
        );
        assert_eq!(parse_sha256_entry(sums, "missing.tar.gz"), None);
    }

    #[test]
    fn detects_dev_build_paths_and_resolves_safe_target() {
        assert!(is_dev_build_path(Path::new(
            "/home/user/Projects/agy-tui/target/release/agy-tui"
        )));
        assert!(is_dev_build_path(Path::new(
            "/home/user/Projects/agy-tui/target/debug/agy-tui"
        )));
        assert!(!is_dev_build_path(Path::new(
            "/home/user/.local/bin/agy-tui"
        )));

        let (override_dest, override_fb) = resolve_install_target(
            Some(Path::new("/tmp/custom-bin")),
            Some(Path::new(
                "/home/user/Projects/agy-tui/target/release/agy-tui",
            )),
        )
        .unwrap();
        assert_eq!(override_dest, PathBuf::from("/tmp/custom-bin/agy-tui"));
        assert!(!override_fb);

        let (_, dev_fb) = resolve_install_target(
            None,
            Some(Path::new(
                "/home/user/Projects/agy-tui/target/debug/agy-tui",
            )),
        )
        .unwrap();
        assert!(dev_fb);
    }

    #[test]
    fn compares_semver_including_prerelease_and_newer_local_builds() {
        assert!(is_up_to_date("v0.1.1", "v0.1.1"));
        assert!(is_up_to_date("0.1.2", "v0.1.1"));
        assert!(!is_up_to_date("v0.1.0", "v0.1.1"));
        assert!(!is_up_to_date("v0.1.2-rc.1", "v0.1.2"));
        assert!(is_up_to_date("v0.1.2", "v0.1.2-rc.1"));
        assert!(is_up_to_date("v1.0.0", "v0.9.9"));
        assert!(parse_semver("not-a-semver").is_none());
        assert!(parse_semver("1.2").is_none());
    }

    #[test]
    fn parses_binary_version_output() {
        assert_eq!(
            parse_version_output("agy-tui 0.1.1\n"),
            Some("v0.1.1".to_string())
        );
        assert_eq!(
            parse_version_output("agy-tui v0.2.0-rc.1"),
            Some("v0.2.0-rc.1".to_string())
        );
        assert_eq!(parse_version_output(""), None);
        assert_eq!(parse_version_output("agy-tui"), None);
    }
}
