use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Local, TimeZone, Timelike};
use serde::Deserialize;

use crate::data::context::StatusLineSnapshot;
use crate::data::{parse_timestamp_ms, run_command_with_timeout, ExecError};

pub const QUOTA_REFRESH_INTERVAL_MS: i64 = 3 * 60_000;
pub const QUOTA_SNAPSHOT_MAX_AGE_MS: i64 = 20 * 60_000;
const WEEKLY_DURATION_MS: i64 = 7 * 86_400 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaStatus {
    Loading,
    Ok,
    MissingCli,
    Unauthenticated,
    Error,
}

impl QuotaStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ok => "ok",
            Self::MissingCli => "missing_cli",
            Self::Unauthenticated => "unauthenticated",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaWindow {
    pub fraction: f64,
    pub reset_time_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaData {
    pub available: bool,
    pub status: QuotaStatus,
    pub windows: HashMap<String, QuotaWindow>,
    pub plan: Option<String>,
}

impl Default for QuotaData {
    fn default() -> Self {
        Self {
            available: false,
            status: QuotaStatus::Loading,
            windows: HashMap::new(),
            plan: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct WeeklyMeter {
    pub segments: usize,
    pub expected: Option<f64>,
    pub status: String,
    pub guide: String,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct QuotaRow {
    pub id: &'static str,
    pub short_label: &'static str,
    pub period: &'static str,
    pub fraction: Option<f64>,
    pub percentage: String,
    pub countdown: Option<String>,
    pub meter: WeeklyMeter,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct QuotaGroupSnapshot {
    pub name: &'static str,
    pub rows: Vec<QuotaRow>,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct QuotaSnapshot {
    pub available: bool,
    pub status: QuotaStatus,
    pub plan: Option<String>,
    pub updated_at_ms: Option<i64>,
    pub groups: Vec<QuotaGroupSnapshot>,
}

struct QuotaEntrySpec {
    id: &'static str,
    short_label: &'static str,
    key: &'static str,
    bucket: &'static str,
    period: &'static str,
}

struct QuotaGroupSpec {
    name: &'static str,
    entries: &'static [QuotaEntrySpec],
}

const QUOTA_GROUPS: &[QuotaGroupSpec] = &[
    QuotaGroupSpec {
        name: "Gemini Models",
        entries: &[
            QuotaEntrySpec {
                id: "gemini:weekly",
                short_label: "G·Wk",
                key: "geminiWeekly",
                bucket: "gemini-weekly",
                period: "Weekly limit",
            },
            QuotaEntrySpec {
                id: "gemini:5h",
                short_label: "G·5h",
                key: "gemini5h",
                bucket: "gemini-5h",
                period: "5h limit",
            },
        ],
    },
    QuotaGroupSpec {
        name: "Claude and GPT models",
        entries: &[
            QuotaEntrySpec {
                id: "claude:weekly",
                short_label: "C·Wk",
                key: "claudeWeekly",
                bucket: "3p-weekly",
                period: "Weekly limit",
            },
            QuotaEntrySpec {
                id: "claude:5h",
                short_label: "C·5h",
                key: "claude5h",
                bucket: "3p-5h",
                period: "5h limit",
            },
        ],
    },
];

const CHILD_ENV_KEYS: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_COLLATE",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_ADDRESS",
    "LC_IDENTIFICATION",
    "LC_MEASUREMENT",
    "LC_NAME",
    "LC_PAPER",
    "LC_TELEPHONE",
    "TZ",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

fn entry_by_bucket(bucket_id: &str) -> Option<&'static QuotaEntrySpec> {
    QUOTA_GROUPS
        .iter()
        .flat_map(|g| g.entries.iter())
        .find(|e| e.bucket == bucket_id)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}

/// Tìm binary `agy` trong `~/.local/bin`, `PATH`, `/usr/local/bin`, `/usr/bin`.
pub fn resolve_agy_executable() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let mut push_dir = |p: PathBuf| {
        if p.is_absolute() && seen.insert(p.clone()) {
            dirs.push(p);
        }
    };

    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        push_dir(home.join(".local").join("bin"));
    }
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            push_dir(dir);
        }
    }
    push_dir(PathBuf::from("/usr/local/bin"));
    push_dir(PathBuf::from("/usr/bin"));

    for dir in dirs {
        let candidate = dir.join("agy");
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[derive(Debug, Deserialize)]
struct UsagePayload {
    status: Option<String>,
    command: Option<UsageCommand>,
}

#[derive(Debug, Deserialize)]
struct UsageCommand {
    name: Option<String>,
    data: Option<serde_json::Value>,
}

fn parse_bucket_window(bucket: &serde_json::Value) -> Option<QuotaWindow> {
    if bucket.get("disabled").and_then(serde_json::Value::as_bool) == Some(true) {
        return None;
    }
    let fraction = bucket
        .get("remaining_fraction")
        .and_then(serde_json::Value::as_f64)?;
    if !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
        return None;
    }
    let reset_time_ms = bucket
        .get("reset_time")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
        .filter(|&ms| ms > 0);
    Some(QuotaWindow {
        fraction,
        reset_time_ms,
    })
}

fn extract_plan(data: &serde_json::Value) -> Option<String> {
    for key in ["plan", "tier", "planName", "subscriptionTier"] {
        if let Some(val) = data
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_string());
        }
    }
    None
}

fn looks_unauthenticated(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("sign in")
        || lower.contains("login")
        || lower.contains("not logged in")
        || lower.contains("unauth")
        || lower.contains("credential")
        || lower.contains("token")
        || lower.contains("401")
}

/// Parse chuỗi JSON trả về từ `agy usage --json`.
pub fn parse_quota_json(raw: &str) -> QuotaData {
    let Ok(payload) = serde_json::from_str::<UsagePayload>(raw) else {
        return QuotaData {
            available: false,
            status: if looks_unauthenticated(raw) {
                QuotaStatus::Unauthenticated
            } else {
                QuotaStatus::Error
            },
            windows: HashMap::new(),
            plan: None,
        };
    };

    if payload.status.as_deref() != Some("SUCCESS")
        || payload.command.as_ref().and_then(|c| c.name.as_deref()) != Some("usage")
    {
        return QuotaData {
            available: false,
            status: if looks_unauthenticated(raw) {
                QuotaStatus::Unauthenticated
            } else {
                QuotaStatus::Error
            },
            windows: HashMap::new(),
            plan: None,
        };
    }

    let Some(data) = payload.command.and_then(|c| c.data) else {
        return QuotaData {
            available: false,
            status: QuotaStatus::Error,
            windows: HashMap::new(),
            plan: None,
        };
    };

    let mut windows: HashMap<String, QuotaWindow> = HashMap::new();
    if let Some(groups) = data.get("groups").and_then(serde_json::Value::as_array) {
        for group in groups {
            if let Some(buckets) = group.get("buckets").and_then(serde_json::Value::as_array) {
                for bucket in buckets {
                    let Some(bucket_id) = bucket.get("id").and_then(serde_json::Value::as_str)
                    else {
                        continue;
                    };
                    let Some(spec) = entry_by_bucket(bucket_id) else {
                        continue;
                    };
                    let Some(window) = parse_bucket_window(bucket) else {
                        continue;
                    };
                    let replace = match windows.get(spec.key) {
                        None => true,
                        Some(prev) => {
                            window.fraction < prev.fraction
                                || ((window.fraction - prev.fraction).abs() < f64::EPSILON
                                    && match (window.reset_time_ms, prev.reset_time_ms) {
                                        (Some(w_rt), Some(p_rt)) => w_rt < p_rt,
                                        (Some(_), None) => true,
                                        _ => false,
                                    })
                        }
                    };
                    if replace {
                        windows.insert(spec.key.to_string(), window);
                    }
                }
            }
        }
    }

    if windows.is_empty() {
        QuotaData {
            available: false,
            status: QuotaStatus::Error,
            windows: HashMap::new(),
            plan: None,
        }
    } else {
        QuotaData {
            available: true,
            status: QuotaStatus::Ok,
            windows,
            plan: extract_plan(&data),
        }
    }
}

fn build_child_env(command: &Path) -> Vec<(OsString, OsString)> {
    let mut env_pairs = Vec::new();
    for &key in CHILD_ENV_KEYS {
        if let Some(val) = env::var_os(key) {
            env_pairs.push((OsString::from(key), val));
        }
    }
    let mut path_dirs: Vec<PathBuf> = env::var_os("PATH")
        .map(|p| env::split_paths(&p).filter(|d| d.is_absolute()).collect())
        .unwrap_or_default();
    if let Some(parent) = command.parent().filter(|p| p.is_absolute()) {
        if !path_dirs.iter().any(|p| p == parent) {
            path_dirs.push(parent.to_path_buf());
        }
    }
    if let Ok(joined) = env::join_paths(path_dirs) {
        env_pairs.push((OsString::from("PATH"), joined));
    }
    env_pairs
}

fn is_unsupported_usage_subcommand(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    (lower.contains("unexpected argument")
        || lower.contains("unknown command")
        || lower.contains("unknown subcommand")
        || lower.contains("unrecognized command")
        || lower.contains("unrecognized subcommand"))
        && lower.contains("usage")
}

/// Chuyển telemetry `quota` live từ hook `statusLine` (`agy v1.6.x`) sang `QuotaData`.
pub fn quota_data_from_statusline(
    snap: &StatusLineSnapshot,
    now: i64,
    fallback_plan: Option<&str>,
) -> Option<QuotaData> {
    let quota_map = snap.quota.as_ref()?;
    if quota_map.is_empty() {
        return None;
    }

    let mut windows = HashMap::new();
    for group in QUOTA_GROUPS {
        for entry in group.entries {
            if let Some(val) = quota_map.get(entry.bucket) {
                let fraction = val.remaining_fraction.clamp(0.0, 1.0);
                let parsed_reset = val
                    .reset_time
                    .as_deref()
                    .map(parse_timestamp_ms)
                    .filter(|&ms| ms > 0);
                let reset_time_ms = parsed_reset.or_else(|| {
                    val.reset_in_seconds
                        .filter(|&s| s > 0)
                        .map(|s| now + s * 1000)
                });
                windows.insert(
                    entry.key.to_string(),
                    QuotaWindow {
                        fraction,
                        reset_time_ms,
                    },
                );
            }
        }
    }

    if windows.is_empty() {
        return None;
    }

    let trimmed_plan = snap.plan_tier.trim();
    let plan = if !trimmed_plan.is_empty() {
        Some(trimmed_plan.to_string())
    } else {
        fallback_plan.map(str::to_string)
    };

    Some(QuotaData {
        available: true,
        status: QuotaStatus::Ok,
        windows,
        plan,
    })
}

/// Kiểm tra xem có cửa sổ quota đang bị tiêu hao nào đã qua thời điểm reset (+5s đệm) hay không.
pub fn has_expired_quota_reset(quota: &QuotaData, now: i64) -> bool {
    if !quota.available {
        return false;
    }
    quota
        .windows
        .values()
        .any(|w| w.fraction < 0.999 && w.reset_time_ms.is_some_and(|ms| now >= ms + 5_000))
}

/// Gọi `agy usage --json` (timeout mặc định 15s, fallback `agy -p /usage --output-format json`).
pub fn fetch_agy_quota(executable: Option<&Path>, timeout_ms: u64) -> QuotaData {
    let resolved = match executable {
        Some(p) if p.is_absolute() => Some(p.to_path_buf()),
        _ => resolve_agy_executable(),
    };
    let Some(command) = resolved else {
        return QuotaData {
            available: false,
            status: QuotaStatus::MissingCli,
            windows: HashMap::new(),
            plan: None,
        };
    };

    let child_env = build_child_env(&command);
    let primary_timeout = Duration::from_millis(if timeout_ms > 0 { timeout_ms } else { 15_000 });

    match run_command_with_timeout(
        &command,
        &["usage", "--json"],
        Some(&child_env),
        primary_timeout,
    ) {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            return parse_quota_json(&stdout);
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if !is_unsupported_usage_subcommand(&stderr) {
                return QuotaData {
                    available: false,
                    status: if looks_unauthenticated(&stderr) {
                        QuotaStatus::Unauthenticated
                    } else {
                        QuotaStatus::Error
                    },
                    windows: HashMap::new(),
                    plan: None,
                };
            }
        }
        Err(ExecError::TimedOut) => {
            return QuotaData {
                available: false,
                status: QuotaStatus::Error,
                windows: HashMap::new(),
                plan: None,
            };
        }
        Err(ExecError::Io(err)) => {
            return QuotaData {
                available: false,
                status: if looks_unauthenticated(&err.to_string()) {
                    QuotaStatus::Unauthenticated
                } else {
                    QuotaStatus::Error
                },
                windows: HashMap::new(),
                plan: None,
            };
        }
    }

    let fallback_timeout = Duration::from_millis(if timeout_ms > 0 { timeout_ms } else { 45_000 });
    match run_command_with_timeout(
        &command,
        &["-p", "/usage", "--output-format", "json"],
        Some(&child_env),
        fallback_timeout,
    ) {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            parse_quota_json(&stdout)
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            QuotaData {
                available: false,
                status: if looks_unauthenticated(&stderr) {
                    QuotaStatus::Unauthenticated
                } else {
                    QuotaStatus::Error
                },
                windows: HashMap::new(),
                plan: None,
            }
        }
        Err(_) => QuotaData {
            available: false,
            status: QuotaStatus::Error,
            windows: HashMap::new(),
            plan: None,
        },
    }
}

pub fn format_percent(fraction: f64) -> String {
    format!("{}%", ((fraction * 100.0).round() as i64))
}

pub fn format_countdown(reset_ms: i64, now_ms: i64) -> String {
    let remaining = reset_ms - now_ms;
    if remaining <= 0 {
        return "Reset due".to_string();
    }
    let minutes = remaining / 60_000;
    if minutes == 0 {
        return "Resets in <1m".to_string();
    }
    let hours = minutes / 60;
    let days = hours / 24;
    if days > 0 {
        format!("Resets in {days}d {}h", hours % 24)
    } else if hours > 0 {
        format!("Resets in {hours}h {}m", minutes % 60)
    } else {
        format!("Resets in {}m", minutes % 60)
    }
}

fn weekly_quota_meter(id: &str, pool: Option<&QuotaWindow>, now_ms: i64) -> WeeklyMeter {
    if id != "gemini:weekly" && id != "claude:weekly" {
        return WeeklyMeter {
            segments: 0,
            expected: None,
            status: String::new(),
            guide: String::new(),
        };
    }
    let segments = 7usize;
    let Some(pool) = pool else {
        return WeeklyMeter {
            segments,
            expected: None,
            status: String::new(),
            guide: String::new(),
        };
    };
    let Some(reset_ms) = pool.reset_time_ms else {
        return WeeklyMeter {
            segments,
            expected: None,
            status: String::new(),
            guide: String::new(),
        };
    };
    let remaining = reset_ms - now_ms;
    if remaining <= 0 || remaining > WEEKLY_DURATION_MS {
        return WeeklyMeter {
            segments,
            expected: None,
            status: String::new(),
            guide: String::new(),
        };
    }

    let (Some(today_dt), Some(reset_dt)) = (
        Local.timestamp_millis_opt(now_ms).earliest(),
        Local.timestamp_millis_opt(reset_ms).earliest(),
    ) else {
        return WeeklyMeter {
            segments,
            expected: None,
            status: String::new(),
            guide: String::new(),
        };
    };

    let today = today_dt.date_naive();
    let reset_day = reset_dt.date_naive();
    let reset_hour = reset_dt.hour();

    let mut future_active_days = 0usize;
    let mut day = today;
    while day < reset_day {
        let Some(next) = day.succ_opt() else {
            break;
        };
        day = next;
        if day < reset_day || reset_hour >= 12 {
            future_active_days += 1;
        }
    }
    future_active_days = future_active_days.min(segments - 1);

    let expected = (future_active_days as f64) / (segments as f64);
    let difference = if expected > 0.0 && pool.fraction.is_finite() {
        pool.fraction - expected
    } else {
        0.0
    };
    let rounded = (difference.abs() * 100.0).round() as i64;
    let status = if rounded >= 5 {
        if difference > 0.0 {
            format!("Today +{rounded}%")
        } else {
            format!("Over −{rounded}%")
        }
    } else {
        String::new()
    };
    let guide = if expected > 0.0 {
        format!(
            "Today’s floor: keep {} for {future_active_days} more day{}",
            format_percent(expected),
            if future_active_days == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    };

    WeeklyMeter {
        segments,
        expected: Some(expected),
        status,
        guide,
    }
}

pub fn format_quota_snapshot(quota: &QuotaData, updated_at_ms: i64, now_ms: i64) -> QuotaSnapshot {
    let age = now_ms - updated_at_ms;
    let current = if quota.available {
        quota.clone()
    } else if !quota.windows.is_empty() && (0..QUOTA_SNAPSHOT_MAX_AGE_MS).contains(&age) {
        QuotaData {
            available: true,
            status: QuotaStatus::Ok,
            windows: quota.windows.clone(),
            plan: quota.plan.clone(),
        }
    } else {
        QuotaData {
            available: false,
            status: quota.status,
            windows: HashMap::new(),
            plan: None,
        }
    };

    let groups = QUOTA_GROUPS
        .iter()
        .map(|group| {
            let rows = group
                .entries
                .iter()
                .map(|entry| {
                    let pool = if current.available {
                        current.windows.get(entry.key)
                    } else {
                        None
                    };
                    let fraction = pool.map(|w| w.fraction).filter(|f| f.is_finite());
                    let percentage = fraction
                        .map(format_percent)
                        .unwrap_or_else(|| "—".to_string());
                    let countdown = pool
                        .and_then(|w| w.reset_time_ms)
                        .map(|rt| format_countdown(rt, now_ms));
                    let meter = weekly_quota_meter(entry.id, pool, now_ms);
                    QuotaRow {
                        id: entry.id,
                        short_label: entry.short_label,
                        period: entry.period,
                        fraction,
                        percentage,
                        countdown,
                        meter,
                    }
                })
                .collect();
            QuotaGroupSnapshot {
                name: group.name,
                rows,
            }
        })
        .collect();

    QuotaSnapshot {
        available: current.available,
        status: current.status,
        plan: current.plan,
        updated_at_ms: (updated_at_ms > 0).then_some(updated_at_ms),
        groups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_usage_json_with_limiting_window_and_disabled_buckets() {
        let json = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "plan": "Google AI Pro",
                    "groups": [
                        {
                            "buckets": [
                                {"id": "gemini-weekly", "remaining_fraction": 0.87, "reset_time": "2026-12-20T10:00:00Z"},
                                {"id": "gemini-weekly", "remaining_fraction": 0.72, "reset_time": "2026-12-18T10:00:00Z"},
                                {"id": "gemini-5h", "remaining_fraction": 0.99, "disabled": true},
                                {"id": "gemini-5h", "remaining_fraction": 0.65, "reset_time": "2026-12-15T06:00:00Z"}
                            ]
                        },
                        {
                            "buckets": [
                                {"id": "3p-weekly", "remaining_fraction": 1.0},
                                {"id": "3p-5h", "remaining_fraction": 1.0}
                            ]
                        }
                    ]
                }
            }
        }"#;

        let data = parse_quota_json(json);
        assert!(data.available);
        assert_eq!(data.status, QuotaStatus::Ok);
        assert_eq!(data.plan.as_deref(), Some("Google AI Pro"));
        assert!((data.windows["geminiWeekly"].fraction - 0.72).abs() < 1e-6);
        assert!((data.windows["gemini5h"].fraction - 0.65).abs() < 1e-6);
        assert!((data.windows["claudeWeekly"].fraction - 1.0).abs() < 1e-6);
        assert!((data.windows["claude5h"].fraction - 1.0).abs() < 1e-6);
    }

    #[test]
    fn classifies_unauthenticated_errors() {
        let raw = r#"{"status":"ERROR","message":"Please sign in with agy"}"#;
        let data = parse_quota_json(raw);
        assert!(!data.available);
        assert_eq!(data.status, QuotaStatus::Unauthenticated);
    }

    #[test]
    fn formats_countdown_and_snapshot() {
        let now = 1_700_000_000_000_i64;
        assert_eq!(format_countdown(now - 1000, now), "Reset due");
        assert_eq!(format_countdown(now + 30_000, now), "Resets in <1m");
        assert_eq!(
            format_countdown(now + (2 * 60 + 15) * 60_000, now),
            "Resets in 2h 15m"
        );
        assert_eq!(
            format_countdown(now + (3 * 24 + 5) * 3_600_000, now),
            "Resets in 3d 5h"
        );

        let mut windows = HashMap::new();
        windows.insert(
            "geminiWeekly".into(),
            QuotaWindow {
                fraction: 0.87,
                reset_time_ms: Some(now + 5 * 86_400_000),
            },
        );
        let data = QuotaData {
            available: true,
            status: QuotaStatus::Ok,
            windows,
            plan: Some("Google AI Pro".into()),
        };
        let snap = format_quota_snapshot(&data, now, now);
        assert!(snap.available);
        assert_eq!(snap.groups[0].rows[0].short_label, "G·Wk");
        assert_eq!(snap.groups[0].rows[0].percentage, "87%");
        assert_eq!(snap.groups[0].rows[1].percentage, "—");
    }

    #[test]
    fn converts_statusline_quota_and_detects_expired_reset_window() {
        use crate::data::context::StatusLineQuotaEntry;

        let now = parse_timestamp_ms("2026-12-25T10:00:00Z");
        let mut qmap = HashMap::new();
        qmap.insert(
            "gemini-weekly".into(),
            StatusLineQuotaEntry {
                remaining_fraction: 0.9046,
                reset_time: Some("2027-01-01T06:43:54Z".into()),
                reset_in_seconds: Some(593_825),
            },
        );
        qmap.insert(
            "gemini-5h".into(),
            StatusLineQuotaEntry {
                remaining_fraction: 0.9213,
                reset_time: None,
                reset_in_seconds: Some(600),
            },
        );
        qmap.insert(
            "3p-weekly".into(),
            StatusLineQuotaEntry {
                remaining_fraction: 1.0,
                reset_time: Some("2026-12-25T09:00:00Z".into()),
                reset_in_seconds: None,
            },
        );
        qmap.insert(
            "3p-5h".into(),
            StatusLineQuotaEntry {
                remaining_fraction: 1.2,
                reset_time: None,
                reset_in_seconds: None,
            },
        );
        let snap = StatusLineSnapshot {
            plan_tier: "Google AI Pro".into(),
            quota: Some(qmap),
            ..Default::default()
        };

        let converted = quota_data_from_statusline(&snap, now, Some("Fallback")).unwrap();
        assert!(converted.available);
        assert_eq!(converted.status, QuotaStatus::Ok);
        assert_eq!(converted.plan.as_deref(), Some("Google AI Pro"));
        assert!((converted.windows["geminiWeekly"].fraction - 0.9046).abs() < 1e-6);
        assert_eq!(
            converted.windows["geminiWeekly"].reset_time_ms,
            Some(parse_timestamp_ms("2027-01-01T06:43:54Z"))
        );
        assert_eq!(
            converted.windows["gemini5h"].reset_time_ms,
            Some(now + 600_000)
        );
        assert!((converted.windows["claudeWeekly"].fraction - 1.0).abs() < 1e-6);
        assert!((converted.windows["claude5h"].fraction - 1.0).abs() < 1e-6);

        // Chưa hết hạn: 3p-weekly đã qua reset nhưng fraction == 1.0 nên không trigger
        assert!(!has_expired_quota_reset(&converted, now));
        // Đúng mốc +4s -> chưa trigger; +5s -> trigger
        assert!(!has_expired_quota_reset(&converted, now + 604_000));
        assert!(has_expired_quota_reset(&converted, now + 605_000));
    }
}
