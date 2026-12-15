use std::env;
use std::path::{Path, PathBuf};

/// Tập hợp các đường dẫn chuẩn của Antigravity CLI (`~/.gemini/antigravity-cli`).
///
/// Trong Rust, `PathBuf` là kiểu đường dẫn sở hữu (owned, giống `String`),
/// còn `&Path` là tham chiếu mượn (borrowed, giống `&str`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct AppPaths {
    /// Thư mục gốc của Antigravity CLI: `~/.gemini/antigravity-cli`
    pub cli_dir: PathBuf,
    /// Thư mục gốc của Antigravity Desktop: `~/.gemini/antigravity`
    pub desktop_dir: PathBuf,
    /// SQLite index danh sách cuộc trò chuyện: `conversation_summaries.db`
    pub summaries_db: PathBuf,
    /// Thư mục chứa từng DB chi tiết `<uuid>.db`
    pub conversations_dir: PathBuf,
    /// Thư mục chứa file tiêu đề chuẩn `<uuid>.pbtxt` (source of truth của `agy`)
    pub annotations_dir: PathBuf,
    /// Thư mục chứa transcript & tệp đính kèm `brain/<uuid>/`
    pub brain_dir: PathBuf,
    /// Thư mục chứa lockfile `presence/<uuid>.lock` để nhận diện phiên đang chạy
    pub presence_dir: PathBuf,
    /// Thư mục làm việc mặc định cho chat không gắn dự án (`No Project`)
    pub no_project_dir: PathBuf,
}

#[allow(dead_code)]
impl AppPaths {
    /// Khởi tạo toàn bộ đường dẫn từ thư mục `HOME` hiện tại.
    pub fn resolve() -> Option<Self> {
        let home = env::var_os("HOME").map(PathBuf::from)?;
        Some(Self::from_home(home))
    }

    /// Khởi tạo đường dẫn từ một thư mục `home` bất kỳ (rất tiện để viết unit test độc lập).
    pub fn from_home(home: PathBuf) -> Self {
        let gemini_dir = home.join(".gemini");
        let cli_dir = gemini_dir.join("antigravity-cli");
        let desktop_dir = gemini_dir.join("antigravity");

        Self {
            summaries_db: cli_dir.join("conversation_summaries.db"),
            conversations_dir: cli_dir.join("conversations"),
            annotations_dir: cli_dir.join("annotations"),
            brain_dir: cli_dir.join("brain"),
            presence_dir: cli_dir.join("presence"),
            no_project_dir: cli_dir.join("no-project"),
            cli_dir,
            desktop_dir,
        }
    }

    /// Đường dẫn DB chi tiết `<cli_dir>/conversations/<id>.db`.
    pub fn conversation_db(&self, id: &str) -> PathBuf {
        self.conversations_dir.join(format!("{id}.db"))
    }

    /// Đường dẫn annotation `<cli_dir>/annotations/<id>.pbtxt`.
    pub fn annotation_pbtxt(&self, id: &str) -> PathBuf {
        self.annotations_dir.join(format!("{id}.pbtxt"))
    }

    /// Đường dẫn SQLite index gốc của Antigravity Desktop: `<desktop_dir>/conversation_summaries.db`.
    pub fn desktop_summaries_db(&self) -> PathBuf {
        self.desktop_dir.join("conversation_summaries.db")
    }

    /// Đường dẫn file trạng thái `<cli_dir>/antigravity_state.pbtxt`.
    pub fn state_pbtxt(&self) -> PathBuf {
        self.cli_dir.join("antigravity_state.pbtxt")
    }

    /// Đường dẫn thư mục logs `<app_data_dir>/brain/<id>/.system_generated/logs`.
    pub fn transcript_logs_dir(&self, app_data_dir: &Path, id: &str) -> PathBuf {
        app_data_dir
            .join("brain")
            .join(id)
            .join(".system_generated")
            .join("logs")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_expected_antigravity_paths() {
        let paths = AppPaths::from_home(PathBuf::from("/tmp/fake-home"));
        assert_eq!(
            paths.cli_dir,
            PathBuf::from("/tmp/fake-home/.gemini/antigravity-cli")
        );
        assert_eq!(
            paths.desktop_dir,
            PathBuf::from("/tmp/fake-home/.gemini/antigravity")
        );
        assert_eq!(
            paths.summaries_db,
            PathBuf::from("/tmp/fake-home/.gemini/antigravity-cli/conversation_summaries.db")
        );
        assert_eq!(
            paths.desktop_summaries_db(),
            PathBuf::from("/tmp/fake-home/.gemini/antigravity/conversation_summaries.db")
        );
        assert_eq!(
            paths.annotations_dir,
            PathBuf::from("/tmp/fake-home/.gemini/antigravity-cli/annotations")
        );
        assert_eq!(
            paths.no_project_dir,
            PathBuf::from("/tmp/fake-home/.gemini/antigravity-cli/no-project")
        );
        assert_eq!(
            paths.conversation_db("abc"),
            PathBuf::from("/tmp/fake-home/.gemini/antigravity-cli/conversations/abc.db")
        );
        assert_eq!(
            paths.annotation_pbtxt("abc"),
            PathBuf::from("/tmp/fake-home/.gemini/antigravity-cli/annotations/abc.pbtxt")
        );
        assert_eq!(
            paths.state_pbtxt(),
            PathBuf::from("/tmp/fake-home/.gemini/antigravity-cli/antigravity_state.pbtxt")
        );
        assert_eq!(
            paths.transcript_logs_dir(&paths.desktop_dir, "abc"),
            PathBuf::from("/tmp/fake-home/.gemini/antigravity/brain/abc/.system_generated/logs")
        );
    }
}
