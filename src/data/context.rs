use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str;

use serde::Deserialize;
use serde_json::Value;

use crate::config::AppPaths;
use crate::data::protobuf::{field_bytes, proto_fields};
use crate::data::{file_fingerprint, file_mtime_ms, is_valid_id, now_ms, open_sqlite_readonly};

const FALLBACK_LIMIT: u64 = 512_000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BucketStat {
    pub tokens: u64,
    pub pct: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextBuckets {
    pub messages: BucketStat,
    pub replies: BucketStat,
    pub tools: BucketStat,
    pub system: BucketStat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolUsage {
    pub name: String,
    pub tokens: u64,
}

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
    pub compaction_count: u64,
    pub compaction_saved_tokens: u64,
    pub buckets: ContextBuckets,
    pub top_tools: Vec<ToolUsage>,
    pub skills_count: usize,
    pub mcp_count: usize,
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

    let Ok(mut tbl_stmt) = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
    else {
        return DatabaseMeta {
            retry: true,
            ..Default::default()
        };
    };
    let tables: HashSet<String> = tbl_stmt
        .query_map([], |row| row.get::<_, String>(0))
        .ok()
        .map(|iter| iter.flatten().collect())
        .unwrap_or_default();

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

fn estimate_text(text: &str) -> u64 {
    let total_chars = text.chars().count();
    if total_chars == 0 {
        return 0;
    }
    let mut sample_len = 0usize;
    let mut punctuation = 0usize;
    for ch in text.chars().take(2000) {
        sample_len += 1;
        if matches!(ch, '{' | '}' | '[' | ']' | ':' | '"' | '<' | '>' | '\\') {
            punctuation += 1;
        }
    }
    let divisor = if sample_len > 0 && (punctuation as f64 / sample_len as f64) > 0.08 {
        3.45
    } else {
        3.85
    };
    (total_chars as f64 / divisor).ceil() as u64
}

fn estimate_step(step: &StepRecord) -> u64 {
    if let Some(est) = step.estimated_tokens.filter(|&v| v > 0) {
        return est;
    }
    let content_est = step.content.as_deref().map(estimate_text).unwrap_or(0);
    let media_tokens = step
        .media
        .as_ref()
        .map(|m| m.len() as u64 * 258)
        .unwrap_or(0);
    6 + content_est + media_tokens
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

fn is_tool_result_type(step_type: &str) -> bool {
    matches!(
        step_type,
        "GENERIC" | "TOOL_RESULT" | "TOOL_OUTPUT" | "TOOL_RESPONSE"
    )
}

pub fn summarize_steps(
    steps: &[StepRecord],
    id: Option<&str>,
    known: bool,
    database: &DatabaseMeta,
    selected: &str,
    updated_at_ms: i64,
    counts: (usize, usize),
) -> ContextSummary {
    let mut totals = Totals::default();
    let mut tool_tokens: HashMap<String, u64> = HashMap::new();
    let mut pending_calls: Vec<Option<String>> = Vec::new();
    let mut first_prompt: u64 = 0;
    let mut fixed_system: u64 = 0;
    let mut latest: Option<&StepRecord> = None;
    let mut pending_checkpoint: Option<u64> = None;
    let mut compaction_count: u64 = 0;
    let mut compaction_saved_tokens: u64 = 0;

    let add_tool = |totals: &mut Totals,
                    tool_tokens: &mut HashMap<String, u64>,
                    name: Option<&str>,
                    count: u64| {
        totals.tools += count;
        if let Some(n) = name.filter(|s| !s.is_empty()) {
            if count > 0 {
                *tool_tokens.entry(n.to_string()).or_insert(0) += count;
            }
        }
    };

    let reconcile = |target: u64,
                     fixed_system: u64,
                     totals: &mut Totals,
                     tool_tokens: &mut HashMap<String, u64>| {
        let current = totals.sum();
        if current <= target {
            totals.system += target - current;
            return;
        }
        let reserve = totals.system.min(fixed_system).min(target);
        totals.system -= reserve;
        let budget = target - reserve;
        let denom = current - reserve;
        for val in [
            &mut totals.messages,
            &mut totals.replies,
            &mut totals.tools,
            &mut totals.system,
        ] {
            *val = (*val * budget).checked_div(denom).unwrap_or(0);
        }
        let assigned = totals.sum();
        let old_tools: u64 = tool_tokens.values().sum();
        if old_tools > totals.tools {
            for val in tool_tokens.values_mut() {
                *val = (*val * totals.tools).checked_div(old_tools).unwrap_or(0);
            }
        }
        totals.system += reserve + budget.saturating_sub(assigned);
    };

    let reset_window = |summary_tokens: u64,
                        first_prompt: u64,
                        fixed_system: u64,
                        totals: &mut Totals,
                        tool_tokens: &mut HashMap<String, u64>,
                        pending_calls: &mut Vec<Option<String>>| {
        *totals = Totals::default();
        totals.system = (if first_prompt > 0 {
            fixed_system
        } else {
            10_000
        }) + summary_tokens;
        tool_tokens.clear();
        pending_calls.clear();
    };

    for step in steps {
        if step.step_type == "CHECKPOINT" {
            let summary = step
                .output_tokens
                .filter(|&v| v > 0)
                .unwrap_or_else(|| estimate_step(step));
            if let Some(prev_cp) = pending_checkpoint {
                compaction_saved_tokens += prev_cp.saturating_sub(totals.sum());
            }
            let cp_prompt = step.prompt_tokens();
            pending_checkpoint = Some(if cp_prompt > 0 {
                cp_prompt
            } else {
                totals.sum()
            });
            compaction_count += 1;
            reset_window(
                summary,
                first_prompt,
                fixed_system,
                &mut totals,
                &mut tool_tokens,
                &mut pending_calls,
            );
            continue;
        }

        if step.step_type == "PLANNER_RESPONSE" {
            let input = step.prompt_tokens();
            if input == 0 {
                continue;
            }
            if first_prompt == 0 {
                first_prompt = input;
                let cap = (input as f64 * 0.85).floor() as u64;
                if totals.sum() > cap {
                    reconcile(cap, fixed_system, &mut totals, &mut tool_tokens);
                }
                fixed_system = input.saturating_sub(totals.sum());
            }
            if let Some(prev_cp) = pending_checkpoint.take() {
                compaction_saved_tokens += prev_cp.saturating_sub(input);
            } else if let Some(prev) = latest {
                let prev_input = prev.prompt_tokens();
                let threshold = 5000_f64.max(prev_input as f64 * 0.12);
                if prev_input > input && ((prev_input - input) as f64) > threshold {
                    compaction_count += 1;
                    compaction_saved_tokens += prev_input - input;
                    reset_window(
                        0,
                        first_prompt,
                        fixed_system,
                        &mut totals,
                        &mut tool_tokens,
                        &mut pending_calls,
                    );
                }
            }
            reconcile(input, fixed_system, &mut totals, &mut tool_tokens);
            latest = Some(step);

            let tool_calls = step.tool_calls.as_deref().unwrap_or(&[]);
            pending_calls = tool_calls
                .iter()
                .map(|c| c.get("name").and_then(Value::as_str).map(str::to_string))
                .collect();
            let weights: Vec<u64> = tool_calls
                .iter()
                .map(|c| {
                    serde_json::to_string(c)
                        .map(|s| estimate_text(&s))
                        .unwrap_or(0)
                })
                .collect();
            let total_weight: u64 = weights.iter().sum::<u64>()
                + step.content.as_deref().map(estimate_text).unwrap_or(0)
                + step.thinking.as_deref().map(estimate_text).unwrap_or(0);
            let output = step.output_tokens.unwrap_or(0);
            let mut tool_output: u64 = 0;
            for (idx, weight) in weights.iter().enumerate() {
                let allocation = if *weight > 0 && total_weight > 0 {
                    output * weight / total_weight
                } else {
                    0
                };
                let call_name = pending_calls.get(idx).and_then(|o| o.as_deref());
                add_tool(&mut totals, &mut tool_tokens, call_name, allocation);
                tool_output += allocation;
            }
            totals.replies += output.saturating_sub(tool_output);
            continue;
        }

        let estimate = estimate_step(step);
        if step.step_type == "USER_INPUT" {
            totals.messages += estimate;
        } else if step.source.as_deref() == Some("SYSTEM") || step.step_type == "SYSTEM_MESSAGE" {
            totals.system += estimate;
        } else if is_tool_result_type(&step.step_type) {
            let pending_tool = if !pending_calls.is_empty() {
                pending_calls.remove(0)
            } else {
                None
            };
            let tool_name = step.tool_name.as_deref().or(pending_tool.as_deref());
            add_tool(&mut totals, &mut tool_tokens, tool_name, estimate);
        } else {
            totals.system += estimate;
        }
    }

    if let Some(prev_cp) = pending_checkpoint {
        compaction_saved_tokens += prev_cp.saturating_sub(totals.sum());
    }
    if first_prompt == 0 && !steps.is_empty() && compaction_count == 0 && totals.sum() > 0 {
        totals.system += 10_000;
    }

    let cache_read_tokens = if pending_checkpoint.is_none() {
        latest.and_then(|l| l.cache_read_tokens).unwrap_or(0)
    } else {
        0
    };
    let cache_hit_rate = if let (true, Some(l)) = (pending_checkpoint.is_none(), latest) {
        ratio(cache_read_tokens, l.prompt_tokens())
    } else {
        0.0
    };

    let model = database
        .model
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| (!selected.is_empty()).then(|| selected.to_string()))
        .or_else(|| {
            latest
                .and_then(|l| l.model.as_deref())
                .map(model_slug)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    let ledger_limit = latest
        .and_then(|l| l.context_limit.filter(|&v| v > 0))
        .or_else(|| latest.and_then(|l| l.context_window.filter(|&v| v > 0)))
        .or_else(|| latest.and_then(|l| l.max_context_tokens.filter(|&v| v > 0)))
        .unwrap_or(0);

    let context_limit = if database.limit > 0 {
        database.limit
    } else if ledger_limit > 0 {
        ledger_limit
    } else if is_known_model_prefix(&model) && !model.contains("orchestrator") {
        256_000
    } else {
        FALLBACK_LIMIT
    };

    let used_tokens = totals.sum();
    let used_pct = ratio(used_tokens, context_limit);

    let mut top_tools: Vec<ToolUsage> = tool_tokens
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(name, tokens)| ToolUsage { name, tokens })
        .collect();
    top_tools.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
    top_tools.truncate(5);

    ContextSummary {
        conversation_id: id.map(str::to_string),
        available: used_tokens > 0,
        is_empty: known && used_tokens == 0,
        updated_at_ms,
        used_tokens,
        context_limit,
        used_pct,
        model_label: model_label(&model),
        model,
        free_tokens: context_limit.saturating_sub(used_tokens),
        cache_hit_rate,
        cache_read_tokens,
        compaction_count,
        compaction_saved_tokens,
        buckets: ContextBuckets {
            messages: BucketStat {
                tokens: totals.messages,
                pct: ratio(totals.messages, used_tokens),
            },
            replies: BucketStat {
                tokens: totals.replies,
                pct: ratio(totals.replies, used_tokens),
            },
            tools: BucketStat {
                tokens: totals.tools,
                pct: ratio(totals.tools, used_tokens),
            },
            system: BucketStat {
                tokens: totals.system,
                pct: ratio(totals.system, used_tokens),
            },
        },
        top_tools,
        skills_count: counts.0,
        mcp_count: counts.1,
    }
}

fn customization_counts(app_data_dir: &Path, home: Option<&Path>) -> (usize, usize) {
    let Some(home) = home else {
        return (0, 0);
    };
    let config = home.join(".gemini").join("config");
    let mut skills = HashSet::new();
    let plugins_dir = config.join("plugins");
    let mut skill_roots = vec![
        config.join("skills"),
        app_data_dir.join("builtin").join("skills"),
    ];
    if let Ok(entries) = fs::read_dir(&plugins_dir) {
        for entry in entries.flatten() {
            skill_roots.push(entry.path().join("skills"));
        }
    }
    for root in skill_roots {
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                if entry.path().join("SKILL.md").is_file() {
                    if let Some(name) = entry.file_name().to_str() {
                        skills.insert(name.to_string());
                    }
                }
            }
        }
    }

    let configured: HashMap<String, Value> = fs::read_to_string(config.join("mcp_config.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("mcpServers").and_then(Value::as_object).cloned())
        .map(|obj| obj.into_iter().collect())
        .unwrap_or_default();

    let mut mcp = HashSet::new();
    if let Ok(entries) = fs::read_dir(app_data_dir.join("mcp")) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    mcp.insert(name.to_string());
                }
            }
        }
    }
    for key in configured.keys() {
        mcp.insert(key.clone());
    }
    let mcp_count = mcp
        .into_iter()
        .filter(|name| {
            configured
                .get(name)
                .and_then(|v| v.get("disabled"))
                .and_then(Value::as_bool)
                != Some(true)
        })
        .count();

    (skills.len(), mcp_count)
}

/// Bộ đọc Context (transcript JSONL + SQLite fallback) kèm LRU cache theo `mtime:size`.
pub struct ContextEngine {
    paths: AppPaths,
    file_cache: HashMap<PathBuf, (String, Vec<StepRecord>)>,
    model_cache: HashMap<String, (String, DatabaseMeta, String)>,
    summary_cache: HashMap<String, (String, ContextSummary)>,
    counts_cache: HashMap<PathBuf, (i64, (usize, usize))>,
}

impl ContextEngine {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            file_cache: HashMap::new(),
            model_cache: HashMap::new(),
            summary_cache: HashMap::new(),
            counts_cache: HashMap::new(),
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

    fn read_counts(&mut self, app_data_dir: &Path, now: i64) -> (usize, usize) {
        if let Some((at, counts)) = self.counts_cache.get(app_data_dir) {
            if now >= *at && now - *at < 10_000 {
                return *counts;
            }
        }
        let home = self.paths.cli_dir.parent().and_then(Path::parent);
        let counts = customization_counts(app_data_dir, home);
        self.counts_cache
            .insert(app_data_dir.to_path_buf(), (now, counts));
        counts
    }

    /// Đọc tóm tắt Context của `conversation_id` từ `app_data_dir` (mặc định `&self.paths.cli_dir`).
    pub fn read(
        &mut self,
        conversation_id: Option<&str>,
        app_data_dir: Option<&Path>,
    ) -> ContextSummary {
        let Some(id) = conversation_id.filter(|s| is_valid_id(s)) else {
            return summarize_steps(&[], None, false, &DatabaseMeta::default(), "", 0, (0, 0));
        };
        let data_dir = app_data_dir.unwrap_or(&self.paths.cli_dir).to_path_buf();
        let scope = format!("{id}::{}", data_dir.display());
        let now = now_ms();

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

        let counts = self.read_counts(&data_dir, now);
        let summary_key = format!(
            "{full_fp}|{compact_fp}|{model_key}|{:?}|{}|{selected}|{},{}",
            database.model, database.limit, counts.0, counts.1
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

        let summary = summarize_steps(
            &steps,
            Some(id),
            true,
            &database,
            &selected,
            updated_at_ms,
            counts,
        );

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

        let pbtxt = "last_selected_agent_model : \"MODEL_PLACEHOLDER_M537\"\n";
        assert_eq!(selected_model_from_state(pbtxt), "gemini-4-neon-high");
    }

    #[test]
    fn summarizes_steps_with_tools_cache_and_compaction() {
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
            (2, 1),
        );

        assert!(summary.available);
        assert_eq!(summary.compaction_count, 1);
        assert_eq!(summary.compaction_saved_tokens, 21_000 - 10_000);
        assert_eq!(summary.used_tokens, 10_200);
        assert_eq!(summary.cache_read_tokens, 5_000);
        assert!((summary.cache_hit_rate - 50.0).abs() < 0.01);
        assert_eq!(summary.model_label, "Gemini 4 Neon High");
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
        assert_eq!(summary.buckets.messages.tokens, 500);
        assert_eq!(summary.buckets.replies.tokens, 400);
    }
}
