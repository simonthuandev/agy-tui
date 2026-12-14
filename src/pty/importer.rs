use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportStepAction {
    None,
    SendBytes(Vec<u8>),
    Finished,
    Aborted(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportStage {
    WaitPrompt,
    WaitPicker,
    SendQuery,
    ConfirmSelection,
    WaitConfirm,
    Done,
}

/// Tạo chuỗi lọc `title:<query>` an toàn giống `build_filter_query` trong `agy-runner.sh`.
pub fn build_filter_query(conv_id: &str, raw_title: &str) -> String {
    let cleaned_chars: String = raw_title
        .chars()
        .map(|c| match c {
            '\r' | '\n' | '\t' | '"' | '\'' => ' ',
            other => other,
        })
        .collect();
    let normalized = cleaned_chars
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    if normalized.is_empty() || normalized == "(untitled)" {
        conv_id.chars().take(8).collect()
    } else {
        normalized.chars().take(36).collect()
    }
}

/// State machine tự động điều khiển lệnh `/resume` bên trong `agy` PTY
/// để import cuộc trò chuyện Desktop `[D]` sang CLI dựa trực tiếp trên nội dung màn hình VT.
pub struct DesktopImporter {
    query: String,
    stage: ImportStage,
    stage_started: Instant,
    next_allowed_at: Instant,
}

impl DesktopImporter {
    pub fn new(desktop_id: &str, raw_title: &str) -> Self {
        let now = Instant::now();
        Self::with_now(desktop_id, raw_title, now)
    }

    pub fn with_now(desktop_id: &str, raw_title: &str, now: Instant) -> Self {
        Self {
            query: build_filter_query(desktop_id, raw_title),
            stage: ImportStage::WaitPrompt,
            stage_started: now,
            next_allowed_at: now,
        }
    }

    pub fn step(&mut self, screen_text: &str, now: Instant) -> ImportStepAction {
        if self.stage == ImportStage::Done || now < self.next_allowed_at {
            return ImportStepAction::None;
        }

        match self.stage {
            ImportStage::WaitPrompt => {
                if screen_text.contains("? for shortcuts")
                    || screen_text.contains("shift+tab to cycle")
                {
                    self.stage = ImportStage::WaitPicker;
                    self.stage_started = now;
                    self.next_allowed_at = now + Duration::from_millis(250);
                    return ImportStepAction::SendBytes(b"/resume\r".to_vec());
                }
                if now.duration_since(self.stage_started) > Duration::from_secs(15) {
                    self.stage = ImportStage::Done;
                    return ImportStepAction::Aborted(
                        "Timed out waiting for agy interactive prompt".into(),
                    );
                }
                ImportStepAction::None
            }
            ImportStage::WaitPicker => {
                if screen_text.contains("Type to search conversations")
                    && screen_text.contains("Other")
                {
                    self.stage = ImportStage::SendQuery;
                    self.stage_started = now;
                    self.next_allowed_at = now + Duration::from_millis(250);
                    return ImportStepAction::SendBytes(b"\t".to_vec());
                }
                if now.duration_since(self.stage_started) > Duration::from_secs(8) {
                    self.stage = ImportStage::Done;
                    return ImportStepAction::Aborted(
                        "Timed out waiting for /resume picker".into(),
                    );
                }
                ImportStepAction::None
            }
            ImportStage::SendQuery => {
                self.stage = ImportStage::ConfirmSelection;
                self.stage_started = now;
                if self.query.is_empty() {
                    self.next_allowed_at = now;
                    ImportStepAction::None
                } else {
                    self.next_allowed_at = now + Duration::from_millis(350);
                    let payload = format!("title:{}", self.query);
                    ImportStepAction::SendBytes(payload.into_bytes())
                }
            }
            ImportStage::ConfirmSelection => {
                if screen_text.contains("No matching") || screen_text.contains("No conversations") {
                    self.stage = ImportStage::Done;
                    return ImportStepAction::Aborted(
                        "Desktop conversation not found in /resume Other tab".into(),
                    );
                }
                self.stage = ImportStage::WaitConfirm;
                self.stage_started = now;
                self.next_allowed_at = now + Duration::from_millis(150);
                ImportStepAction::SendBytes(b"\r".to_vec())
            }
            ImportStage::WaitConfirm => {
                if screen_text.contains("Import this conversation?") {
                    self.stage = ImportStage::Done;
                    return ImportStepAction::SendBytes(b"y".to_vec());
                }
                if now.duration_since(self.stage_started) > Duration::from_secs(6) {
                    self.stage = ImportStage::Done;
                    return ImportStepAction::Finished;
                }
                ImportStepAction::None
            }
            ImportStage::Done => ImportStepAction::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_utf8_safe_filter_query() {
        assert_eq!(
            build_filter_query("5273e3c7-2c91", "(untitled)"),
            "5273e3c7"
        );
        assert_eq!(
            build_filter_query("5273e3c7-2c91", "  'Dự án'\n \"Tiếng Việt\"  "),
            "Dự án Tiếng Việt"
        );
        let long = "Đây là một tiêu đề tiếng Việt rất dài vượt quá ba mươi sáu ký tự";
        assert_eq!(build_filter_query("id", long).chars().count(), 36);
    }

    #[test]
    fn drives_desktop_import_state_machine_to_completion() {
        let t0 = Instant::now();
        let mut imp = DesktopImporter::with_now("11111111-2222", "Disable Auto Format", t0);

        assert_eq!(imp.step("loading...", t0), ImportStepAction::None);
        assert_eq!(
            imp.step("? for shortcuts", t0 + Duration::from_millis(200)),
            ImportStepAction::SendBytes(b"/resume\r".to_vec())
        );
        assert_eq!(
            imp.step(
                "Type to search conversations\n CLI | Other ",
                t0 + Duration::from_millis(600)
            ),
            ImportStepAction::SendBytes(b"\t".to_vec())
        );
        assert_eq!(
            imp.step("tab switched", t0 + Duration::from_millis(900)),
            ImportStepAction::SendBytes(b"title:Disable Auto Format".to_vec())
        );
        assert_eq!(
            imp.step("found match", t0 + Duration::from_millis(1300)),
            ImportStepAction::SendBytes(b"\r".to_vec())
        );
        assert_eq!(
            imp.step(
                "Import this conversation? (y/n)",
                t0 + Duration::from_millis(1600)
            ),
            ImportStepAction::SendBytes(b"y".to_vec())
        );
        assert_eq!(
            imp.step("anything", t0 + Duration::from_millis(2000)),
            ImportStepAction::None
        );
    }

    #[test]
    fn aborts_when_no_matching_conversations() {
        let t0 = Instant::now();
        let mut imp = DesktopImporter::with_now("11111111-2222", "Missing", t0);
        let _ = imp.step("? for shortcuts", t0);
        let _ = imp.step(
            "Type to search conversations Other",
            t0 + Duration::from_millis(300),
        );
        let _ = imp.step("filter", t0 + Duration::from_millis(600));
        let act = imp.step(
            "No matching conversations found",
            t0 + Duration::from_millis(1100),
        );
        assert!(matches!(act, ImportStepAction::Aborted(_)));
    }
}
