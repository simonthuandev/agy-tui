use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str;

use serde::Deserialize;
use serde_json::Value;

use crate::config::AppPaths;
use crate::data::protobuf::{field_bytes, proto_fields};
use crate::data::{file_fingerprint, file_mtime_ms, is_valid_id, open_sqlite_readonly};

const FALLBACK_LIMIT: u64 = 512_000;

#[derive(Debug, Clone, Default, PartialEq)]
#[allow(dead_code)]
pub struct ContextSummary {
    pub conversation_id: Option<String>,
    pub available: bool,
    pub is_empty: bool,
    pub updated_at_ms: i64,
    pub used_tokens: u64,
    pub context_limit: u64,
    pub used_pct: f64,
    pub model: String,
    pub model_label: String,
    pub free_tokens: u64,
    pub cache_hit_rate: f64,
    pub cache_read_tokens: u64,
    pub bar_cached_tokens: u64,
    pub compaction_count: u64,
    pub is_orchestrator: bool,
    pub planner_tokens: u64,
    pub planner_short: String,
    pub executor_tokens: u64,
    pub executor_short: String,
    pub last_input_tokens: u64,
    pub last_output_tokens: u64,
    pub agent_state: Option<String>,
}

/// Dữ liệu live được `agy` đẩy qua hook `statusLine` (`stdin` JSON).
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct StatusLineModel {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct StatusLineCurrentUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub prompt_tokens: u64,
    #[serde(alias = "cache_read_input_tokens")]
    pub cache_read_tokens: u64,
    pub cache_creation_input_tokens: u64,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct StatusLineContextWindow {
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub context_window_size: u64,
    pub used_percentage: f64,
    pub remaining_percentage: f64,
    pub current_usage: Option<StatusLineCurrentUsage>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct StatusLineQuotaEntry {
    pub remaining_fraction: f64,
    pub reset_time: Option<String>,
    pub reset_in_seconds: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct StatusLineSnapshot {
    pub conversation_id: String,
    pub session_id: String,
    pub agent_state: String,
    pub model: Option<StatusLineModel>,
    pub context_window: Option<StatusLineContextWindow>,
    pub quota: Option<HashMap<String, StatusLineQuotaEntry>>,
    pub plan_tier: String,
}

pub fn read_statusline_snapshot(path: &Path) -> Option<StatusLineSnapshot> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<StatusLineSnapshot>(trimmed).ok()
}

#[derive(Debug, Clone, Default)]
pub struct DatabaseMeta {
    pub model: Option<String>,
    pub limit: u64,
    pub retry: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StepRecord {
    #[serde(rename = "type")]
    pub step_type: String,
    pub step_index: Option<i64>,
    pub created_at: Option<String>,
    pub source: Option<String>,
    pub tool_name: Option<String>,
    pub model: Option<String>,
    pub content: Option<String>,
    pub thinking: Option<String>,
    pub estimated_tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub context_limit: Option<u64>,
    pub context_window: Option<u64>,
    pub max_context_tokens: Option<u64>,
    pub media: Option<Vec<Value>>,
    pub tool_calls: Option<Vec<Value>>,
    #[serde(skip)]
    pub raw_json: String,
}

impl StepRecord {
    fn prompt_tokens(&self) -> u64 {
        self.input_tokens.unwrap_or(0) + self.cache_read_tokens.unwrap_or(0)
    }

    fn key(&self) -> String {
        if let Some(idx) = self.step_index {
            format!("index:{idx}")
        } else {
            format!(
                "row:{}:{}:{}",
                self.step_type,
                self.created_at.as_deref().unwrap_or(""),
                self.raw_json
            )
        }
    }

    fn merge_from(&mut self, newer: Self) {
        if newer.step_index.is_some() {
            self.step_index = newer.step_index;
        }
        if newer.created_at.is_some() {
            self.created_at = newer.created_at;
        }
        if newer.source.is_some() {
            self.source = newer.source;
        }
        if newer.tool_name.is_some() {
            self.tool_name = newer.tool_name;
        }
        if newer.model.is_some() {
            self.model = newer.model;
        }
        if newer.content.is_some() {
            self.content = newer.content;
        }
        if newer.thinking.is_some() {
            self.thinking = newer.thinking;
        }
        if newer.estimated_tokens.is_some() {
            self.estimated_tokens = newer.estimated_tokens;
        }
        if newer.input_tokens.is_some() {
            self.input_tokens = newer.input_tokens;
        }
        if newer.output_tokens.is_some() {
            self.output_tokens = newer.output_tokens;
        }
        if newer.cache_read_tokens.is_some() {
            self.cache_read_tokens = newer.cache_read_tokens;
        }
        if newer.context_limit.is_some() {
            self.context_limit = newer.context_limit;
        }
        if newer.context_window.is_some() {
            self.context_window = newer.context_window;
        }
        if newer.max_context_tokens.is_some() {
            self.max_context_tokens = newer.max_context_tokens;
        }
        if newer.media.is_some() {
            self.media = newer.media;
        }
        if newer.tool_calls.is_some() {
            self.tool_calls = newer.tool_calls;
        }
        if !newer.raw_json.is_empty() {
            self.raw_json = newer.raw_json;
        }
    }
}

pub fn model_id_lookup(id: u64) -> Option<&'static str> {
    match id {
        246 => Some("gemini-2.5-pro"),
        312 => Some("gemini-2.5-flash"),
        313 | 329 => Some("gemini-2.5-flash-thinking"),
        330 => Some("gemini-2.5-flash-lite"),
        281 | 282 => Some("claude-sonnet-4"),
        290 | 291 => Some("claude-opus-4"),
        333 | 334 => Some("claude-sonnet-4-5"),
        340 | 341 => Some("claude-haiku-4-5"),
        342 => Some("gpt-oss-120b-medium"),
        1016 | 1036 | 1037 => Some("gemini-3.1-pro"),
        1018 | 1047 | 1084 => Some("gemini-3-flash-preview"),
        1020 => Some("gemini-3.5-flash-medium"),
        1021 => Some("gemini-3.1-flash-image"),
        1026 => Some("claude-opus-4-6"),
        1035 => Some("claude-sonnet-4-6"),
        1050 => Some("gemini-3.1-flash-lite"),
        1071 => Some("gemini-3.6-flash-high"),
        1072 => Some("gemini-3.6-flash-medium"),
        1073 => Some("gemini-3.6-flash-low"),
        1132 | 1133 => Some("gemini-3.5-flash-high"),
        1187 => Some("gemini-3.5-flash-extra-low"),
        1196 | 1266 => Some("gemini-3.6-flash"),
        1298 => Some("gemini-3.7-flash-high"),
        1299 => Some("gemini-3.7-flash-medium"),
        1300 => Some("gemini-3.7-flash-low"),
        1301 => Some("gemini-3.7-flash-tiered"),
        1318 => Some("gemini-3.8-flash-high"),
        1319 => Some("gemini-3.8-flash-medium"),
        1320 => Some("gemini-3.8-flash-low"),
        1322 => Some("gemini-3.8-flash-tiered"),
        1400 => Some("claude-opus-5-5-low"),
        1401 => Some("claude-opus-5-5-medium"),
        1402 => Some("claude-opus-5-5-high"),
        1403 => Some("claude-sonnet-5-5-low"),
        1404 => Some("claude-sonnet-5-5-medium"),
        1405 => Some("claude-sonnet-5-5-high"),
        1417 => Some("gemini-4-argon-high"),
        1418 => Some("gemini-4-argon-medium"),
        1419 => Some("gemini-4-argon-low"),
        1427 => Some("gemini-4-carbon-high"),
        1437 => Some("gemini-4-carbon-medium"),
        1438 => Some("gemini-4-carbon-low"),
        1525 => Some("gemini-4-hydrogen-high"),
        1526 => Some("gemini-4-hydrogen-medium"),
        1527 => Some("gemini-4-hydrogen-low"),
        1528 => Some("gemini-4-hydrogen-xhigh"),
        1532 | 1537 => Some("gemini-4-neon-high"),
        1667 => Some("gemini-pro-orchestrator"),
        1669 => Some("gemini-flash-worker-agy"),
        1681 => Some("gemini-pro-orchestrator-argon"),
        _ => None,
    }
}

/// Chuẩn hóa tên model sang slug viết thường nối bằng `-`.
pub fn model_slug(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return String::new();
    }
    // Chuyển đuôi ` (High)` thành `-high`
    if s.ends_with(')') {
        if let Some(open) = s.rfind('(') {
            let inner = s[open + 1..s.len() - 1].to_string();
            let prefix = s[..open].trim_end().to_string();
            s = format!("{prefix}-{inner}");
        }
    }
    // Gom chuỗi khoảng trắng thành `-`
    let mut collapsed = String::with_capacity(s.len());
    let mut in_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                collapsed.push('-');
                in_ws = true;
            }
        } else {
            in_ws = false;
            collapsed.push(ch);
        }
    }
    // Đảo `claude-<ver>-<family>` -> `claude-<family>-<ver>`
    let parts: Vec<&str> = collapsed.split('-').collect();
    let reordered = if parts.len() >= 3
        && parts[0] == "claude"
        && parts[1].chars().next().is_some_and(|c| c.is_ascii_digit())
        && parts[1]
            .split('.')
            .all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit()))
        && matches!(parts[2], "sonnet" | "opus" | "haiku")
    {
        let mut new_parts = vec!["claude", parts[2], parts[1]];
        new_parts.extend_from_slice(&parts[3..]);
        new_parts.join("-")
    } else {
        collapsed
    };
    // Đổi dấu chấm ngay sau `claude-<word>-<num>.` thành `-`
    let sub: Vec<&str> = reordered.split('-').collect();
    if sub.len() >= 3
        && sub[0] == "claude"
        && sub[1]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && sub[2].contains('.')
    {
        if let Some((maj, rest)) = sub[2].split_once('.') {
            if !maj.is_empty() && maj.chars().all(|c| c.is_ascii_digit()) {
                let mut rebuilt = vec![
                    sub[0].to_string(),
                    sub[1].to_string(),
                    format!("{maj}-{rest}"),
                ];
                for p in &sub[3..] {
                    rebuilt.push((*p).to_string());
                }
                return rebuilt.join("-");
            }
        }
    }
    reordered
}

/// Định dạng tên model dễ đọc cho UI.
pub fn model_label(model: &str) -> String {
    if model.is_empty() {
        return "Default model".to_string();
    }
    if model.contains("Orchestrator") {
        return model.to_string();
    }
    if model == "gemini-pro-orchestrator" {
        return "Orchestrator (Carbon)".to_string();
    }
    if model == "gemini-pro-orchestrator-argon" {
        return "Orchestrator (Argon)".to_string();
    }
    let parts: Vec<&str> = model.split('-').collect();
    let adjusted = if parts.len() >= 4
        && parts[0] == "claude"
        && !parts[1].is_empty()
        && parts[1]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !parts[2].is_empty()
        && parts[2].chars().all(|c| c.is_ascii_digit())
        && !parts[3].is_empty()
        && parts[3].chars().all(|c| c.is_ascii_digit())
    {
        let mut merged = vec![
            parts[0].to_string(),
            parts[1].to_string(),
            format!("{}.{}", parts[2], parts[3]),
        ];
        for p in &parts[4..] {
            merged.push((*p).to_string());
        }
        merged
    } else {
        parts.into_iter().map(str::to_string).collect()
    };

    adjusted
        .into_iter()
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn trim_decimal_one(val: f64, precise: bool) -> String {
    let raw = if precise {
        format!("{val:.1}")
    } else {
        format!("{val:.0}")
    };
    if raw.contains('.') {
        raw.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        raw
    }
}

/// Rút gọn số lượng token (`512000` -> `512k`, `1500000` -> `1.5M`).
#[allow(dead_code)]
pub fn compact_tokens(value: u64, precise: bool) -> String {
    if value >= 1_000_000 {
        return format!("{}M", trim_decimal_one(value as f64 / 1_000_000.0, true));
    }
    if value < 1_000 {
        return value.to_string();
    }
    let thousands = value as f64 / 1_000.0;
    format!(
        "{}k",
        trim_decimal_one(thousands, precise || thousands < 99.95)
    )
}

fn model_family(slug: &str) -> String {
    let lower = slug.to_ascii_lowercase();
    let mut parts: Vec<&str> = lower.split('-').filter(|p| !p.is_empty()).collect();
    while let Some(&last) = parts.last() {
        if matches!(
            last,
            "low" | "medium" | "high" | "xhigh" | "max" | "extra" | "tiered" | "preview"
        ) {
            parts.pop();
        } else {
            break;
        }
    }
    if parts.is_empty() {
        lower
    } else {
        parts.join("-")
    }
}

fn is_known_executor_family(family: &str) -> bool {
    !family.is_empty()
        && !family.contains("orchestrator")
        && (family.contains("hydrogen")
            || family.contains("helium")
            || family.contains("flash")
            || family.contains("worker"))
}

fn orchestrator_planner_hint(meta: &str) -> Option<String> {
    let lower = meta.to_ascii_lowercase();
    if !lower.contains("orchestrator") {
        return None;
    }
    if let Some(start) = lower.find('(') {
        if let Some(end_rel) = lower[start + 1..].find(')') {
            let inside = lower[start + 1..start + 1 + end_rel].trim();
            if let Some(word) = inside
                .split(|c: char| !c.is_ascii_alphanumeric())
                .find(|w| !w.is_empty())
            {
                return Some(word.to_string());
            }
        }
    }
    if let Some(pos) = lower.find("orchestrator-") {
        let rest = &lower[pos + "orchestrator-".len()..];
        if let Some(tok) = rest
            .split('-')
            .find(|t| !t.is_empty() && !matches!(*t, "low" | "medium" | "high" | "xhigh" | "max"))
        {
            return Some(tok.to_string());
        }
    }
    None
}

/// Rút gọn tên dòng model cho phần tóm tắt `Plan / Exec`.
pub fn short_model_tag(slug: &str) -> String {
    let lower = slug.to_ascii_lowercase();
    if lower.contains("neon") {
        return "Neon".to_string();
    }
    if lower.contains("carbon") {
        return "Carbon".to_string();
    }
    if lower.contains("argon") {
        return "Argon".to_string();
    }
    if lower.contains("hydrogen") {
        return "Hyd".to_string();
    }
    if lower.contains("helium") {
        return "Hel".to_string();
    }
    if lower.contains("flash") {
        return "Flash".to_string();
    }
    if lower.contains("opus") {
        return "Opus".to_string();
    }
    if lower.contains("sonnet") {
        return "Sonnet".to_string();
    }
    if lower.contains("haiku") {
        return "Haiku".to_string();
    }
    for part in lower.split('-') {
        if !part.is_empty()
            && !matches!(
                part,
                "gemini"
                    | "claude"
                    | "gpt"
                    | "pro"
                    | "orchestrator"
                    | "low"
                    | "medium"
                    | "high"
                    | "xhigh"
                    | "max"
                    | "extra"
                    | "tiered"
                    | "preview"
                    | "worker"
                    | "agy"
            )
            && !part.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                return format!("{}{}", first.to_uppercase(), chars.as_str());
            }
        }
    }
    model_label(slug)
}

impl ContextSummary {
    /// Hợp nhất telemetry live từ hook `statusLine` vào tóm tắt Context.
    pub fn apply_statusline(&mut self, snap: &StatusLineSnapshot) {
        if !snap.agent_state.is_empty() {
            self.agent_state = Some(snap.agent_state.clone());
        }
        if let Some(ref m) = snap.model {
            let name = if !m.display_name.is_empty() {
                m.display_name.as_str()
            } else {
                m.id.as_str()
            };
            if !name.is_empty() {
                self.model_label = model_label(name);
                if self.model.is_empty() {
                    let slug_src = if !m.id.is_empty() {
                        m.id.as_str()
                    } else {
                        m.display_name.as_str()
                    };
                    self.model = model_slug(slug_src);
                }
                if m.display_name.to_ascii_lowercase().contains("orchestrator")
                    || m.id.to_ascii_lowercase().contains("orchestrator")
                {
                    self.is_orchestrator = true;
                }
            }
        }

        if self.used_tokens == 0 {
            if let Some(ref cw) = snap.context_window {
                if let Some(ref cu) = cw.current_usage {
                    let prompt = if cu.prompt_tokens > 0 {
                        cu.prompt_tokens
                    } else {
                        cu.input_tokens + cu.cache_read_tokens + cu.cache_creation_input_tokens
                    };
                    let live_total = prompt + cu.output_tokens;
                    if live_total > 0 {
                        let limit = if self.context_limit > 0 {
                            self.context_limit
                        } else {
                            FALLBACK_LIMIT
                        };
                        self.used_tokens = live_total;
                        self.context_limit = limit;
                        self.used_pct = ratio(live_total, limit);
                        self.free_tokens = limit.saturating_sub(live_total);
                        self.cache_read_tokens = cu.cache_read_tokens;
                        self.cache_hit_rate = ratio(cu.cache_read_tokens, prompt);
                        self.bar_cached_tokens = cu.cache_read_tokens.min(live_total);
                        self.last_input_tokens = prompt.saturating_sub(cu.cache_read_tokens);
                        self.last_output_tokens = cu.output_tokens;
                        self.available = true;
                        self.is_empty = false;
                    }
                }
            }
        }
    }
}

fn is_known_model_prefix(name: &str) -> bool {
    name.starts_with("gemini-") || name.starts_with("claude-") || name.starts_with("gpt-")
}

fn is_internal_worker_alias(name: &str) -> bool {
    if name == "gemini-4-argon-b" || name == "gemini-4-argon-f" || name == "gemini-3.8-flash-n" {
        return true;
    }
    if let Some(rest) = name.strip_prefix("gemini-3-flash-") {
        return matches!(rest, "agent" | "agent-a" | "agent-b" | "a" | "b");
    }
    false
}

/// Trích tên model từ `antigravity_state.pbtxt`.
pub fn selected_model_from_state(text: &str) -> String {
    let Some(pos) = text.find("last_selected_agent_model") else {
        return String::new();
    };
    let mut rest = &text[pos + "last_selected_agent_model".len()..];
    rest = rest.trim_start();
    let Some(after_colon) = rest.strip_prefix(':') else {
        return String::new();
    };
    let mut val_part = after_colon.trim_start();
    if let Some(unquoted) = val_part.strip_prefix('"') {
        val_part = unquoted;
    }
    let selected: String = val_part
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.' || *c == '-')
        .collect();
    if selected.is_empty() {
        return String::new();
    }

    if let Some(num_str) = selected.strip_prefix("MODEL_PLACEHOLDER_M") {
        if !num_str.is_empty() && num_str.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(num) = num_str.parse::<u64>() {
                return model_id_lookup(1000 + num).unwrap_or("").to_string();
            }
        }
    }

    let legacy_norm = selected
        .trim_start_matches("MODEL_GOOGLE_")
        .trim_start_matches("MODEL_OPENAI_")
        .trim_start_matches("MODEL_");
    if matches!(
        legacy_norm,
        "GEMINI_2_5_FLASH" | "GEMINI_2_5_PRO" | "GPT_OSS_120B_MEDIUM" | "CLAUDE_4_5_HAIKU"
    ) {
        let converted = legacy_norm
            .to_ascii_lowercase()
            .replace("2_5", "2.5")
            .replace("4_5", "4.5")
            .replace('_', "-");
        return model_slug(&converted);
    }

    let lower = selected.to_ascii_lowercase();
    if lower.starts_with("gemini-") || lower.starts_with("claude-") || lower.starts_with("gpt-") {
        model_slug(&selected)
    } else {
        String::new()
    }
}

fn proto_model_name(bytes: &[u8], field: u32) -> String {
    let fields = proto_fields(bytes);
    let Some(val) = fields.get(&field).and_then(|v| v.as_bytes()) else {
        return String::new();
    };
    str::from_utf8(val).map(model_slug).unwrap_or_default()
}

fn metadata_model(bytes: &[u8], is_step: bool) -> Option<String> {
    let root = proto_fields(bytes);
    let data_slice = if is_step {
        bytes
    } else {
        root.get(&1).and_then(|v| v.as_bytes())?
    };
    let data = proto_fields(data_slice);
    let model_slice = if is_step {
        data.get(&24).and_then(|v| v.as_bytes())
    } else {
        Some(data_slice)
    };
    let model_fields = model_slice.map(proto_fields).unwrap_or_default();

    let n1 = model_slice
        .map(|b| proto_model_name(b, if is_step { 12 } else { 19 }))
        .unwrap_or_default();
    let n2 = model_slice
        .map(|b| proto_model_name(b, if is_step { 8 } else { 21 }))
        .unwrap_or_default();

    for cand in [&n1, &n2] {
        if is_known_model_prefix(cand) && !is_internal_worker_alias(cand) {
            return Some(cand.clone());
        }
    }

    let direct_id = model_fields
        .get(if is_step { &1 } else { &3 })
        .and_then(|v| v.as_varint());
    if let Some(name) = direct_id.and_then(model_id_lookup) {
        return Some(name.to_string());
    }

    let nested_id = data
        .get(if is_step { &9 } else { &4 })
        .and_then(|v| v.as_bytes())
        .and_then(|b| proto_fields(b).get(&1).and_then(|v| v.as_varint()));
    if let Some(name) = nested_id.and_then(model_id_lookup) {
        return Some(name.to_string());
    }

    [n1, n2]
        .into_iter()
        .find(|cand| is_known_model_prefix(cand))
}

pub fn read_database_meta(db_path: &Path) -> DatabaseMeta {
    let Some(conn) = open_sqlite_readonly(db_path) else {
        return DatabaseMeta {
            retry: true,
            ..Default::default()
        };
    };

    use std::collections::HashSet;

    let mut tbl_stmt_opt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .ok();
    let tables: HashSet<String> = match tbl_stmt_opt.as_mut() {
        Some(tbl_stmt) => tbl_stmt
            .query_map([], |row| row.get::<_, String>(0))
            .ok()
            .map(|iter| iter.flatten().collect())
            .unwrap_or_default(),
        None => {
            return DatabaseMeta {
                retry: true,
                ..Default::default()
            };
        }
    };

    let mut models: Vec<String> = Vec::new();
    let mut gen_limit: u64 = 0;

    if tables.contains("steps") {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT metadata FROM steps WHERE metadata IS NOT NULL ORDER BY idx DESC LIMIT 8",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)) {
                for meta in rows.flatten() {
                    if let Some(m) = metadata_model(&meta, true) {
                        models.push(m);
                    }
                }
            }
        }
    }

    if tables.contains("gen_metadata") {
        if let Ok(mut stmt) =
            conn.prepare("SELECT data FROM gen_metadata ORDER BY rowid DESC LIMIT 5")
        {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)) {
                for data in rows.flatten() {
                    if let Some(m) = metadata_model(&data, false) {
                        models.push(m);
                    }
                    if gen_limit == 0 {
                        if let Some(v) = field_bytes(&data, 1)
                            .and_then(|b| field_bytes(b, 9))
                            .and_then(|b| field_bytes(b, 10))
                            .and_then(|b| crate::data::protobuf::field_varint(b, 4))
                        {
                            gen_limit = v;
                        }
                    }
                }
            }
        }
    }

    let mut limit: u64 = 0;
    if tables.contains("executor_metadata") {
        if let Ok(data) = conn.query_row(
            "SELECT data FROM executor_metadata ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get::<_, Vec<u8>>(0),
        ) {
            if let Some(v) = field_bytes(&data, 10)
                .and_then(|b| field_bytes(b, 2))
                .and_then(|b| crate::data::protobuf::field_varint(b, 5))
            {
                limit = v;
            }
        }
    }

    let picked_model = models
        .iter()
        .find(|m| !m.is_empty() && m.as_str() != "gemini-flash-worker-agy")
        .or_else(|| models.iter().find(|m| !m.is_empty()))
        .cloned();

    DatabaseMeta {
        model: picked_model,
        limit: if limit > 0 { limit } else { gen_limit },
        retry: false,
    }
}

/// Đọc fallback từng step trực tiếp từ bảng `steps` của `<uuid>.db` khi chưa có file JSONL.
pub fn read_database_steps(db_path: &Path) -> Vec<StepRecord> {
    let Some(conn) = open_sqlite_readonly(db_path) else {
        return Vec::new();
    };
    let has_steps: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'steps')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    if has_steps == 0 {
        return Vec::new();
    }

    let Ok(mut stmt) = conn.prepare(
        "SELECT idx, step_type, metadata, length(step_payload) AS payload_len
         FROM steps
         ORDER BY idx ASC",
    ) else {
        return Vec::new();
    };

    let Ok(rows) = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<Vec<u8>>>(2)?,
            row.get::<_, Option<i64>>(3)?.unwrap_or(0),
        ))
    }) else {
        return Vec::new();
    };

    let mut mapped = Vec::new();
    for (idx, step_type, metadata, payload_len) in rows.flatten() {
        let est = ((payload_len.max(0) as f64) / 4.0).ceil().max(1.0) as u64;
        match step_type {
            14 => mapped.push(StepRecord {
                step_type: "USER_INPUT".to_string(),
                step_index: Some(idx),
                estimated_tokens: Some(est),
                ..Default::default()
            }),
            15 => {
                let usage_fields = metadata
                    .as_deref()
                    .and_then(|m| field_bytes(m, 9))
                    .map(proto_fields)
                    .unwrap_or_default();
                let inp = usage_fields
                    .get(&2)
                    .and_then(|v| v.as_varint())
                    .unwrap_or(0);
                let out = usage_fields
                    .get(&3)
                    .and_then(|v| v.as_varint())
                    .unwrap_or(0);
                let cache = usage_fields
                    .get(&5)
                    .and_then(|v| v.as_varint())
                    .unwrap_or(0);
                mapped.push(StepRecord {
                    step_type: "PLANNER_RESPONSE".to_string(),
                    step_index: Some(idx),
                    input_tokens: Some(inp),
                    output_tokens: Some(out),
                    cache_read_tokens: Some(cache),
                    content: Some(String::new()),
                    thinking: Some(String::new()),
                    tool_calls: Some(Vec::new()),
                    ..Default::default()
                });
            }
            132 => {
                let tool_name = metadata
                    .as_deref()
                    .and_then(|m| field_bytes(m, 4))
                    .and_then(|b| field_bytes(b, 2))
                    .and_then(|s| str::from_utf8(s).ok())
                    .map(str::to_string);
                mapped.push(StepRecord {
                    step_type: "TOOL_RESULT".to_string(),
                    step_index: Some(idx),
                    tool_name,
                    estimated_tokens: Some(est),
                    ..Default::default()
                });
            }
            _ => mapped.push(StepRecord {
                step_type: "SYSTEM_MESSAGE".to_string(),
                step_index: Some(idx),
                estimated_tokens: Some(est),
                ..Default::default()
            }),
        }
    }

    mapped
}

pub fn parse_jsonl_steps(text: &str) -> Vec<StepRecord> {
    let mut steps = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(mut step) = serde_json::from_str::<StepRecord>(trimmed) {
            if !step.step_type.is_empty() {
                step.raw_json = trimmed.to_string();
                steps.push(step);
            }
        }
    }
    steps
}

pub fn merge_steps(
    full: Vec<StepRecord>,
    compact: Vec<StepRecord>,
    compact_is_older: bool,
) -> Vec<StepRecord> {
    if full.is_empty() {
        return compact;
    }
    if compact.is_empty() {
        return full;
    }

    let mut positions = HashMap::with_capacity(full.len());
    for (idx, step) in full.iter().enumerate() {
        positions.insert(step.key(), idx);
    }

    let mut anchor_pos: Option<usize> = None;
    for (idx, step) in compact.iter().enumerate().rev() {
        if positions.contains_key(&step.key()) {
            anchor_pos = Some(idx);
            break;
        }
    }

    let last = full.last().expect("non-empty full verified");
    let start_tail = anchor_pos.map_or(0, |a| a + 1);
    let tail: Vec<StepRecord> = compact[start_tail..]
        .iter()
        .filter(|step| {
            if let (Some(last_idx), Some(step_idx)) = (last.step_index, step.step_index) {
                step_idx > last_idx
            } else if let (Some(lc), Some(sc)) =
                (last.created_at.as_deref(), step.created_at.as_deref())
            {
                if !lc.is_empty() && !sc.is_empty() {
                    return sc > lc;
                }
                !compact_is_older
            } else {
                !compact_is_older
            }
        })
        .cloned()
        .collect();

    let mut merged = full;
    if let Some(a) = anchor_pos {
        if positions.get(&compact[a].key()) == Some(&(merged.len() - 1)) && !compact_is_older {
            if let Some(last_mut) = merged.last_mut() {
                last_mut.merge_from(compact[a].clone());
            }
        }
    }
    merged.extend(tail);
    merged
}

#[derive(Default)]
struct Totals {
    messages: u64,
    replies: u64,
    tools: u64,
    system: u64,
}

impl Totals {
    fn sum(&self) -> u64 {
        self.messages + self.replies + self.tools + self.system
    }
}

fn ratio(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        (part as f64) / (total as f64) * 100.0
    }
}

pub fn summarize_steps(
    steps: &[StepRecord],
    id: Option<&str>,
    known: bool,
    database: &DatabaseMeta,
    selected: &str,
    updated_at_ms: i64,
) -> ContextSummary {
    struct WindowResponse<'a> {
        slug: String,
        family: String,
        prompt: u64,
        out: u64,
        cache: u64,
        step: &'a StepRecord,
    }

    let mut active_responses: Vec<WindowResponse<'_>> = Vec::new();
    let mut last_prompt_by_family: HashMap<String, u64> = HashMap::new();
    let mut pending_checkpoint = false;
    let mut pre_planner_est: u64 = 0;
    let mut compaction_count: u64 = 0;

    for step in steps {
        if step.step_type == "CHECKPOINT" {
            compaction_count += 1;
            active_responses.clear();
            last_prompt_by_family.clear();
            pre_planner_est = 0;
            pending_checkpoint = true;
            continue;
        }

        if step.step_type == "PLANNER_RESPONSE" {
            let prompt = step.prompt_tokens();
            if prompt == 0 {
                continue;
            }
            let out = step.output_tokens.unwrap_or(0);
            let cache = step.cache_read_tokens.unwrap_or(0);
            let slug = step.model.as_deref().map(model_slug).unwrap_or_default();
            let family = model_family(&slug);

            // Chỉ coi là auto-compact ngầm khi CÙNG một dòng model tụt sâu (>45% và >50k),
            // tránh đếm nhầm khi resume chat cũ bị server trim nhẹ (~15–20%) hoặc đổi model.
            if !pending_checkpoint {
                if let Some(&prev_prompt) = last_prompt_by_family.get(&family) {
                    let threshold = 50_000_f64.max(prev_prompt as f64 * 0.45);
                    if prev_prompt > prompt && ((prev_prompt - prompt) as f64) > threshold {
                        compaction_count += 1;
                        active_responses.clear();
                        last_prompt_by_family.clear();
                    }
                }
            }

            pending_checkpoint = false;
            pre_planner_est = 0;
            last_prompt_by_family.insert(family.clone(), prompt);
            active_responses.push(WindowResponse {
                slug,
                family,
                prompt,
                out,
                cache,
                step,
            });
            continue;
        }

        if active_responses.is_empty() {
            pre_planner_est += step.estimated_tokens.unwrap_or(0);
        }
    }

    let meta_model_raw = database
        .model
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| (!selected.is_empty()).then_some(selected))
        .unwrap_or("");
    let meta_is_orchestrator = meta_model_raw.to_ascii_lowercase().contains("orchestrator");

    // Gom các họ model xuất hiện trong cửa sổ hiện tại theo thứ tự lần đầu xuất hiện.
    let mut distinct_families: Vec<(String, usize)> = Vec::new();
    let mut family_index_map: HashMap<String, usize> = HashMap::new();
    let mut has_alternation = false;
    let mut prev_family: Option<&str> = None;
    let mut finished_families: HashSet<String> = HashSet::new();

    for (idx, resp) in active_responses.iter().enumerate() {
        if resp.family.is_empty() {
            continue;
        }
        if let Some(&pos) = family_index_map.get(&resp.family) {
            distinct_families[pos].1 = idx;
        } else {
            family_index_map.insert(resp.family.clone(), distinct_families.len());
            distinct_families.push((resp.family.clone(), idx));
        }

        if let Some(prev) = prev_family {
            if prev != resp.family.as_str() {
                finished_families.insert(prev.to_string());
                if finished_families.contains(&resp.family) {
                    has_alternation = true;
                }
            }
        }
        prev_family = Some(&resp.family);
    }

    let is_multi_model_orchestrator = distinct_families.len() >= 2
        && (meta_is_orchestrator
            || has_alternation
            || distinct_families
                .iter()
                .any(|(f, _)| is_known_executor_family(f)));
    let is_orchestrator = is_multi_model_orchestrator || meta_is_orchestrator;

    let mut planner_tokens = 0u64;
    let mut executor_tokens = 0u64;
    let mut planner_short = String::new();
    let mut executor_short = String::new();
    let mut planner_slug: Option<String> = None;

    let used_tokens = if is_multi_model_orchestrator {
        let hint = orchestrator_planner_hint(meta_model_raw);
        let planner_family = hint
            .as_deref()
            .and_then(|h| {
                distinct_families
                    .iter()
                    .find(|(f, _)| f.contains(h))
                    .map(|(f, _)| f.clone())
            })
            .or_else(|| {
                distinct_families
                    .iter()
                    .find(|(f, _)| !is_known_executor_family(f))
                    .map(|(f, _)| f.clone())
            })
            .unwrap_or_else(|| distinct_families[0].0.clone());

        let executor_family = distinct_families
            .iter()
            .filter(|(f, _)| f != &planner_family)
            .max_by_key(|(_, last_idx)| *last_idx)
            .map(|(f, _)| f.clone())
            .expect("distinct_families has at least 2 entries");

        let last_planner_idx = active_responses
            .iter()
            .rposition(|r| r.family == planner_family)
            .expect("planner family exists in active_responses");
        let last_executor_idx = active_responses
            .iter()
            .rposition(|r| r.family == executor_family)
            .expect("executor family exists in active_responses");

        let lp = &active_responses[last_planner_idx];
        let le = &active_responses[last_executor_idx];

        let mut first_exec_after: Option<u64> = None;
        let mut last_exec_after: Option<(u64, u64)> = None;
        for r in &active_responses[(last_planner_idx + 1)..] {
            if r.family == executor_family {
                if first_exec_after.is_none() {
                    first_exec_after = Some(r.prompt);
                }
                last_exec_after = Some((r.prompt, r.out));
            }
        }
        let exec_delta = match (first_exec_after, last_exec_after) {
            (Some(first_p), Some((last_p, last_o))) => (last_p + last_o).saturating_sub(first_p),
            _ => 0,
        };

        planner_tokens = lp.prompt + lp.out + exec_delta;
        executor_tokens = le.prompt + le.out;
        planner_short = short_model_tag(&lp.slug);
        executor_short = short_model_tag(&le.slug);
        planner_slug = Some(lp.slug.clone());
        planner_tokens
    } else if let Some(last) = active_responses.last() {
        let total = last.prompt + last.out;
        if meta_is_orchestrator {
            planner_tokens = total;
            planner_short = short_model_tag(&last.slug);
            planner_slug = Some(last.slug.clone());
        }
        total
    } else {
        pre_planner_est
    };

    let latest_resp = active_responses.last();
    let latest_step = latest_resp.map(|r| r.step);

    let (cache_read_tokens, cache_hit_rate, last_input_tokens, last_output_tokens) =
        if !pending_checkpoint {
            if let Some(last) = latest_resp {
                (
                    last.cache,
                    ratio(last.cache, last.prompt),
                    last.prompt.saturating_sub(last.cache),
                    last.out,
                )
            } else {
                (0, 0.0, 0, 0)
            }
        } else {
            (0, 0.0, 0, 0)
        };

    let bar_cached_tokens = if is_orchestrator {
        ((used_tokens as f64) * (cache_hit_rate / 100.0)).round() as u64
    } else {
        cache_read_tokens
    }
    .min(used_tokens);

    let model = database
        .model
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| (!selected.is_empty()).then(|| selected.to_string()))
        .or_else(|| planner_slug.filter(|s| !s.is_empty()))
        .or_else(|| {
            latest_resp
                .map(|r| r.slug.clone())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    let display_label = if is_orchestrator && !planner_short.is_empty() {
        format!("Orchestrator ({planner_short})")
    } else {
        model_label(&model)
    };

    let ledger_limit = latest_step
        .and_then(|l| l.context_limit.filter(|&v| v > 0))
        .or_else(|| latest_step.and_then(|l| l.context_window.filter(|&v| v > 0)))
        .or_else(|| latest_step.and_then(|l| l.max_context_tokens.filter(|&v| v > 0)))
        .unwrap_or(0);

    let context_limit = if database.limit > 0 {
        database.limit
    } else if ledger_limit > 0 {
        ledger_limit
    } else if is_known_model_prefix(&model) && !model.contains("orchestrator") && !is_orchestrator {
        256_000
    } else {
        FALLBACK_LIMIT
    };

    let used_pct = ratio(used_tokens, context_limit);

    ContextSummary {
        conversation_id: id.map(str::to_string),
        available: used_tokens > 0,
        is_empty: known && used_tokens == 0,
        updated_at_ms,
        used_tokens,
        context_limit,
        used_pct,
        model,
        model_label: display_label,
        free_tokens: context_limit.saturating_sub(used_tokens),
        cache_hit_rate,
        cache_read_tokens,
        bar_cached_tokens,
        compaction_count,
        is_orchestrator,
        planner_tokens,
        planner_short,
        executor_tokens,
        executor_short,
        last_input_tokens,
        last_output_tokens,
        agent_state: None,
    }
}

/// Bộ đọc Context (transcript JSONL + SQLite fallback) kèm LRU cache theo `mtime:size`.
pub struct ContextEngine {
    paths: AppPaths,
    file_cache: HashMap<PathBuf, (String, Vec<StepRecord>)>,
    model_cache: HashMap<String, (String, DatabaseMeta, String)>,
    summary_cache: HashMap<String, (String, ContextSummary)>,
}

impl ContextEngine {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            file_cache: HashMap::new(),
            model_cache: HashMap::new(),
            summary_cache: HashMap::new(),
        }
    }

    fn read_steps(&mut self, path: &Path) -> Vec<StepRecord> {
        let fp = file_fingerprint(path);
        if fp.is_empty() {
            return Vec::new();
        }
        if let Some((cached_fp, steps)) = self.file_cache.get(path) {
            if cached_fp == &fp {
                return steps.clone();
            }
        }
        let Ok(text) = fs::read_to_string(path) else {
            return Vec::new();
        };
        let steps = parse_jsonl_steps(&text);
        if self.file_cache.len() > 12 {
            if let Some(k) = self.file_cache.keys().next().cloned() {
                self.file_cache.remove(&k);
            }
        }
        self.file_cache
            .insert(path.to_path_buf(), (fp, steps.clone()));
        steps
    }

    /// Đọc tóm tắt Context của `conversation_id` từ `app_data_dir` (mặc định `&self.paths.cli_dir`).
    pub fn read(
        &mut self,
        conversation_id: Option<&str>,
        app_data_dir: Option<&Path>,
    ) -> ContextSummary {
        let Some(id) = conversation_id.filter(|s| is_valid_id(s)) else {
            return summarize_steps(&[], None, false, &DatabaseMeta::default(), "", 0);
        };
        let data_dir = app_data_dir.unwrap_or(&self.paths.cli_dir).to_path_buf();
        let scope = format!("{id}::{}", data_dir.display());

        let logs_dir = self.paths.transcript_logs_dir(&data_dir, id);
        let full_path = logs_dir.join("transcript_full.jsonl");
        let compact_path = logs_dir.join("transcript.jsonl");
        let db_path = data_dir.join("conversations").join(format!("{id}.db"));
        let state_path = data_dir.join("antigravity_state.pbtxt");

        let mut wal_os = db_path.as_os_str().to_os_string();
        wal_os.push("-wal");
        let wal_path = PathBuf::from(wal_os);

        let full_fp = file_fingerprint(&full_path);
        let compact_fp = file_fingerprint(&compact_path);
        let db_fp = file_fingerprint(&db_path);
        let wal_fp = file_fingerprint(&wal_path);
        let state_fp = file_fingerprint(&state_path);
        let model_key = format!("{db_fp}|{wal_fp}|{state_fp}");

        let (database, selected) = match self.model_cache.get(&scope) {
            Some((k, db_meta, sel)) if k == &model_key && !db_meta.retry => {
                (db_meta.clone(), sel.clone())
            }
            _ => {
                let mut db_meta = if fs::metadata(&db_path).map(|m| m.len() > 0).unwrap_or(false) {
                    read_database_meta(&db_path)
                } else {
                    DatabaseMeta::default()
                };
                let mut sel = String::new();
                if db_meta.model.is_none() && state_path.is_file() {
                    match fs::read_to_string(&state_path) {
                        Ok(txt) => sel = selected_model_from_state(&txt),
                        Err(_) => db_meta.retry = true,
                    }
                }
                if !db_meta.retry {
                    if self.model_cache.len() > 12 {
                        if let Some(k) = self.model_cache.keys().next().cloned() {
                            self.model_cache.remove(&k);
                        }
                    }
                    self.model_cache.insert(
                        scope.clone(),
                        (model_key.clone(), db_meta.clone(), sel.clone()),
                    );
                }
                (db_meta, sel)
            }
        };

        let summary_key = format!(
            "{full_fp}|{compact_fp}|{model_key}|{:?}|{}|{selected}",
            database.model, database.limit
        );

        if let Some((k, cached_summary)) = self.summary_cache.get(&scope) {
            if k == &summary_key {
                return cached_summary.clone();
            }
        }

        let full_mtime = file_mtime_ms(&full_path).unwrap_or(0);
        let compact_mtime = file_mtime_ms(&compact_path).unwrap_or(0);
        let compact_is_older = compact_mtime < full_mtime;

        let mut steps = merge_steps(
            self.read_steps(&full_path),
            self.read_steps(&compact_path),
            compact_is_older,
        );
        if steps.is_empty() && fs::metadata(&db_path).map(|m| m.len() > 0).unwrap_or(false) {
            steps = read_database_steps(&db_path);
        }

        let updated_at_ms = [
            full_mtime,
            compact_mtime,
            file_mtime_ms(&db_path).unwrap_or(0),
            file_mtime_ms(&wal_path).unwrap_or(0),
            file_mtime_ms(&state_path).unwrap_or(0),
        ]
        .into_iter()
        .max()
        .unwrap_or(0);

        let summary = summarize_steps(&steps, Some(id), true, &database, &selected, updated_at_ms);

        if self.summary_cache.len() > 12 {
            if let Some(k) = self.summary_cache.keys().next().cloned() {
                self.summary_cache.remove(&k);
            }
        }
        self.summary_cache
            .insert(scope, (summary_key, summary.clone()));
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::protobuf::test_helpers::*;
    use rusqlite::{params, Connection};
    use tempfile::TempDir;

    #[test]
    fn formats_models_and_tokens() {
        assert_eq!(compact_tokens(512, false), "512");
        assert_eq!(compact_tokens(95_800, false), "95.8k");
        assert_eq!(compact_tokens(512_000, false), "512k");
        assert_eq!(compact_tokens(1_500_000, false), "1.5M");

        assert_eq!(model_slug("Gemini 4 Neon (High)"), "gemini-4-neon-high");
        assert_eq!(model_slug("claude-4.5-sonnet"), "claude-sonnet-4-5");
        assert_eq!(model_label("gemini-4-neon-high"), "Gemini 4 Neon High");
        assert_eq!(model_label("claude-sonnet-4-5"), "Claude Sonnet 4.5");
        assert_eq!(
            model_label("gemini-pro-orchestrator"),
            "Orchestrator (Carbon)"
        );
        assert_eq!(model_label("Orchestrator (Neon)"), "Orchestrator (Neon)");

        let pbtxt = "last_selected_agent_model : \"MODEL_PLACEHOLDER_M537\"\n";
        assert_eq!(selected_model_from_state(pbtxt), "gemini-4-neon-high");
    }

    #[test]
    fn summarizes_steps_with_cache_and_compaction() {
        let steps = vec![
            StepRecord {
                step_type: "USER_INPUT".into(),
                content: Some("Hello world".into()),
                estimated_tokens: Some(100),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                input_tokens: Some(4_000),
                cache_read_tokens: Some(16_000),
                output_tokens: Some(1_000),
                content: Some("Sure, checking files.".into()),
                tool_calls: Some(vec![
                    serde_json::json!({"name": "read_file", "path": "a.rs"}),
                ]),
                ..Default::default()
            },
            StepRecord {
                step_type: "TOOL_RESULT".into(),
                tool_name: Some("read_file".into()),
                estimated_tokens: Some(2_000),
                ..Default::default()
            },
            StepRecord {
                step_type: "CHECKPOINT".into(),
                output_tokens: Some(500),
                input_tokens: Some(21_000),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                input_tokens: Some(5_000),
                cache_read_tokens: Some(5_000),
                output_tokens: Some(200),
                content: Some("Done".into()),
                ..Default::default()
            },
        ];

        let summary = summarize_steps(
            &steps,
            Some("abc"),
            true,
            &DatabaseMeta {
                model: Some("gemini-4-neon-high".into()),
                limit: 512_000,
                retry: false,
            },
            "",
            1234,
        );

        assert!(summary.available);
        assert_eq!(summary.compaction_count, 1);
        assert_eq!(summary.used_tokens, 10_200);
        assert_eq!(summary.cache_read_tokens, 5_000);
        assert!((summary.cache_hit_rate - 50.0).abs() < 0.01);
        assert_eq!(summary.last_input_tokens, 5_000);
        assert_eq!(summary.last_output_tokens, 200);
        assert_eq!(summary.model_label, "Gemini 4 Neon High");
    }

    #[test]
    fn orchestrator_tracks_planner_plus_exec_delta_and_ignores_model_switch_drops() {
        let steps = vec![
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(20_000),
                cache_read_tokens: Some(130_308),
                output_tokens: Some(699),
                ..Default::default()
            },
            // Chuyển sang Hydrogen tụt >12% (150.3k -> 130.0k): KHÔNG được đếm là Cmp!
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-hydrogen-xhigh".into()),
                input_tokens: Some(129_989),
                cache_read_tokens: Some(0),
                output_tokens: Some(339),
                ..Default::default()
            },
            // Turn Planner chính ở cuối cửa sổ
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(2_592),
                cache_read_tokens: Some(507_235),
                output_tokens: Some(741),
                ..Default::default()
            },
            // Chuyển sang Executor chạy nối tiếp nhiều step
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-hydrogen-xhigh".into()),
                input_tokens: Some(451_987),
                cache_read_tokens: Some(0),
                output_tokens: Some(270),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-hydrogen-xhigh".into()),
                input_tokens: Some(2_974),
                cache_read_tokens: Some(450_745),
                output_tokens: Some(1_289),
                ..Default::default()
            },
        ];

        let summary = summarize_steps(
            &steps,
            Some("orch"),
            true,
            &DatabaseMeta {
                model: Some("gemini-4-neon-high".into()),
                limit: 512_000,
                retry: false,
            },
            "",
            999,
        );

        assert_eq!(summary.compaction_count, 0);
        assert!(summary.is_orchestrator);
        assert_eq!(summary.model_label, "Orchestrator (Neon)");
        assert_eq!(summary.planner_short, "Neon");
        assert_eq!(summary.executor_short, "Hyd");
        // 509,827 + 741 + ((453,719 + 1,289) - 451,987) = 513,589
        assert_eq!(summary.used_tokens, 513_589);
        assert_eq!(summary.planner_tokens, 513_589);
        assert_eq!(summary.executor_tokens, 455_008);
        assert!(summary.cache_hit_rate > 99.0);
        assert_eq!(summary.cache_read_tokens, 450_745);
        assert_eq!(summary.last_input_tokens, 2_974);
        assert_eq!(summary.last_output_tokens, 1_289);
        assert!(summary.bar_cached_tokens > 500_000);
    }

    #[test]
    fn checkpoint_resets_window_and_imported_chat_has_no_false_compaction() {
        let steps = vec![
            // Chat import từ Desktop bắt đầu giữa chừng ở mức prompt cao
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                step_index: Some(818),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(328_269),
                cache_read_tokens: Some(0),
                output_tokens: Some(500),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                step_index: Some(824),
                model: Some("gemini-4-hydrogen-high".into()),
                input_tokens: Some(280_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(250),
                ..Default::default()
            },
            StepRecord {
                step_type: "CHECKPOINT".into(),
                step_index: Some(1011),
                output_tokens: Some(4_400),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                step_index: Some(1012),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(36_227),
                cache_read_tokens: Some(0),
                output_tokens: Some(400),
                ..Default::default()
            },
        ];

        let summary = summarize_steps(&steps, Some("imp"), true, &DatabaseMeta::default(), "", 10);
        assert_eq!(summary.compaction_count, 1);
        assert_eq!(summary.used_tokens, 36_627);
        assert!(!summary.is_orchestrator);
        assert_eq!(summary.model_label, "Gemini 4 Neon High");
    }

    #[test]
    fn statusline_snapshot_parses_and_merges_cleanly() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("sl.json");
        let raw = r#"{
            "conversation_id": "11111111-1111-1111-1111-111111111111",
            "agent_state": "idle",
            "model": {"id": "Orchestrator (Neon)", "display_name": "Orchestrator (Neon)"},
            "context_window": {
                "context_window_size": 1048576,
                "used_percentage": 0,
                "current_usage": {
                    "input_tokens": 2500,
                    "cache_read_input_tokens": 47500,
                    "output_tokens": 600
                }
            }
        }"#;
        fs::write(&path, raw).unwrap();

        let snap = read_statusline_snapshot(&path).unwrap();
        let mut summary = summarize_steps(
            &[],
            Some("11111111-1111-1111-1111-111111111111"),
            true,
            &DatabaseMeta::default(),
            "",
            0,
        );
        assert_eq!(summary.context_limit, 512_000);
        summary.apply_statusline(&snap);

        assert_eq!(summary.agent_state.as_deref(), Some("idle"));
        assert_eq!(summary.model_label, "Orchestrator (Neon)");
        assert!(summary.is_orchestrator);
        assert_eq!(summary.context_limit, 512_000);
        assert!(summary.available);
        assert_eq!(summary.used_tokens, 50_600);
        assert_eq!(summary.cache_read_tokens, 47_500);
        assert_eq!(summary.last_input_tokens, 2_500);
        assert_eq!(summary.last_output_tokens, 600);
    }

    #[test]
    fn orchestrator_auto_detects_helium_and_unknown_future_codenames() {
        // Case 1: Hydrogen cũ + Helium mới trong cùng cửa sổ -> lấy executor gần nhất là Hel
        let helium_steps = vec![
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(400_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(500),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-hydrogen-xhigh".into()),
                input_tokens: Some(360_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(300),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(2_000),
                cache_read_tokens: Some(420_000),
                output_tokens: Some(800),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-helium-high".into()),
                input_tokens: Some(380_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(400),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-helium-high".into()),
                input_tokens: Some(3_000),
                cache_read_tokens: Some(379_500),
                output_tokens: Some(1_100),
                ..Default::default()
            },
        ];

        let summary_hel = summarize_steps(
            &helium_steps,
            Some("hel"),
            true,
            &DatabaseMeta {
                model: Some("gemini-pro-orchestrator-neon".into()),
                limit: 512_000,
                retry: false,
            },
            "",
            123,
        );
        assert_eq!(summary_hel.compaction_count, 0);
        assert!(summary_hel.is_orchestrator);
        assert_eq!(summary_hel.planner_short, "Neon");
        assert_eq!(summary_hel.executor_short, "Hel");
        assert_eq!(summary_hel.model_label, "Orchestrator (Neon)");
        // exec_delta = (382_500 + 1_100) - 380_000 = 3_600
        assert_eq!(summary_hel.used_tokens, 422_000 + 800 + 3_600);
        assert_eq!(summary_hel.executor_tokens, 383_600);

        // Case 2a: Model tương lai hoàn toàn chưa có trong code (gemini-5-lithium-high) với metadata
        let future_steps = vec![
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(250_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(500),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-5-lithium-high".into()),
                input_tokens: Some(210_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(300),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(255_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(600),
                ..Default::default()
            },
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-5-lithium-high".into()),
                input_tokens: Some(220_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(900),
                ..Default::default()
            },
        ];

        let summary_meta = summarize_steps(
            &future_steps,
            Some("fut-meta"),
            true,
            &DatabaseMeta {
                model: Some("Orchestrator (Neon)".into()),
                limit: 512_000,
                retry: false,
            },
            "",
            124,
        );
        assert!(summary_meta.is_orchestrator);
        assert_eq!(summary_meta.planner_short, "Neon");
        assert_eq!(summary_meta.executor_short, "Lithium");
        assert_eq!(summary_meta.used_tokens, 255_600 + 900);

        // Case 2b: Không có metadata nhưng luân phiên neon -> lithium -> neon -> lithium
        let summary_no_meta = summarize_steps(
            &future_steps,
            Some("fut-alt"),
            true,
            &DatabaseMeta::default(),
            "",
            125,
        );
        assert!(summary_no_meta.is_orchestrator);
        assert_eq!(summary_no_meta.planner_short, "Neon");
        assert_eq!(summary_no_meta.executor_short, "Lithium");
        assert_eq!(summary_no_meta.used_tokens, 255_600 + 900);
    }

    #[test]
    fn resume_trim_drop_under_45_percent_does_not_fake_compaction() {
        let trim_steps = vec![
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(410_509),
                cache_read_tokens: Some(0),
                output_tokens: Some(500),
                ..Default::default()
            },
            // Tụt ~17.5% sau khi resume chat cũ -> KHÔNG được coi là auto-compact
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(338_856),
                cache_read_tokens: Some(0),
                output_tokens: Some(400),
                ..Default::default()
            },
        ];
        let trimmed = summarize_steps(
            &trim_steps,
            Some("trim"),
            true,
            &DatabaseMeta::default(),
            "",
            1,
        );
        assert_eq!(trimmed.compaction_count, 0);

        let real_compact_steps = vec![
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(500_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(500),
                ..Default::default()
            },
            // Tụt 92.6% mà không có CHECKPOINT -> Đếm là 1 lần compact ngầm
            StepRecord {
                step_type: "PLANNER_RESPONSE".into(),
                model: Some("gemini-4-neon-high".into()),
                input_tokens: Some(37_000),
                cache_read_tokens: Some(0),
                output_tokens: Some(300),
                ..Default::default()
            },
        ];
        let compacted = summarize_steps(
            &real_compact_steps,
            Some("cmp"),
            true,
            &DatabaseMeta::default(),
            "",
            2,
        );
        assert_eq!(compacted.compaction_count, 1);
    }

    #[test]
    fn statusline_parses_v1_6_4_working_state_and_live_quota() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("sl_v164.json");
        let raw = r#"{
            "conversation_id": "5273e3c7-2c91-4983-bdc8-0c085ec346c9",
            "model": {
                "id": "gemini-pro-orchestrator-neon",
                "display_name": "Orchestrator (Neon)"
            },
            "version": "1.6.4",
            "context_window": {
                "total_input_tokens": 583318,
                "total_output_tokens": 1295207,
                "context_window_size": 1048576,
                "used_percentage": 113.92929687499999,
                "remaining_percentage": -13.929296874999991,
                "current_usage": {
                    "input_tokens": 497864,
                    "output_tokens": 1073,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0
                }
            },
            "quota": {
                "3p-5h": { "remaining_fraction": 1 },
                "3p-weekly": { "remaining_fraction": 1 },
                "gemini-5h": { "remaining_fraction": 0.9213062, "reset_time": "2026-12-25T13:57:13Z", "reset_in_seconds": 15024 },
                "gemini-weekly": { "remaining_fraction": 0.904603, "reset_time": "2027-01-01T06:43:54Z", "reset_in_seconds": 593825 }
            },
            "agent_state": "working",
            "plan_tier": "Google AI Pro"
        }"#;
        fs::write(&path, raw).unwrap();

        let snap = read_statusline_snapshot(&path).unwrap();
        assert_eq!(snap.agent_state, "working");
        assert_eq!(snap.plan_tier, "Google AI Pro");
        let q = snap.quota.as_ref().unwrap();
        assert_eq!(q.len(), 4);
        assert!((q["gemini-5h"].remaining_fraction - 0.9213062).abs() < 1e-6);
        assert_eq!(q["gemini-5h"].reset_in_seconds, Some(15024));

        let mut summary = summarize_steps(
            &[],
            Some("5273e3c7-2c91-4983-bdc8-0c085ec346c9"),
            true,
            &DatabaseMeta::default(),
            "",
            0,
        );
        summary.apply_statusline(&snap);
        assert_eq!(summary.agent_state.as_deref(), Some("working"));
        assert_eq!(summary.model, "gemini-pro-orchestrator-neon");
        assert_eq!(summary.model_label, "Orchestrator (Neon)");
        assert!(summary.is_orchestrator);
        assert_eq!(summary.context_limit, 512_000);
        assert_eq!(summary.used_tokens, 498_937);
    }

    #[test]
    fn context_engine_reads_jsonl_and_sqlite_fallback() {
        let tmp = TempDir::new().unwrap();
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        let id = "11111111-1111-1111-1111-111111111111";

        fs::create_dir_all(&paths.conversations_dir).unwrap();
        let logs = paths.transcript_logs_dir(&paths.cli_dir, id);
        fs::create_dir_all(&logs).unwrap();

        let db = Connection::open(paths.conversation_db(id)).unwrap();
        db.execute_batch(
            "CREATE TABLE steps (idx INTEGER, step_type INTEGER, metadata BLOB, step_payload BLOB);
             CREATE TABLE gen_metadata (data BLOB);",
        )
        .unwrap();

        let mut inner = Vec::new();
        encode_bytes_field(19, b"gemini-4-neon-high", &mut inner);
        let mut limit_msg = Vec::new();
        encode_varint_field(4, 512_000, &mut limit_msg);
        let mut ctx_wrap = Vec::new();
        encode_bytes_field(10, &limit_msg, &mut ctx_wrap);
        encode_bytes_field(9, &ctx_wrap, &mut inner);
        let mut gen = Vec::new();
        encode_bytes_field(1, &inner, &mut gen);
        db.execute("INSERT INTO gen_metadata VALUES (?1)", params![gen])
            .unwrap();

        let jsonl = concat!(
            "{\"type\":\"USER_INPUT\",\"step_index\":0,\"estimated_tokens\":500}\n",
            "{\"type\":\"PLANNER_RESPONSE\",\"step_index\":1,\"input_tokens\":5000,\"cache_read_tokens\":15000,\"output_tokens\":400,\"content\":\"ok\"}\n",
        );
        fs::write(logs.join("transcript_full.jsonl"), jsonl).unwrap();

        let mut engine = ContextEngine::new(paths.clone());
        let summary = engine.read(Some(id), Some(&paths.cli_dir));
        assert!(summary.available);
        assert_eq!(summary.context_limit, 512_000);
        assert_eq!(summary.model_label, "Gemini 4 Neon High");
        assert_eq!(summary.used_tokens, 20_400);
        assert_eq!(summary.cache_read_tokens, 15_000);
        assert_eq!(summary.last_input_tokens, 5_000);
        assert_eq!(summary.last_output_tokens, 400);
    }
}
