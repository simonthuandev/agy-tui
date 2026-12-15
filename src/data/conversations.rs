use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use rusqlite::types::Value;
use rusqlite::{params, Connection, OpenFlags};

use crate::config::AppPaths;
use crate::data::protobuf::extract_source_desktop_id;
use crate::data::{
    file_fingerprint, file_mtime_ms, is_valid_uuid, open_sqlite_readonly, parse_timestamp_ms,
    run_command_with_timeout,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListScope {
    Cli,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationItem {
    pub id: String,
    pub raw_title: String,
    pub title: String,
    pub preview: String,
    pub step_count: i64,
    pub modified_ms: i64,
    pub status: String,
    pub is_running: bool,
    pub app_data_dir: String,
    pub is_desktop: bool,
    pub project_dir: Option<PathBuf>,
    pub project_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectGroup {
    pub key: String,
    pub name: String,
    pub dir: Option<PathBuf>,
    pub latest_ms: i64,
    pub conversations: Vec<ConversationItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportedDesktopMap {
    pub cli_to_desktop: HashMap<String, String>,
    pub desktop_to_cli: HashMap<String, String>,
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Phân tích chuỗi `workspace_uris` thành `(Option<PathBuf>, project_name)`.
pub fn parse_workspace(
    workspace_uris: Option<&str>,
    no_project_dir: &Path,
) -> (Option<PathBuf>, String) {
    let Some(raw_str) = workspace_uris.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, "No Project".to_string());
    };

    let uris: Vec<String> = match serde_json::from_str::<serde_json::Value>(raw_str) {
        Ok(serde_json::Value::Array(arr)) => arr
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Ok(serde_json::Value::String(s)) => vec![s],
        _ => vec![raw_str.to_string()],
    };

    let no_proj_norm = lexical_normalize(no_project_dir);

    for raw in uris {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let fs_path = if let Some(rest) = trimmed.strip_prefix("file://") {
            let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
            percent_decode(path_part)
        } else if trimmed.starts_with('/') {
            trimmed.to_string()
        } else {
            String::new()
        };

        if fs_path.is_empty() {
            continue;
        }

        let cleaned_str = if fs_path.len() > 1 {
            fs_path.trim_end_matches('/')
        } else {
            fs_path.as_str()
        };
        let cleaned = PathBuf::from(cleaned_str);
        if lexical_normalize(&cleaned) == no_proj_norm {
            return (None, "No Project".to_string());
        }
        let name = cleaned
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| cleaned.display().to_string());
        return (Some(cleaned), name);
    }

    (None, "No Project".to_string())
}

/// Chọn tiêu đề hiển thị ưu tiên `title`, fallback sang `preview` (tối đa 90 ký tự), hoặc `(untitled)`.
pub fn resolve_title(title: Option<&str>, preview: Option<&str>) -> String {
    if let Some(clean) = title.map(str::trim).filter(|s| !s.is_empty()) {
        return clean.to_string();
    }
    let clean_preview: String = preview
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean_preview.is_empty() {
        return "(untitled)".to_string();
    }
    if clean_preview.chars().count() <= 90 {
        return clean_preview;
    }
    let head: String = clean_preview.chars().take(87).collect();
    format!("{}...", head.trim_end())
}

/// Định dạng khoảng thời gian tương đối ngắn gọn (`now`, `Xm`, `Xh`, `Xd`, `Xmo`).
pub fn format_relative_time(ms: i64, now_ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let diff_sec = ((now_ms - ms).max(0)) / 1000;
    if diff_sec < 60 {
        return "now".to_string();
    }
    let mins = diff_sec / 60;
    if mins < 60 {
        return format!("{mins}m");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    let days = hours / 24;
    if days < 30 {
        return format!("{days}d");
    }
    let months = days / 30;
    format!("{months}mo")
}

fn value_to_timestamp_ms(val: Value) -> i64 {
    match val {
        Value::Integer(n) if n > 0 => n,
        Value::Real(f) if f.is_finite() && f > 0.0 => f as i64,
        Value::Text(s) => parse_timestamp_ms(&s),
        _ => 0,
    }
}

/// Bộ đọc SQLite index `conversation_summaries.db` (read-only + WAL fingerprint cache).
pub struct ConversationStore {
    paths: AppPaths,
    last_key: String,
    last_rows: Vec<ConversationItem>,
    clone_meta_cache: HashMap<PathBuf, (String, Option<String>)>,
}

impl ConversationStore {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            last_key: String::new(),
            last_rows: Vec::new(),
            clone_meta_cache: HashMap::new(),
        }
    }

    pub fn invalidate(&mut self) {
        self.last_key.clear();
    }

    /// Quét các file `conversations/<uuid>.db` để dựng map 2 chiều CLI clone <-> Desktop gốc.
    pub fn read_imported_desktop_map(&mut self) -> ImportedDesktopMap {
        let mut map = ImportedDesktopMap::default();
        let mut desktop_best_mtime: HashMap<String, i64> = HashMap::new();

        let Ok(entries) = fs::read_dir(&self.paths.conversations_dir) else {
            return map;
        };

        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Some(cli_id) = name.strip_suffix(".db") else {
                continue;
            };
            if !is_valid_uuid(cli_id) {
                continue;
            }
            let full_path = entry.path();
            let Ok(meta) = fs::metadata(&full_path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let fp = file_fingerprint(&full_path);

            let cached_source = match self.clone_meta_cache.get(&full_path) {
                Some((k, v)) if k == &fp => v.clone(),
                _ => {
                    let source_id = if meta.len() > 0 {
                        Self::read_source_desktop_id_from_db(&full_path, cli_id)
                    } else {
                        None
                    };
                    if self.clone_meta_cache.len() > 256 {
                        if let Some(first_key) = self.clone_meta_cache.keys().next().cloned() {
                            self.clone_meta_cache.remove(&first_key);
                        }
                    }
                    self.clone_meta_cache
                        .insert(full_path.clone(), (fp, source_id.clone()));
                    source_id
                }
            };

            if let Some(desktop_id) = cached_source {
                map.cli_to_desktop
                    .insert(cli_id.to_string(), desktop_id.clone());
                let mtime_ms = file_mtime_ms(&full_path).unwrap_or(0);
                let prev = desktop_best_mtime.get(&desktop_id).copied().unwrap_or(-1);
                if mtime_ms >= prev {
                    desktop_best_mtime.insert(desktop_id.clone(), mtime_ms);
                    map.desktop_to_cli.insert(desktop_id, cli_id.to_string());
                }
            }
        }

        map
    }

    fn read_source_desktop_id_from_db(db_path: &Path, cli_id: &str) -> Option<String> {
        let conn = open_sqlite_readonly(db_path)?;
        let has_steps: i64 = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'steps')",
                [],
                |row| row.get(0),
            )
            .ok()?;
        if has_steps == 0 {
            return None;
        }
        let metadata: Option<Vec<u8>> = conn
            .query_row(
                "SELECT metadata FROM steps WHERE metadata IS NOT NULL ORDER BY idx DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .ok()?;
        let candidate = extract_source_desktop_id(metadata.as_deref()?)?;
        (candidate != cli_id).then_some(candidate)
    }

    pub fn find_cli_clone_for_desktop(&mut self, desktop_id: &str) -> Option<String> {
        if !is_valid_uuid(desktop_id) {
            return None;
        }
        let map = self.read_imported_desktop_map();
        map.desktop_to_cli.get(desktop_id).cloned()
    }

    fn db_fingerprint_pair(db_path: &Path) -> (String, String) {
        let db_fp = file_fingerprint(db_path);
        if db_fp.is_empty() {
            return (String::new(), String::new());
        }
        let mut wal_path = db_path.as_os_str().to_os_string();
        wal_path.push("-wal");
        let wal_fp = file_fingerprint(Path::new(&wal_path));
        (db_fp, wal_fp)
    }

    fn query_summaries_db(
        db_path: &Path,
        no_proj_dir: &Path,
        desktop_only: bool,
    ) -> Option<Vec<ConversationItem>> {
        let conn = open_sqlite_readonly(db_path)?;
        let sql = if desktop_only {
            "SELECT conversation_id, title, preview, step_count, last_modified_time,
                    workspace_uris, status, app_data_dir
             FROM conversation_summaries
             WHERE nesting_depth = 0
               AND (parent_conversation_id IS NULL OR parent_conversation_id = '')
               AND app_data_dir = 'antigravity'
             ORDER BY last_modified_time DESC"
        } else {
            "SELECT conversation_id, title, preview, step_count, last_modified_time,
                    workspace_uris, status, app_data_dir
             FROM conversation_summaries
             WHERE nesting_depth = 0
               AND (parent_conversation_id IS NULL OR parent_conversation_id = '')
             ORDER BY last_modified_time DESC"
        };

        let mut stmt = conn.prepare(sql).ok()?;
        let mapped = stmt
            .query_map([], |row| {
                let id: String = row.get(0)?;
                let raw_title_opt: Option<String> = row.get(1)?;
                let preview_opt: Option<String> = row.get(2)?;
                let step_count: i64 = row.get::<_, Option<i64>>(3)?.unwrap_or(0);
                let modified_val: Value = row.get(4)?;
                let workspace_opt: Option<String> = row.get(5)?;
                let status_opt: Option<String> = row.get(6)?;
                let app_data_opt: Option<String> = row.get(7)?;

                let raw_title = raw_title_opt.as_deref().unwrap_or("").trim().to_string();
                let title = resolve_title(raw_title_opt.as_deref(), preview_opt.as_deref());
                let preview = preview_opt.unwrap_or_default();
                let modified_ms = value_to_timestamp_ms(modified_val);
                let status = status_opt.unwrap_or_default();
                let upper_status = status.to_ascii_uppercase();
                let is_running =
                    upper_status.contains("RUNNING") || upper_status.contains("ACTIVE");
                let app_data_dir = app_data_opt
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "antigravity-cli".to_string());
                let is_desktop = app_data_dir == "antigravity";
                let (project_dir, project_name) =
                    parse_workspace(workspace_opt.as_deref(), no_proj_dir);

                Ok(ConversationItem {
                    id,
                    raw_title,
                    title,
                    preview,
                    step_count,
                    modified_ms,
                    status,
                    is_running,
                    app_data_dir,
                    is_desktop,
                    project_dir,
                    project_name,
                })
            })
            .ok()?;

        Some(mapped.flatten().collect())
    }

    fn read_rows(&mut self) -> &[ConversationItem] {
        let desk_db_path = self.paths.desktop_summaries_db();
        let (cli_db_fp, cli_wal_fp) = Self::db_fingerprint_pair(&self.paths.summaries_db);
        let (desk_db_fp, desk_wal_fp) = Self::db_fingerprint_pair(&desk_db_path);

        if cli_db_fp.is_empty() && desk_db_fp.is_empty() {
            self.last_key.clear();
            self.last_rows.clear();
            return &self.last_rows;
        }

        let cache_key = format!("{cli_db_fp}|{cli_wal_fp}|{desk_db_fp}|{desk_wal_fp}");
        if cache_key == self.last_key {
            return &self.last_rows;
        }

        let mut rows = if !cli_db_fp.is_empty() {
            let Some(cli_rows) = Self::query_summaries_db(
                &self.paths.summaries_db,
                &self.paths.no_project_dir,
                false,
            ) else {
                return &self.last_rows;
            };
            cli_rows
        } else {
            Vec::new()
        };

        if !desk_db_fp.is_empty() {
            if let Some(desk_rows) =
                Self::query_summaries_db(&desk_db_path, &self.paths.no_project_dir, true)
            {
                let seen_ids: HashSet<String> = rows.iter().map(|r| r.id.clone()).collect();
                for item in desk_rows {
                    if !seen_ids.contains(&item.id) {
                        rows.push(item);
                    }
                }
            }
        }

        rows.sort_by_key(|item| std::cmp::Reverse(item.modified_ms));
        self.last_key = cache_key;
        self.last_rows = rows;
        &self.last_rows
    }

    /// Trả về danh sách cuộc trò chuyện được nhóm theo Project (hoặc `No Project`),
    /// lọc theo `scope` và từ khóa tìm kiếm `query`.
    pub fn list(&mut self, scope: ListScope, query: &str) -> Vec<ProjectGroup> {
        let map = self.read_imported_desktop_map();
        let rows = self.read_rows().to_vec();

        let desktop_titles: HashMap<String, String> = rows
            .iter()
            .filter(|r| r.is_desktop && !r.raw_title.is_empty())
            .map(|r| (r.id.clone(), r.raw_title.clone()))
            .collect();

        let norm_query = query.trim().to_lowercase();
        let mut group_order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, ProjectGroup> = HashMap::new();

        for row in rows {
            if row.is_desktop && map.desktop_to_cli.contains_key(&row.id) {
                continue;
            }
            if scope == ListScope::Cli && row.app_data_dir != "antigravity-cli" {
                continue;
            }

            let mut item = row;
            if !item.is_desktop && item.raw_title.is_empty() {
                if let Some(desktop_id) = map.cli_to_desktop.get(&item.id) {
                    if let Some(src_title) = desktop_titles.get(desktop_id) {
                        item.title = src_title.clone();
                    }
                }
            }

            if !norm_query.is_empty() {
                let matches = item.title.to_lowercase().contains(&norm_query)
                    || item.project_name.to_lowercase().contains(&norm_query)
                    || item.preview.to_lowercase().contains(&norm_query)
                    || item.id.to_lowercase().contains(&norm_query);
                if !matches {
                    continue;
                }
            }

            let key = item
                .project_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "__no_project__".to_string());

            if let Some(group) = groups.get_mut(&key) {
                if item.modified_ms > group.latest_ms {
                    group.latest_ms = item.modified_ms;
                }
                group.conversations.push(item);
            } else {
                group_order.push(key.clone());
                let group = ProjectGroup {
                    key: key.clone(),
                    name: item.project_name.clone(),
                    dir: item.project_dir.clone(),
                    latest_ms: item.modified_ms,
                    conversations: vec![item],
                };
                groups.insert(key, group);
            }
        }

        let mut result: Vec<ProjectGroup> = group_order
            .into_iter()
            .filter_map(|k| groups.remove(&k))
            .collect();
        result.sort_by_key(|g| std::cmp::Reverse(g.latest_ms));
        result
    }
}

fn escape_pbtxt_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Tìm vị trí `(start, end)` của field `title : "..."` (tính từ chữ `'t'` tới hết dấu `"` đóng).
fn find_title_field_span(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let at_word_start = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if at_word_start && text[i..].starts_with("title") {
            let mut j = i + 5;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < len && bytes[j] == b':' {
                j += 1;
                while j < len && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    j += 1;
                    while j < len {
                        if bytes[j] == b'\\' {
                            j += 2;
                            continue;
                        }
                        if bytes[j] == b'"' {
                            return Some((i, j + 1));
                        }
                        j += 1;
                    }
                }
            }
        }
        i += 1;
        while i < len && !text.is_char_boundary(i) {
            i += 1;
        }
    }

    None
}

fn write_annotation_title(
    annotations_dir: &Path,
    conversation_id: &str,
    new_title: &str,
) -> Result<()> {
    fs::create_dir_all(annotations_dir)?;
    let pbtxt_path = annotations_dir.join(format!("{conversation_id}.pbtxt"));

    let existing = match fs::read_to_string(&pbtxt_path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };

    let escaped = escape_pbtxt_string(new_title);
    let formatted_field = format!("title:\"{escaped}\"");

    let updated = if let Some((start, end)) = find_title_field_span(&existing) {
        format!(
            "{}{formatted_field}{}",
            &existing[..start],
            &existing[end..]
        )
    } else if !existing.trim().is_empty() {
        format!("{formatted_field}  {}", existing.trim_start())
    } else {
        format!("{formatted_field}\n")
    };

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = annotations_dir.join(format!(
        "{conversation_id}.pbtxt.{}.{nanos}.tmp",
        std::process::id()
    ));
    fs::write(&tmp_path, updated)?;
    if let Err(err) = fs::rename(&tmp_path, &pbtxt_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

/// Đổi tên cuộc trò chuyện CLI trong `annotations/<id>.pbtxt` (source of truth của `agy`),
/// bảng `conversation_summaries` và `conversations_fts` (nếu có). Chặn đổi tên chat Desktop `[D]`.
pub fn rename_conversation(
    paths: &AppPaths,
    conversation_id: &str,
    new_title: &str,
) -> Result<String> {
    if !is_valid_uuid(conversation_id) {
        bail!("Invalid conversation ID");
    }
    let clean: String = new_title.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        bail!("Title cannot be empty");
    }

    let conn = Connection::open_with_flags(
        &paths.summaries_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .context("Failed to open conversation_summaries.db")?;
    let _ = conn.busy_timeout(Duration::from_millis(3000));

    let app_data_dir: Option<String> = match conn.query_row(
        "SELECT app_data_dir FROM conversation_summaries WHERE conversation_id = ?1",
        params![conversation_id],
        |row| row.get(0),
    ) {
        Ok(val) => val,
        Err(rusqlite::Error::QueryReturnedNoRows) => bail!("Conversation not found"),
        Err(err) => return Err(err.into()),
    };

    if app_data_dir.as_deref() == Some("antigravity") {
        bail!("Cannot rename Desktop conversation");
    }

    write_annotation_title(&paths.annotations_dir, conversation_id, &clean)?;

    conn.execute(
        "UPDATE conversation_summaries
         SET title = ?1
         WHERE conversation_id = ?2 AND app_data_dir != 'antigravity'",
        params![clean, conversation_id],
    )?;

    let has_fts: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'conversations_fts')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    if has_fts != 0 {
        let _ = conn.execute(
            "UPDATE conversations_fts SET title = ?1 WHERE conversation_id = ?2",
            params![clean, conversation_id],
        );
    }

    Ok(clean)
}

fn dir_has_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return true;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            return true;
        };
        if !ft.is_dir() {
            return true;
        }
        if dir_has_files(&entry.path()) {
            return true;
        }
    }
    false
}

/// Xóa `<cli_dir>/brain/<id>` nếu toàn bộ cây thư mục bên dưới không chứa tệp hay symlink nào.
pub fn remove_empty_brain_dir(brain_dir: &Path, conversation_id: &str) -> bool {
    if !is_valid_uuid(conversation_id) {
        return false;
    }
    let target = brain_dir.join(conversation_id);
    if !target.is_dir() || dir_has_files(&target) {
        return false;
    }
    fs::remove_dir_all(&target).is_ok()
}

fn validate_clean_output(stdout: &str, stderr: &str) -> Result<()> {
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if lower.contains("skipped") && lower.contains("active conversation") {
        bail!("Conversation is open in another process");
    }
    Ok(())
}

/// Xóa cuộc trò chuyện CLI bằng `agy conversations clean --yes <id>` và dọn `brain/<id>` rỗng.
pub fn delete_cli_conversation(
    paths: &AppPaths,
    agy_bin: &Path,
    conversation_id: &str,
) -> Result<()> {
    if !is_valid_uuid(conversation_id) {
        bail!("Invalid conversation ID");
    }
    let out = run_command_with_timeout(
        agy_bin,
        &["conversations", "clean", "--yes", conversation_id],
        None,
        Duration::from_secs(15),
    )?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("Delete failed");
        bail!("{msg}");
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    validate_clean_output(&stdout, &stderr)?;
    remove_empty_brain_dir(&paths.brain_dir, conversation_id);
    Ok(())
}

/// Tìm conversation CLI mới được chạm vào sau `since_ms` qua lockfiles, `.db(-wal)` và logs.
pub fn find_newest_active_cli_conversation(paths: &AppPaths, since_ms: i64) -> Option<String> {
    let mut best_id: Option<String> = None;
    let mut best_mtime = since_ms;

    if let Ok(entries) = fs::read_dir(&paths.presence_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some(id) = name_str.strip_suffix(".lock") else {
                continue;
            };
            if !is_valid_uuid(id) {
                continue;
            }
            if let Some(mtime) = file_mtime_ms(&entry.path()) {
                if mtime > best_mtime {
                    best_mtime = mtime;
                    best_id = Some(id.to_string());
                }
            }
        }
    }

    if let Ok(entries) = fs::read_dir(&paths.conversations_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let id = name_str
                .strip_suffix(".db-wal")
                .or_else(|| name_str.strip_suffix(".db"));
            let Some(id) = id.filter(|s| is_valid_uuid(s)) else {
                continue;
            };
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            if let Some(mtime) = file_mtime_ms(&p) {
                if mtime > best_mtime {
                    best_mtime = mtime;
                    best_id = Some(id.to_string());
                }
            }
        }
    }

    if let Ok(entries) = fs::read_dir(&paths.brain_dir) {
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let Some(id) = name.to_str().filter(|s| is_valid_uuid(s)) else {
                continue;
            };
            let logs_dir = entry.path().join(".system_generated").join("logs");
            for file in ["transcript_full.jsonl", "transcript.jsonl"] {
                let candidate = logs_dir.join(file);
                if candidate.is_file() {
                    if let Some(mtime) = file_mtime_ms(&candidate) {
                        if mtime > best_mtime {
                            best_mtime = mtime;
                            best_id = Some(id.to_string());
                        }
                    }
                }
            }
        }
    }

    best_id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::protobuf::test_helpers::*;
    use tempfile::TempDir;

    fn setup_test_paths(tmp: &TempDir) -> AppPaths {
        let paths = AppPaths::from_home(tmp.path().to_path_buf());
        fs::create_dir_all(&paths.conversations_dir).unwrap();
        fs::create_dir_all(&paths.annotations_dir).unwrap();
        fs::create_dir_all(&paths.brain_dir).unwrap();
        paths
    }

    fn create_summaries_db_at(db_path: &Path) -> Connection {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let conn = Connection::open(db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT,
                preview TEXT,
                step_count INTEGER,
                last_modified_time TEXT,
                workspace_uris TEXT,
                status TEXT,
                project_id TEXT,
                app_data_dir TEXT,
                parent_conversation_id TEXT,
                nesting_depth INTEGER DEFAULT 0
            );
            CREATE TABLE conversations_fts (
                conversation_id TEXT,
                title TEXT
            );",
        )
        .unwrap();
        conn
    }

    fn create_summaries_db(paths: &AppPaths) -> Connection {
        create_summaries_db_at(&paths.summaries_db)
    }

    #[test]
    fn parses_workspace_uris_and_no_project() {
        let no_proj = PathBuf::from("/home/u/.gemini/antigravity-cli/no-project");
        assert_eq!(parse_workspace(None, &no_proj), (None, "No Project".into()));
        assert_eq!(
            parse_workspace(
                Some(r#"["file:///home/u/.gemini/antigravity-cli/no-project"]"#),
                &no_proj
            ),
            (None, "No Project".into())
        );
        assert_eq!(
            parse_workspace(Some(r#"["file:///home/u/Projects/My%20Repo/"]"#), &no_proj),
            (
                Some(PathBuf::from("/home/u/Projects/My Repo")),
                "My Repo".into()
            )
        );
    }

    #[test]
    fn groups_dedupes_desktop_clones_and_inherits_title() {
        let tmp = TempDir::new().unwrap();
        let paths = setup_test_paths(&tmp);
        let conn = create_summaries_db(&paths);

        let desktop_id = "11111111-1111-1111-1111-111111111111";
        let clone_id = "22222222-2222-2222-2222-222222222222";
        let standalone_desktop = "33333333-3333-3333-3333-333333333333";

        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2, '', 10, '2026-12-14T10:00:00Z', ?3, 'IDLE', '', 'antigravity', NULL, 0)",
            params![desktop_id, "Desktop Title", r#"["file:///tmp/alpha"]"#],
        ).unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, '', 'fallback preview', 10, '2026-12-14T12:00:00Z', ?2, 'IDLE', '', 'antigravity-cli', NULL, 0)",
            params![clone_id, r#"["file:///tmp/alpha"]"#],
        ).unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Desktop Only', '', 5, '2026-12-14T11:00:00Z', '', 'IDLE', '', 'antigravity', NULL, 0)",
            params![standalone_desktop],
        ).unwrap();

        // Tạo clone DB chứa metadata 20 -> 4 trỏ tới desktop_id
        let clone_db = Connection::open(paths.conversation_db(clone_id)).unwrap();
        clone_db
            .execute("CREATE TABLE steps (idx INTEGER, metadata BLOB)", [])
            .unwrap();
        let mut inner = Vec::new();
        encode_bytes_field(4, desktop_id.as_bytes(), &mut inner);
        let mut meta = Vec::new();
        encode_bytes_field(20, &inner, &mut meta);
        clone_db
            .execute("INSERT INTO steps VALUES (0, ?1)", params![meta])
            .unwrap();

        let mut store = ConversationStore::new(paths);
        let cli_groups = store.list(ListScope::Cli, "");
        assert_eq!(cli_groups.len(), 1);
        assert_eq!(cli_groups[0].name, "alpha");
        assert_eq!(cli_groups[0].conversations.len(), 1);
        assert_eq!(cli_groups[0].conversations[0].id, clone_id);
        assert_eq!(cli_groups[0].conversations[0].title, "Desktop Title");

        let all_groups = store.list(ListScope::All, "");
        // Desktop gốc đã được clone nên phải ẩn đi, chỉ còn clone CLI và standalone_desktop
        let total: usize = all_groups.iter().map(|g| g.conversations.len()).sum();
        assert_eq!(total, 2);
    }

    #[test]
    fn renames_cli_atomically_and_blocks_desktop() {
        let tmp = TempDir::new().unwrap();
        let paths = setup_test_paths(&tmp);
        let conn = create_summaries_db(&paths);

        let cli_id = "44444444-4444-4444-4444-444444444444";
        let desk_id = "55555555-5555-5555-5555-555555555555";

        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Old Name', '', 1, '2026-12-14T10:00:00Z', '', 'IDLE', '', 'antigravity-cli', NULL, 0)",
            params![cli_id],
        ).unwrap();
        conn.execute(
            "INSERT INTO conversations_fts VALUES (?1, 'Old Name')",
            params![cli_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'Desktop Chat', '', 1, '2026-12-14T10:00:00Z', '', 'IDLE', '', 'antigravity', NULL, 0)",
            params![desk_id],
        ).unwrap();

        // File pbtxt có sẵn field khác và subtitle (không được nhầm với title)
        let pbtxt = paths.annotation_pbtxt(cli_id);
        fs::write(
            &pbtxt,
            "subtitle:\"keep me\"  title : \"Old \\\"Name\\\"\"  count:5\n",
        )
        .unwrap();

        let renamed = rename_conversation(&paths, cli_id, "  Dự án \"Mới\"  ").unwrap();
        assert_eq!(renamed, "Dự án \"Mới\"");

        let new_pbtxt = fs::read_to_string(&pbtxt).unwrap();
        assert!(new_pbtxt.contains("subtitle:\"keep me\""));
        assert!(new_pbtxt.contains("title:\"Dự án \\\"Mới\\\"\""));
        assert!(new_pbtxt.contains("count:5"));

        let db_title: String = conn
            .query_row(
                "SELECT title FROM conversation_summaries WHERE conversation_id = ?1",
                params![cli_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(db_title, "Dự án \"Mới\"");

        let fts_title: String = conn
            .query_row(
                "SELECT title FROM conversations_fts WHERE conversation_id = ?1",
                params![cli_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts_title, "Dự án \"Mới\"");

        let err = rename_conversation(&paths, desk_id, "Nope").unwrap_err();
        assert!(err.to_string().contains("Desktop"));
    }

    #[test]
    fn removes_only_truly_empty_brain_dirs() {
        let tmp = TempDir::new().unwrap();
        let brain = tmp.path().join("brain");
        let empty_id = "66666666-6666-6666-6666-666666666666";
        let nonempty_id = "77777777-7777-7777-7777-777777777777";

        fs::create_dir_all(brain.join(empty_id).join(".system_generated/logs")).unwrap();
        fs::create_dir_all(brain.join(nonempty_id).join(".system_generated")).unwrap();
        fs::write(
            brain.join(nonempty_id).join(".system_generated/note.txt"),
            "hi",
        )
        .unwrap();

        assert!(remove_empty_brain_dir(&brain, empty_id));
        assert!(!brain.join(empty_id).exists());

        assert!(!remove_empty_brain_dir(&brain, nonempty_id));
        assert!(brain.join(nonempty_id).exists());
    }

    #[test]
    fn validate_clean_output_rejects_skipped_active_conversation() {
        validate_clean_output("Deleted 1 conversation(s).\n", "").unwrap();
        let err = validate_clean_output(
            "No conversations matched.\nSkipped 1 active conversation(s) currently open in another process.\n",
            "",
        )
        .unwrap_err();
        assert!(err.to_string().contains("another process"));
    }

    #[test]
    fn merges_desktop_summaries_db_without_reviving_stale_cli_rows() {
        let tmp = TempDir::new().unwrap();
        let paths = setup_test_paths(&tmp);
        let cli_conn = create_summaries_db(&paths);
        let desk_conn = create_summaries_db_at(&paths.desktop_summaries_db());

        let cli_id = "11111111-1111-1111-1111-111111111111";
        let desk_id = "84a9a20a-2657-41d1-8c4b-bbf8e117083e";
        let stale_cli_id = "99999999-9999-9999-9999-999999999999";

        cli_conn
            .execute(
                "INSERT INTO conversation_summaries VALUES (?1, 'Active CLI', '', 4, '2026-12-15T04:00:00Z', '', 'IDLE', '', 'antigravity-cli', NULL, 0)",
                params![cli_id],
            )
            .unwrap();
        // Desktop DB giữ cả dòng gốc [D] lẫn dòng cũ của CLI (đã bị xoá khỏi CLI DB)
        desk_conn
            .execute(
                "INSERT INTO conversation_summaries VALUES (?1, 'Disable Auto Format On Save', '', 19, '2026-12-08T14:53:47Z', ?2, 'IDLE', '', 'antigravity', NULL, 0)",
                params![desk_id, r#"["file:///home/chennan/.config/nvim"]"#],
            )
            .unwrap();
        desk_conn
            .execute(
                "INSERT INTO conversation_summaries VALUES (?1, 'Deleted CLI Chat', '', 2, '2026-12-10T10:00:00Z', '', 'IDLE', '', 'antigravity-cli', NULL, 0)",
                params![stale_cli_id],
            )
            .unwrap();

        let mut store = ConversationStore::new(paths);

        let cli_only = store.list(ListScope::Cli, "");
        assert_eq!(cli_only.len(), 1);
        assert_eq!(cli_only[0].conversations.len(), 1);
        assert_eq!(cli_only[0].conversations[0].id, cli_id);

        let all = store.list(ListScope::All, "");
        let ids: Vec<String> = all
            .iter()
            .flat_map(|g| g.conversations.iter().map(|c| c.id.clone()))
            .collect();
        assert!(ids.contains(&cli_id.to_string()));
        assert!(ids.contains(&desk_id.to_string()));
        assert!(!ids.contains(&stale_cli_id.to_string()));
        let desk_item = all
            .iter()
            .flat_map(|g| g.conversations.iter())
            .find(|c| c.id == desk_id)
            .unwrap();
        assert!(desk_item.is_desktop);
    }
}
