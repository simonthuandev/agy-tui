use std::collections::HashSet;
use std::path::PathBuf;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use ratatui::Frame;

use crate::app::App;
use crate::data::conversations::{format_relative_time, ConversationItem, ListScope, ProjectGroup};
use crate::data::now_ms;
use crate::data::quota::format_quota_snapshot;
use crate::keymap::Focus;
use crate::ui::text_input::{display_width, pad_text, truncate_text};
use crate::ui::{
    ACCENT, AMBER, BG_MODAL, BG_SEL, BLUE, BORDER_DIM, CYAN, GREEN, INK, MUTED, ORANGE, PURPLE, RED,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarRow {
    Project {
        key: String,
        name: String,
        dir: Option<PathBuf>,
        count: usize,
        collapsed: bool,
    },
    Conversation {
        item: ConversationItem,
        project_key: String,
    },
}

/// Trải phẳng cây Project/Conversation theo trạng thái thu gọn `collapsed`.
pub fn flatten_tree(groups: &[ProjectGroup], collapsed: &HashSet<String>) -> Vec<SidebarRow> {
    let mut rows = Vec::new();
    for group in groups {
        let is_collapsed = collapsed.contains(&group.key);
        rows.push(SidebarRow::Project {
            key: group.key.clone(),
            name: group.name.clone(),
            dir: group.dir.clone(),
            count: group.conversations.len(),
            collapsed: is_collapsed,
        });
        if !is_collapsed {
            for item in &group.conversations {
                rows.push(SidebarRow::Conversation {
                    item: item.clone(),
                    project_key: group.key.clone(),
                });
            }
        }
    }
    rows
}

fn format_tokens(value: u64, digits: usize) -> String {
    if value >= 1_000_000 {
        let d = if digits == 0 { 1 } else { digits };
        return format!("{:.*}M", d, value as f64 / 1_000_000.0);
    }
    if value >= 1_000 {
        return format!("{:.*}k", digits, value as f64 / 1_000.0);
    }
    value.to_string()
}

fn two_col_line(
    left: &str,
    right: &str,
    cols: usize,
    left_style: Style,
    right_style: Style,
    row_bg: Option<Color>,
) -> Line<'static> {
    let right_w = display_width(right);
    let avail_left = cols
        .saturating_sub(right_w + usize::from(right_w > 0))
        .max(1);
    let cut_left = truncate_text(left, avail_left);
    let gap = cols
        .saturating_sub(display_width(&cut_left) + right_w)
        .max(1);

    let bg_patch = row_bg.map(|bg| Style::default().bg(bg)).unwrap_or_default();
    let mut spans = vec![
        Span::styled(cut_left, left_style.patch(bg_patch)),
        Span::styled(" ".repeat(gap), bg_patch),
    ];
    if !right.is_empty() {
        spans.push(Span::styled(right.to_string(), right_style.patch(bg_patch)));
    }
    Line::from(spans)
}

fn divider_line(cols: usize) -> Line<'static> {
    Line::from(Span::styled(
        "─".repeat(cols.max(1)),
        Style::default().fg(MUTED),
    ))
}

fn context_bar_line(app: &App, cols: usize) -> Line<'static> {
    let width = cols.max(6);
    let ctx = &app.context;
    let limit = ctx.context_limit.max(ctx.used_tokens);
    if limit == 0 || (!ctx.available && ctx.used_tokens == 0) {
        return Line::from(Span::styled("░".repeat(width), Style::default().fg(MUTED)));
    }

    let buckets = [
        (ctx.buckets.messages.tokens, BLUE),
        (ctx.buckets.replies.tokens, PURPLE),
        (ctx.buckets.tools.tokens, ORANGE),
        (ctx.buckets.system.tokens, GREEN),
    ];

    let mut used_cells = 0usize;
    let mut spans = Vec::new();
    for (count, color) in buckets {
        let mut cells = if count > 0 {
            ((count as f64 / limit as f64) * width as f64).round() as usize
        } else {
            0
        };
        if count > 0 && cells == 0 && used_cells < width {
            cells = 1;
        }
        cells = cells.min(width.saturating_sub(used_cells));
        if cells > 0 {
            spans.push(Span::styled("█".repeat(cells), Style::default().fg(color)));
            used_cells += cells;
        }
    }
    let free_cells = width.saturating_sub(used_cells);
    if free_cells > 0 {
        spans.push(Span::styled(
            "░".repeat(free_cells),
            Style::default().fg(MUTED),
        ));
    }
    Line::from(spans)
}

fn mini_bar_spans(fraction: Option<f64>, width: usize) -> Vec<Span<'static>> {
    let cells = width.max(4);
    let Some(f) = fraction.filter(|v| v.is_finite()) else {
        return vec![Span::styled("─".repeat(cells), Style::default().fg(MUTED))];
    };
    let clamped = f.clamp(0.0, 1.0);
    let filled = (clamped * cells as f64).round() as usize;
    let empty = cells.saturating_sub(filled);
    let color = if clamped < 0.2 {
        RED
    } else if clamped <= 0.5 {
        AMBER
    } else {
        PURPLE
    };
    let mut spans = Vec::new();
    if filled > 0 {
        spans.push(Span::styled("█".repeat(filled), Style::default().fg(color)));
    }
    if empty > 0 {
        spans.push(Span::styled("░".repeat(empty), Style::default().fg(MUTED)));
    }
    spans
}

fn shorten_countdown(text: Option<&str>) -> String {
    let Some(t) = text else {
        return "—".to_string();
    };
    t.strip_prefix("Resets in ")
        .or_else(|| t.strip_prefix("resets in "))
        .unwrap_or(t)
        .to_string()
}

fn build_context_lines(app: &App, cols: usize, compact: bool) -> Vec<Line<'static>> {
    let ctx = &app.context;
    let known = ctx.available || ctx.is_empty || ctx.used_tokens > 0;
    let model_text = if ctx.model_label.is_empty() {
        String::new()
    } else {
        truncate_text(&ctx.model_label, cols.saturating_sub(9).max(8))
    };

    let pct_str = if known {
        format!("{:.1}%", ctx.used_pct)
    } else {
        "—".to_string()
    };
    let tok_str = if known {
        format!(
            "{} / {}",
            format_tokens(ctx.used_tokens, 1),
            format_tokens(ctx.context_limit, 0)
        )
    } else {
        "—".to_string()
    };
    let cache_str = if known {
        format!(
            "Cache {}% ({})",
            ctx.cache_hit_rate.round() as u64,
            format_tokens(ctx.cache_read_tokens, 0)
        )
    } else {
        "No active session".to_string()
    };
    let free_str = if known {
        if ctx.compaction_count > 0 {
            format!("Cmp {}", ctx.compaction_count)
        } else {
            format!("{} free", format_tokens(ctx.free_tokens, 0))
        }
    } else {
        String::new()
    };

    let mut lines = vec![
        divider_line(cols),
        two_col_line(
            "Context",
            &model_text,
            cols,
            Style::default().fg(INK).add_modifier(Modifier::BOLD),
            Style::default().fg(ACCENT),
            None,
        ),
        two_col_line(
            &pct_str,
            &tok_str,
            cols,
            Style::default().fg(INK).add_modifier(Modifier::BOLD),
            Style::default().fg(INK),
            None,
        ),
        context_bar_line(app, cols),
        two_col_line(
            &cache_str,
            &free_str,
            cols,
            Style::default().fg(MUTED),
            Style::default().fg(MUTED),
            None,
        ),
    ];

    if !compact {
        let col_w = (cols.saturating_sub(1) / 2).max(6);
        let fmt_bucket = |dot_color: Color, label: &str, val: u64| -> Vec<Span<'static>> {
            let val_text = if known {
                format_tokens(val, usize::from(val < 100_000))
            } else {
                "—".to_string()
            };
            let max_label = col_w
                .saturating_sub(2 + display_width(&val_text) + 1)
                .max(2);
            let cut_label = truncate_text(label, max_label);
            let gap = col_w
                .saturating_sub(2 + display_width(&cut_label) + display_width(&val_text))
                .max(1);
            vec![
                Span::styled("● ", Style::default().fg(dot_color)),
                Span::styled(cut_label, Style::default().fg(MUTED)),
                Span::raw(" ".repeat(gap)),
                Span::styled(val_text, Style::default().fg(INK)),
            ]
        };

        let mut r1 = fmt_bucket(BLUE, "Msg", ctx.buckets.messages.tokens);
        r1.push(Span::raw(" "));
        r1.extend(fmt_bucket(PURPLE, "Rep", ctx.buckets.replies.tokens));

        let mut r2 = fmt_bucket(ORANGE, "Tool", ctx.buckets.tools.tokens);
        r2.push(Span::raw(" "));
        r2.extend(fmt_bucket(GREEN, "Sys", ctx.buckets.system.tokens));

        lines.push(Line::from(r1));
        lines.push(Line::from(r2));
    }

    lines
}

fn build_quota_lines(app: &App, cols: usize, now: i64) -> Vec<Line<'static>> {
    let mut lines = vec![divider_line(cols)];
    let refresh_tag = if app.quota_refreshing {
        "[↻]"
    } else {
        "[Alt+r]"
    };
    let tag_color = if app.quota_refreshing { CYAN } else { MUTED };
    lines.push(two_col_line(
        "Model Quotas",
        refresh_tag,
        cols,
        Style::default().fg(INK).add_modifier(Modifier::BOLD),
        Style::default().fg(tag_color),
        None,
    ));

    let effective_quota = app.effective_quota();
    let snap = format_quota_snapshot(effective_quota, app.quota_updated_at, now);

    if !snap.available {
        let msg = match snap.status.as_str() {
            "missing_cli" => "agy CLI not found",
            "unauthenticated" => "Sign in via agy first",
            "loading" => "Checking quotas…",
            _ => "Quota unavailable",
        };
        lines.push(Line::from(Span::styled(
            pad_text(msg, cols),
            Style::default().fg(MUTED),
        )));
        return lines;
    }

    let bar_w = if cols >= 34 { 8 } else { 5 };
    for group in &snap.groups {
        for row in &group.rows {
            let pct = pad_text(&row.percentage, 4);
            let reset = shorten_countdown(row.countdown.as_deref());
            let fixed_w = 4 + 1 + 4 + 1 + bar_w + 1;
            let max_reset = cols.saturating_sub(fixed_w).max(1);
            let cut_reset = truncate_text(&reset, max_reset);
            let gap = cols.saturating_sub(fixed_w + display_width(&cut_reset));

            let mut spans = vec![
                Span::styled(format!("{} ", row.short_label), Style::default().fg(MUTED)),
                Span::styled(format!("{pct} "), Style::default().fg(INK)),
            ];
            spans.extend(mini_bar_spans(row.fraction, bar_w));
            spans.push(Span::styled(
                format!(" {cut_reset}{}", " ".repeat(gap)),
                Style::default().fg(MUTED),
            ));
            lines.push(Line::from(spans));
        }
    }

    lines
}

fn build_footer_line(app: &App, cols: usize) -> Line<'static> {
    if app.search_mode {
        let field_w = cols.saturating_sub(7).max(4);
        let tail = app.search_input.visible_tail(field_w);
        return two_col_line(
            &format!("/ {tail}█"),
            "Esc",
            cols,
            Style::default().fg(CYAN),
            Style::default().fg(MUTED),
            None,
        );
    }
    if let Some((msg, _)) = &app.status_msg {
        return Line::from(Span::styled(
            pad_text(msg, cols),
            Style::default().fg(AMBER),
        ));
    }
    if !app.search_input.is_empty() {
        return two_col_line(
            &format!("Filter: {}", app.search_input.as_str()),
            "Esc",
            cols,
            Style::default().fg(AMBER),
            Style::default().fg(MUTED),
            None,
        );
    }
    Line::from(Span::styled(
        pad_text("⏎ Open · a New · r Ren · d Del · e Exp", cols),
        Style::default().fg(MUTED),
    ))
}

fn build_tree_lines(app: &App, cols: usize, height: usize, now: i64) -> Vec<Line<'static>> {
    if app.rows.is_empty() {
        let empty_text = if app.search_input.is_empty() {
            "(no conversations)"
        } else {
            "(no matching chats)"
        };
        return vec![Line::from(Span::styled(
            pad_text(empty_text, cols),
            Style::default().fg(MUTED),
        ))];
    }

    let end = (app.scroll_offset + height).min(app.rows.len());
    let mut lines = Vec::with_capacity(end.saturating_sub(app.scroll_offset));

    for idx in app.scroll_offset..end {
        let row = &app.rows[idx];
        let is_selected = idx == app.selected_idx;
        let row_bg = is_selected.then_some(BG_SEL);

        match row {
            SidebarRow::Project {
                name,
                count,
                collapsed,
                ..
            } => {
                let arrow = if *collapsed { "▸" } else { "▾" };
                let left = format!("{arrow} {name}");
                let right = format!("({count})");
                let left_style = if is_selected {
                    Style::default().fg(INK).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD)
                };
                lines.push(two_col_line(
                    &left,
                    &right,
                    cols,
                    left_style,
                    Style::default().fg(MUTED),
                    row_bg,
                ));
            }
            SidebarRow::Conversation { item, .. } => {
                let is_active = app.active_conv_id.as_deref() == Some(item.id.as_str());
                let (dot, dot_color) = if is_active {
                    ("●", GREEN)
                } else if item.is_running {
                    ("◉", AMBER)
                } else {
                    ("○", MUTED)
                };
                let desktop_tag = if item.is_desktop { "[D] " } else { "" };
                let age = format_relative_time(item.modified_ms, now);
                let prefix_vis = format!(" {dot} {desktop_tag}");
                let right_vis = if age.is_empty() {
                    String::new()
                } else {
                    format!(" {age}")
                };
                let title_budget = cols
                    .saturating_sub(display_width(&prefix_vis) + display_width(&right_vis))
                    .max(1);
                let cut_title = truncate_text(&item.title, title_budget);
                let gap = cols.saturating_sub(
                    display_width(&prefix_vis)
                        + display_width(&cut_title)
                        + display_width(&right_vis),
                );

                let bg_patch = row_bg.map(|bg| Style::default().bg(bg)).unwrap_or_default();
                let mut title_style = Style::default().fg(INK);
                if is_selected || is_active {
                    title_style = title_style.add_modifier(Modifier::BOLD);
                }

                let mut spans = vec![
                    Span::styled(" ", bg_patch),
                    Span::styled(dot, Style::default().fg(dot_color).patch(bg_patch)),
                    Span::styled(" ", bg_patch),
                ];
                if !desktop_tag.is_empty() {
                    spans.push(Span::styled(
                        desktop_tag,
                        Style::default().fg(MUTED).patch(bg_patch),
                    ));
                }
                spans.push(Span::styled(cut_title, title_style.patch(bg_patch)));
                spans.push(Span::styled(" ".repeat(gap), bg_patch));
                if !right_vis.is_empty() {
                    spans.push(Span::styled(
                        right_vis,
                        Style::default().fg(MUTED).patch(bg_patch),
                    ));
                }
                lines.push(Line::from(spans));
            }
        }
    }

    lines
}

/// Vẽ toàn bộ Sidebar trái và cập nhật `app.layout.tree_area` & `app.scroll_offset`.
pub fn render(frame: &mut Frame, area: Rect, app: &mut App) {
    let border_color = if app.focus == Focus::Sidebar {
        GREEN
    } else {
        BORDER_DIM
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 10 || inner.height < 8 {
        app.layout.tree_area = Rect::default();
        return;
    }

    let cols = inner.width as usize;
    let now = now_ms();
    let compact = inner.height < 28;

    let mut ctx_lines = build_context_lines(app, cols, compact);
    let quota_lines = build_quota_lines(app, cols, now);
    let footer_line = build_footer_line(app, cols);

    // Đảm bảo danh sách chat vẫn có tối thiểu 2 dòng nếu terminal quá thấp.
    let min_header_plus_list = 4u16;
    if !compact
        && (ctx_lines.len() + quota_lines.len() + 1) as u16 + min_header_plus_list > inner.height
    {
        ctx_lines = build_context_lines(app, cols, true);
    }

    let mut bottom_lines = Vec::with_capacity(ctx_lines.len() + quota_lines.len() + 1);
    bottom_lines.extend(ctx_lines);
    bottom_lines.extend(quota_lines);
    bottom_lines.push(footer_line);

    let max_bottom = inner.height.saturating_sub(min_header_plus_list) as usize;
    if bottom_lines.len() > max_bottom {
        bottom_lines.drain(0..(bottom_lines.len() - max_bottom));
    }

    let chunks = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(2),
        Constraint::Length(bottom_lines.len() as u16),
    ])
    .split(inner);

    let scope_label = match app.scope {
        ListScope::All => "[All]",
        ListScope::Cli => "[CLI]",
    };
    let header = Paragraph::new(vec![
        two_col_line(
            "✦ Antigravity",
            scope_label,
            cols,
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            Style::default().fg(CYAN),
            None,
        ),
        divider_line(cols),
    ]);
    frame.render_widget(header, chunks[0]);

    let tree_area = chunks[1];
    app.layout.tree_area = tree_area;
    let visible = tree_area.height as usize;
    if app.rows.is_empty() {
        app.selected_idx = 0;
        app.scroll_offset = 0;
    } else {
        app.selected_idx = app.selected_idx.min(app.rows.len() - 1);
        if app.selected_idx < app.scroll_offset {
            app.scroll_offset = app.selected_idx;
        } else if visible > 0 && app.selected_idx >= app.scroll_offset + visible {
            app.scroll_offset = app.selected_idx + 1 - visible;
        }
    }

    let tree_widget = Paragraph::new(build_tree_lines(app, cols, visible, now));
    frame.render_widget(tree_widget, tree_area);

    let bottom_widget = Paragraph::new(bottom_lines);
    frame.render_widget(bottom_widget, chunks[2]);

    if let Some(ref item) = app.import_confirm {
        render_import_confirm_modal(frame, area, item);
    }
}

fn render_import_confirm_modal(frame: &mut Frame, area: Rect, item: &ConversationItem) {
    let w = area.width.saturating_sub(2).clamp(20, 44).min(area.width);
    let h = 5u16.min(area.height);
    if w < 16 || h < 4 {
        return;
    }
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    let popup = Rect {
        x,
        y,
        width: w,
        height: h,
    };

    frame.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Import Desktop Chat ")
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(BG_MODAL));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let inner_w = inner.width as usize;
    let body = Paragraph::new(vec![
        Line::from(Span::styled(
            pad_text(&format!(" {}", item.title), inner_w),
            Style::default()
                .fg(INK)
                .bg(BG_MODAL)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            pad_text(" Clones to CLI (Desktop safe)", inner_w),
            Style::default().fg(MUTED).bg(BG_MODAL),
        )),
        Line::from(Span::styled(
            pad_text(" [y] Import   [n] Cancel", inner_w),
            Style::default().fg(CYAN).bg(BG_MODAL),
        )),
    ]);
    frame.render_widget(body, inner);
}
