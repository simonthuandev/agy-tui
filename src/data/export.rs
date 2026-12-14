use std::fs;
use std::path::{Path, PathBuf};
use std::str;

use anyhow::{bail, Result};
use chrono::{DateTime, Local};
use serde_json::Value;

use crate::config::AppPaths;
use crate::data::conversations::ConversationItem;
use crate::data::protobuf::{all_field_bytes, field_bytes, field_varint};
use crate::data::{is_valid_id, open_sqlite_readonly};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedMarkdown {
    pub filename: String,
    pub title: String,
    pub turn_count: usize,
    pub markdown: String,
}

#[derive(Debug, Clone)]
struct Turn {
    prompt: String,
    timestamp: String,
    replies: Vec<String>,
}

fn fold_vietnamese_char(ch: char) -> char {
    match ch {
        'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ' | 'ặ'
        | 'ẳ' | 'ẵ' => 'a',
        'À' | 'Á' | 'Ạ' | 'Ả' | 'Ã' | 'Â' | 'Ầ' | 'Ấ' | 'Ậ' | 'Ẩ' | 'Ẫ' | 'Ă' | 'Ằ' | 'Ắ' | 'Ặ'
        | 'Ẳ' | 'Ẵ' => 'A',
        'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' => 'e',
        'È' | 'É' | 'Ẹ' | 'Ẻ' | 'Ẽ' | 'Ê' | 'Ề' | 'Ế' | 'Ệ' | 'Ể' | 'Ễ' => 'E',
        'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' => 'i',
        'Ì' | 'Í' | 'Ị' | 'Ỉ' | 'Ĩ' => 'I',
        'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ' | 'ợ'
        | 'ở' | 'ỡ' => 'o',
        'Ò' | 'Ó' | 'Ọ' | 'Ỏ' | 'Õ' | 'Ô' | 'Ồ' | 'Ố' | 'Ộ' | 'Ổ' | 'Ỗ' | 'Ơ' | 'Ờ' | 'Ớ' | 'Ợ'
        | 'Ở' | 'Ỡ' => 'O',
        'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' => 'u',
        'Ù' | 'Ú' | 'Ụ' | 'Ủ' | 'Ũ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ự' | 'Ử' | 'Ữ' => 'U',
        'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
        'Ỳ' | 'Ý' | 'Ỵ' | 'Ỷ' | 'Ỹ' => 'Y',
        'đ' => 'd',
        'Đ' => 'D',
        other => other,
    }
}

/// Tạo tên tệp Markdown ASCII an toàn từ tiêu đề và 8 ký tự đầu của UUID.
pub fn make_export_filename(title: &str, session_id: &str) -> String {
    let folded: String = title
        .chars()
        .map(fold_vietnamese_char)
        .filter(char::is_ascii)
        .map(|c| c.to_ascii_lowercase())
        .collect();

    let mut slug = String::new();
    let mut in_dash = true; // Bỏ dấu '-' ở đầu
    for ch in folded.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            in_dash = false;
        } else if !in_dash {
            slug.push('-');
            in_dash = true;
        }
    }
    let trimmed_slug: String = slug
        .trim_end_matches('-')
        .chars()
        .take(40)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();

    let short_id: String = if session_id.is_empty() {
        "session".to_string()
    } else {
        session_id.chars().take(8).collect()
    };

    if trimmed_slug.is_empty() {
        format!("chat-{short_id}.md")
    } else {
        format!("chat-{short_id}-{trimmed_slug}.md")
    }
}

fn find_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    let lower = haystack.to_ascii_lowercase();
    lower.find(needle_lower)
}

/// Trích xuất nội dung prompt bên trong thẻ `<USER_REQUEST>...</USER_REQUEST>` (giữ nguyên xuống dòng).
pub fn extract_user_request_multiline(raw: &str) -> String {
    let open_tag = "<user_request>";
    let close_tag = "</user_request>";
    if let Some(start_open) = find_case_insensitive(raw, open_tag) {
        let after_open = start_open + open_tag.len();
        if let Some(rel_close) = find_case_insensitive(&raw[after_open..], close_tag) {
            return raw[after_open..after_open + rel_close].trim().to_string();
        }
    }
    raw.trim().to_string()
}

fn truncate_chars(text: &str, max_len: usize) -> String {
    if text.chars().count() <= max_len {
        return text.to_string();
    }
    let head: String = text.chars().take(max_len.saturating_sub(3)).collect();
    format!("{}...", head.trim_end())
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fmt_epoch_sec_local(sec: i64) -> String {
    DateTime::from_timestamp(sec, 0)
        .map(|dt| {
            dt.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn fmt_iso_local(ts: &str) -> String {
    DateTime::parse_from_rfc3339(ts.trim())
        .ok()
        .map(|dt| {
            dt.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn append_user_turn(
    turns: &mut Vec<Turn>,
    prompt: String,
    created_at: String,
    first_title: &mut String,
) {
    if first_title.is_empty() {
        *first_title = truncate_chars(&collapse_ws(&prompt), 100);
    }
    if let Some(last) = turns.last_mut() {
        if last.replies.is_empty() && last.prompt == prompt {
            if !created_at.is_empty() {
                last.timestamp = created_at;
            }
            return;
        }
    }
    turns.push(Turn {
        prompt,
        timestamp: created_at,
        replies: Vec::new(),
    });
}

fn build_markdown(
    turns: &[Turn],
    session_id: &str,
    last_model: &str,
    first_title: &str,
) -> ExportedMarkdown {
    let short_id: String = session_id.chars().take(8).collect();
    let title = if !first_title.is_empty() {
        first_title.to_string()
    } else {
        format!("Session {short_id}")
    };
    let now_str = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    let mut header_lines = vec![
        format!("# {title}"),
        String::new(),
        format!("- **Session ID:** `{session_id}`"),
    ];
    if !last_model.is_empty() {
        header_lines.push(format!("- **Model:** `{last_model}`"));
    }
    header_lines.push(format!("- **Xuất lúc:** {now_str}"));
    header_lines.push(format!("- **Số lượt hỏi:** {}", turns.len()));

    let mut sections = vec![header_lines.join("\n")];
    for (idx, turn) in turns.iter().enumerate() {
        let mut parts = Vec::new();
        if !turn.prompt.is_empty() {
            let ts_suffix = if turn.timestamp.is_empty() {
                String::new()
            } else {
                format!(" *({})*", turn.timestamp)
            };
            parts.push(format!(
                "## Lượt {} — Bạn{ts_suffix}\n\n{}",
                idx + 1,
                turn.prompt
            ));
        }
        if !turn.replies.is_empty() {
            parts.push(format!("### Trợ lý\n\n{}", turn.replies.join("\n\n")));
        }
        if !parts.is_empty() {
            sections.push(parts.join("\n\n"));
        }
    }

    if sections.len() == 1 {
        sections.push("_Phiên hội thoại này chưa có nội dung hỏi đáp._".to_string());
    }

    let markdown = format!("{}\n", sections.join("\n\n---\n\n"));
    ExportedMarkdown {
        filename: make_export_filename(&title, session_id),
        title,
        turn_count: turns.len(),
        markdown,
    }
}

fn decode_trimmed_utf8(bytes: Option<&[u8]>) -> String {
    bytes
        .map(|b| String::from_utf8_lossy(b).trim().to_string())
        .unwrap_or_default()
}

/// Xuất lịch sử Hỏi/Đáp từ SQLite conversation DB (`conversations/<uuid>.db`),
/// bỏ qua field `3` (thinking) trong payload để không làm rò suy nghĩ nội bộ.
pub fn export_sqlite_markdown(db_path: &Path, session_id: &str) -> Result<ExportedMarkdown> {
    let Some(conn) = open_sqlite_readonly(db_path) else {
        bail!("Cannot open SQLite DB: {}", db_path.display());
    };

    let mut last_model = String::new();
    let has_gen: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'gen_metadata')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if has_gen != 0 {
        if let Ok(mut stmt) =
            conn.prepare("SELECT data FROM gen_metadata ORDER BY rowid DESC LIMIT 5")
        {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)) {
                for gdata in rows.flatten() {
                    if let Some(inner) = field_bytes(&gdata, 1) {
                        let cand = decode_trimmed_utf8(field_bytes(inner, 21));
                        let cand = if cand.is_empty() {
                            decode_trimmed_utf8(field_bytes(inner, 19))
                        } else {
                            cand
                        };
                        if !cand.is_empty() {
                            last_model = cand;
                            break;
                        }
                    }
                }
            }
        }
    }

    let mut turns: Vec<Turn> = Vec::new();
    let mut first_title = String::new();
    let has_steps: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'steps')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);

    if has_steps != 0 {
        let mut stmt = conn.prepare(
            "SELECT step_type, step_payload, metadata FROM steps WHERE step_type IN (14, 15) ORDER BY idx ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<Vec<u8>>>(1)?,
                r.get::<_, Option<Vec<u8>>>(2)?,
            ))
        })?;

        for row in rows.flatten() {
            let (step_type, payload_opt, meta_opt) = row;
            let payload = payload_opt.as_deref().unwrap_or(&[]);
            let created_at = meta_opt
                .as_deref()
                .and_then(|m| field_bytes(m, 1))
                .and_then(|b| field_varint(b, 1))
                .filter(|&sec| sec > 0)
                .map(|sec| fmt_epoch_sec_local(sec as i64))
                .unwrap_or_default();

            if step_type == 14 {
                let user_msg = field_bytes(payload, 19).unwrap_or(&[]);
                let mut raw_text = decode_trimmed_utf8(field_bytes(user_msg, 2));
                if raw_text.is_empty() {
                    let parts: Vec<String> = all_field_bytes(user_msg, 3)
                        .into_iter()
                        .map(|item| decode_trimmed_utf8(field_bytes(item, 1)))
                        .filter(|s| !s.is_empty())
                        .collect();
                    raw_text = parts.join("\n");
                }
                let prompt = extract_user_request_multiline(&raw_text);
                if !prompt.is_empty() {
                    append_user_turn(&mut turns, prompt, created_at, &mut first_title);
                }
            } else if step_type == 15 {
                let resp_msg = field_bytes(payload, 20).unwrap_or(&[]);
                // Field 8 là câu trả lời hiển thị; fallback field 1; bỏ qua field 3 (thinking).
                let content = {
                    let display = decode_trimmed_utf8(field_bytes(resp_msg, 8));
                    if display.is_empty() {
                        decode_trimmed_utf8(field_bytes(resp_msg, 1))
                    } else {
                        display
                    }
                };
                if !content.is_empty() {
                    if turns.is_empty() {
                        turns.push(Turn {
                            prompt: String::new(),
                            timestamp: created_at,
                            replies: Vec::new(),
                        });
                    }
                    if let Some(last) = turns.last_mut() {
                        last.replies.push(content);
                    }
                }
            }
        }
    }

    Ok(build_markdown(
        &turns,
        session_id,
        &last_model,
        &first_title,
    ))
}

/// Xuất lịch sử Hỏi/Đáp từ file transcript JSONL (`transcript_full.jsonl` hoặc `transcript.jsonl`).
pub fn export_transcript_markdown(
    transcript_path: &Path,
    session_id: &str,
) -> Result<ExportedMarkdown> {
    let text = fs::read_to_string(transcript_path)?;
    let mut turns: Vec<Turn> = Vec::new();
    let mut first_title = String::new();
    let mut last_model = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(step) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let step_type = step.get("type").and_then(Value::as_str).unwrap_or("");
        let created_at = step
            .get("created_at")
            .and_then(Value::as_str)
            .map(fmt_iso_local)
            .unwrap_or_default();
        if let Some(m) = step
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            last_model = m.to_string();
        }

        if step_type == "USER_INPUT" {
            let content_val = step.get("content");
            let raw = match content_val {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
            };
            let prompt = extract_user_request_multiline(&raw);
            if !prompt.is_empty() {
                append_user_turn(&mut turns, prompt, created_at, &mut first_title);
            }
        } else if step_type == "PLANNER_RESPONSE" {
            if let Some(content) = step
                .get("content")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if turns.is_empty() {
                    turns.push(Turn {
                        prompt: String::new(),
                        timestamp: created_at,
                        replies: Vec::new(),
                    });
                }
                if let Some(last) = turns.last_mut() {
                    last.replies.push(content.to_string());
                }
            }
        }
    }

    Ok(build_markdown(
        &turns,
        session_id,
        &last_model,
        &first_title,
    ))
}

fn find_transcript_path(paths: &AppPaths, app_data_dir: &Path, conv_id: &str) -> Option<PathBuf> {
    if !is_valid_id(conv_id) {
        return None;
    }
    let logs = paths.transcript_logs_dir(app_data_dir, conv_id);
    for name in ["transcript_full.jsonl", "transcript.jsonl"] {
        let cand = logs.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Xuất Markdown thống nhất cho cả cuộc trò chuyện CLI lẫn Desktop `[D]`.
pub fn export_conversation(paths: &AppPaths, item: &ConversationItem) -> Result<ExportedMarkdown> {
    let base_dir = if item.is_desktop {
        &paths.desktop_dir
    } else {
        &paths.cli_dir
    };
    let tp = find_transcript_path(paths, base_dir, &item.id);
    let db_path = base_dir
        .join("conversations")
        .join(format!("{}.db", item.id));

    if !item.is_desktop && db_path.is_file() {
        let mut exported = export_sqlite_markdown(&db_path, &item.id)?;
        if exported.turn_count == 0 {
            if let Some(ref tp_path) = tp {
                exported = export_transcript_markdown(tp_path, &item.id)?;
            }
        }
        return Ok(exported);
    }

    if let Some(ref tp_path) = tp {
        return export_transcript_markdown(tp_path, &item.id);
    }

    if db_path.is_file() {
        return export_sqlite_markdown(&db_path, &item.id);
    }

    bail!("Transcript/DB not found for {}", item.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::protobuf::test_helpers::*;
    use rusqlite::{params, Connection};
    use tempfile::TempDir;

    #[test]
    fn builds_vietnamese_safe_export_filenames() {
        assert_eq!(
            make_export_filename("Dự án Đấu Giá & Rust", "5273e3c7-2c91-4983"),
            "chat-5273e3c7-du-an-dau-gia-rust.md"
        );
        assert_eq!(
            make_export_filename("---", "abcdef12-0000"),
            "chat-abcdef12.md"
        );
    }

    #[test]
    fn extracts_user_request_multiline_preserving_breaks() {
        let raw = "Header\n<USER_REQUEST>\nDòng 1\nDòng 2\n</USER_REQUEST>\nFooter";
        assert_eq!(extract_user_request_multiline(raw), "Dòng 1\nDòng 2");
    }

    #[test]
    fn exports_sqlite_without_leaking_thinking() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("test.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE gen_metadata (data BLOB);
             CREATE TABLE steps (idx INTEGER, step_type INTEGER, step_payload BLOB, metadata BLOB);",
        )
        .unwrap();

        let mut inner = Vec::new();
        encode_bytes_field(19, b"gemini-4-neon-high", &mut inner);
        let mut gen = Vec::new();
        encode_bytes_field(1, &inner, &mut gen);
        conn.execute("INSERT INTO gen_metadata VALUES (?1)", params![gen])
            .unwrap();

        let mut umsg = Vec::new();
        encode_bytes_field(
            2,
            b"<USER_REQUEST>Ch\xc3\xa0o b\xe1\xba\xa1n</USER_REQUEST>",
            &mut umsg,
        );
        let mut upayload = Vec::new();
        encode_bytes_field(19, &umsg, &mut upayload);
        conn.execute(
            "INSERT INTO steps VALUES (0, 14, ?1, NULL)",
            params![upayload],
        )
        .unwrap();

        let mut rmsg = Vec::new();
        encode_bytes_field(3, b"SECRET_THINKING", &mut rmsg);
        encode_bytes_field(8, b"Xin ch\xc3\xa0o!", &mut rmsg);
        let mut rpayload = Vec::new();
        encode_bytes_field(20, &rmsg, &mut rpayload);
        conn.execute(
            "INSERT INTO steps VALUES (1, 15, ?1, NULL)",
            params![rpayload],
        )
        .unwrap();

        let out = export_sqlite_markdown(&db_path, "11111111-2222-3333").unwrap();
        assert_eq!(out.turn_count, 1);
        assert!(out.markdown.contains("## Lượt 1 — Bạn"));
        assert!(out.markdown.contains("Chào bạn"));
        assert!(out.markdown.contains("### Trợ lý\n\nXin chào!"));
        assert!(!out.markdown.contains("SECRET_THINKING"));
    }

    #[test]
    fn exports_transcript_jsonl_with_dedup_and_qa() {
        let tmp = TempDir::new().unwrap();
        let tp = tmp.path().join("transcript_full.jsonl");
        let content = concat!(
            "{\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-14T10:00:00Z\",\"content\":\"<USER_REQUEST>Hỏi 1</USER_REQUEST>\"}\n",
            "{\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-14T10:00:01Z\",\"content\":\"<USER_REQUEST>Hỏi 1</USER_REQUEST>\"}\n",
            "{\"type\":\"PLANNER_RESPONSE\",\"model\":\"gemini-4-neon-high\",\"content\":\"Trả lời 1\",\"thinking\":\"hidden\"}\n"
        );
        fs::write(&tp, content).unwrap();

        let out = export_transcript_markdown(&tp, "aaaa1111-bbbb").unwrap();
        assert_eq!(out.turn_count, 1);
        assert!(out.markdown.contains("Hỏi 1"));
        assert!(out.markdown.contains("Trả lời 1"));
        assert!(!out.markdown.contains("hidden"));
    }
}
