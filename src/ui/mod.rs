pub mod agent_pane;
pub mod clip_preview;
pub mod composer;
pub mod copy_mode;
pub mod modals;
pub mod sidebar;
pub mod text_input;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Color;
use ratatui::Frame;

use crate::app::App;

pub const INK: Color = Color::Indexed(252);
pub const MUTED: Color = Color::Indexed(244);
pub const ACCENT: Color = Color::Indexed(111);
pub const CYAN: Color = Color::Indexed(81);
#[allow(dead_code)]
pub const BLUE: Color = Color::Indexed(75);
pub const PURPLE: Color = Color::Indexed(141);
#[allow(dead_code)]
pub const ORANGE: Color = Color::Indexed(209);
pub const GREEN: Color = Color::Indexed(78);
pub const AMBER: Color = Color::Indexed(214);
pub const RED: Color = Color::Indexed(203);
pub const BG_SEL: Color = Color::Indexed(237);
pub const BG_MODAL: Color = Color::Indexed(235);
pub const BORDER_DIM: Color = Color::Indexed(238);

/// Lưu vùng tọa độ vừa vẽ để xử lý click/cuộn chuột và kéo chia khung chính xác.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayoutRects {
    pub sidebar_area: Rect,
    pub tree_area: Rect,
    pub agent_area: Rect,
    pub agent_inner: Rect,
    pub composer_area: Rect,
    pub divider_x: u16,
}

/// Vẽ toàn bộ giao diện 2-Pane của `agy-tui`.
pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if area.width < 20 || area.height < 8 {
        app.layout = LayoutRects::default();
        return;
    }

    let max_sidebar = (area.width / 2).max(24).min(area.width.saturating_sub(12));
    let min_sidebar = 22u16.min(max_sidebar);
    let sidebar_w = app.sidebar_width.clamp(min_sidebar, max_sidebar);

    let chunks =
        Layout::horizontal([Constraint::Length(sidebar_w), Constraint::Min(12)]).split(area);
    let sidebar_area = chunks[0];
    let agent_area = chunks[1];

    app.layout.sidebar_area = sidebar_area;
    app.layout.agent_area = agent_area;
    app.layout.divider_x = agent_area.x;

    sidebar::render(frame, sidebar_area, app);
    agent_pane::render(frame, agent_area, app);
    if let Some(ref mut preview) = app.clip_preview {
        clip_preview::render(frame, area, preview);
    }
}
