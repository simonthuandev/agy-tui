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
    SendSlashResume,
    ConfirmSlashMenu,
    WaitPicker,
    WaitOtherLoaded,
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
    select_key: u8,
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
            select_key: b'\r',
            stage: ImportStage::WaitPrompt,
            stage_started: now,
            next_allowed_at: now,
        }
    }

    fn detect_select_key(&mut self, screen_text: &str) {
        if screen_text.to_ascii_lowercase().contains("ctrl+s select") {
            self.select_key = 0x13;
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
                    self.stage = ImportStage::SendSlashResume;
                    self.stage_started = now;
                    self.next_allowed_at = now + Duration::from_millis(250);
                    return ImportStepAction::None;
                }
                if now.duration_since(self.stage_started) > Duration::from_secs(15) {
                    self.stage = ImportStage::Done;
                    return ImportStepAction::Aborted(
                        "Timed out waiting for agy interactive prompt".into(),
                    );
                }
                ImportStepAction::None
            }
            ImportStage::SendSlashResume => {
                self.stage = ImportStage::ConfirmSlashMenu;
                self.stage_started = now;
                self.next_allowed_at = now + Duration::from_millis(200);
                ImportStepAction::SendBytes(b"/resume".to_vec())
            }
            ImportStage::ConfirmSlashMenu => {
                self.detect_select_key(screen_text);
                if screen_text.contains("Browse and resume")
                    || screen_text.to_ascii_lowercase().contains("select")
                    || now.duration_since(self.stage_started) > Duration::from_millis(1200)
                {
                    self.stage = ImportStage::WaitPicker;
                    self.stage_started = now;
                    self.next_allowed_at = now + Duration::from_millis(250);
                    return ImportStepAction::SendBytes(vec![self.select_key]);
                }
                ImportStepAction::None
            }
            ImportStage::WaitPicker => {
                self.detect_select_key(screen_text);
                if screen_text.contains("Other")
                    && (screen_text.contains("Type to search conversations")
                        || screen_text.contains("tab to cycle")
                        || screen_text.contains("Switch Tab"))
                {
                    self.stage = ImportStage::WaitOtherLoaded;
                    self.stage_started = now;
                    self.next_allowed_at = now + Duration::from_millis(300);
                    return ImportStepAction::SendBytes(b"\t".to_vec());
                }
                if now.duration_since(self.stage_started) > Duration::from_secs(10) {
                    self.stage = ImportStage::Done;
                    return ImportStepAction::Aborted(
                        "Timed out waiting for /resume picker".into(),
                    );
                }
                ImportStepAction::None
            }
            ImportStage::WaitOtherLoaded => {
                self.detect_select_key(screen_text);
                let still_loading = screen_text.contains("Loading conversations")
                    || screen_text.contains("(loading...)");
                let search_ready = screen_text.contains("Type to search conversations")
                    || screen_text.contains("title:<query>");
                let timed_out = now.duration_since(self.stage_started) > Duration::from_secs(6);

                if (!still_loading && search_ready) || timed_out {
                    self.stage = ImportStage::ConfirmSelection;
                    self.stage_started = now;
                    if self.query.is_empty() {
                        self.next_allowed_at = now;
                        return ImportStepAction::None;
                    }
                    self.next_allowed_at = now + Duration::from_millis(450);
                    let payload = format!("title:{}", self.query);
                    return ImportStepAction::SendBytes(payload.into_bytes());
                }
                ImportStepAction::None
            }
            ImportStage::ConfirmSelection => {
                self.detect_select_key(screen_text);
                if screen_text.contains("No matching") || screen_text.contains("No conversations") {
                    self.stage = ImportStage::Done;
                    return ImportStepAction::Aborted(
                        "Desktop conversation not found in /resume Other tab".into(),
                    );
                }
                self.stage = ImportStage::WaitConfirm;
                self.stage_started = now;
                self.next_allowed_at = now + Duration::from_millis(200);
                ImportStepAction::SendBytes(vec![self.select_key])
            }
            ImportStage::WaitConfirm => {
                if screen_text.contains("Import this conversation?") {
                    self.stage = ImportStage::Done;
                    return ImportStepAction::SendBytes(b"y".to_vec());
                }
                if now.duration_since(self.stage_started) > Duration::from_secs(8) {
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
    fn drives_desktop_import_with_ctrl_s_select_and_other_loading() {
        let t0 = Instant::now();
        let mut imp = DesktopImporter::with_now("11111111-2222", "Disable Auto Format", t0);

        assert_eq!(imp.step("loading...", t0), ImportStepAction::None);
        // Nhận thấy prompt -> chờ 250ms mới gõ /resume
        assert_eq!(
            imp.step("? for shortcuts", t0 + Duration::from_millis(200)),
            ImportStepAction::None
        );
        assert_eq!(
            imp.step("? for shortcuts", t0 + Duration::from_millis(460)),
            ImportStepAction::SendBytes(b"/resume".to_vec())
        );
        // Đợi menu /resume hiện ctrl+s Select -> gửi Ctrl+s (0x13)
        assert_eq!(
            imp.step(
                "> /resume Browse and resume\n ctrl+s Select · tab Complete",
                t0 + Duration::from_millis(680)
            ),
            ImportStepAction::SendBytes(vec![0x13])
        );
        // Vào picker tab CLI -> nhấn Tab chuyển sang tab Other
        assert_eq!(
            imp.step(
                "CLI Other (tab to cycle)\nType to search conversations...",
                t0 + Duration::from_millis(950)
            ),
            ImportStepAction::SendBytes(b"\t".to_vec())
        );
        // Tab Other còn đang tải -> phải chờ chưa gửi title:... vội
        assert_eq!(
            imp.step(
                "CLI Other (loading...)\nLoading conversations...\nType to search conversations...",
                t0 + Duration::from_millis(1300)
            ),
            ImportStepAction::None
        );
        // Tab Other tải xong -> gửi title:<query>
        assert_eq!(
            imp.step(
                "CLI Other\nType to search conversations... (type title:<query>)",
                t0 + Duration::from_millis(1500)
            ),
            ImportStepAction::SendBytes(b"title:Disable Auto Format".to_vec())
        );
        // Chọn dòng khớp bằng Ctrl+s
        assert_eq!(
            imp.step("found match", t0 + Duration::from_millis(2000)),
            ImportStepAction::SendBytes(vec![0x13])
        );
        // Xác nhận import bằng y
        assert_eq!(
            imp.step(
                "Import this conversation? (y/n)",
                t0 + Duration::from_millis(2300)
            ),
            ImportStepAction::SendBytes(b"y".to_vec())
        );
        assert_eq!(
            imp.step("anything", t0 + Duration::from_millis(2600)),
            ImportStepAction::None
        );
    }

    #[test]
    fn drives_desktop_import_with_default_enter_select() {
        let t0 = Instant::now();
        let mut imp = DesktopImporter::with_now("11111111-2222", "Disable Auto Format", t0);

        assert_eq!(
            imp.step("? for shortcuts", t0 + Duration::from_millis(100)),
            ImportStepAction::None
        );
        assert_eq!(
            imp.step("? for shortcuts", t0 + Duration::from_millis(400)),
            ImportStepAction::SendBytes(b"/resume".to_vec())
        );
        assert_eq!(
            imp.step(
                "> /resume Browse and resume\n enter Select",
                t0 + Duration::from_millis(650)
            ),
            ImportStepAction::SendBytes(b"\r".to_vec())
        );
        assert_eq!(
            imp.step(
                "Type to search conversations\n CLI | Other ",
                t0 + Duration::from_millis(950)
            ),
            ImportStepAction::SendBytes(b"\t".to_vec())
        );
        assert_eq!(
            imp.step(
                "CLI | Other\nType to search conversations",
                t0 + Duration::from_millis(1300)
            ),
            ImportStepAction::SendBytes(b"title:Disable Auto Format".to_vec())
        );
        assert_eq!(
            imp.step("found match", t0 + Duration::from_millis(1800)),
            ImportStepAction::SendBytes(b"\r".to_vec())
        );
        assert_eq!(
            imp.step(
                "Import this conversation? (y/n)",
                t0 + Duration::from_millis(2050)
            ),
            ImportStepAction::SendBytes(b"y".to_vec())
        );
    }

    #[test]
    fn aborts_when_no_matching_conversations() {
        let t0 = Instant::now();
        let mut imp = DesktopImporter::with_now("11111111-2222", "Missing", t0);
        let _ = imp.step("? for shortcuts", t0);
        let _ = imp.step("? for shortcuts", t0 + Duration::from_millis(300));
        let _ = imp.step("Browse and resume", t0 + Duration::from_millis(550));
        let _ = imp.step(
            "Type to search conversations Other",
            t0 + Duration::from_millis(850),
        );
        let _ = imp.step(
            "Type to search conversations Other",
            t0 + Duration::from_millis(1200),
        );
        let act = imp.step(
            "No matching conversations found",
            t0 + Duration::from_millis(1700),
        );
        assert!(matches!(act, ImportStepAction::Aborted(_)));
    }
}
