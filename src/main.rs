mod app;
mod config;
#[allow(dead_code)]
mod data;
mod keymap;
mod pty;
mod system;
mod ui;

use std::env;

use config::AppPaths;
use data::context::{compact_tokens, ContextEngine};
use data::conversations::{format_relative_time, ConversationStore, ListScope};
use data::now_ms;
use data::quota::{fetch_agy_quota, format_quota_snapshot};

fn run_data_check(paths: &AppPaths) {
    let mut store = ConversationStore::new(paths.clone());
    let cli_groups = store.list(ListScope::Cli, "");
    let all_groups = store.list(ListScope::All, "");

    let cli_count: usize = cli_groups.iter().map(|g| g.conversations.len()).sum();
    let all_count: usize = all_groups.iter().map(|g| g.conversations.len()).sum();
    println!(
        "Conversations: {cli_count} CLI ({} projects) | {all_count} All ({} projects)",
        cli_groups.len(),
        all_groups.len()
    );

    let now = now_ms();
    let newest = cli_groups
        .iter()
        .flat_map(|g| g.conversations.iter())
        .max_by_key(|c| c.modified_ms);

    println!("Top 5 CLI conversations:");
    let mut flat_cli: Vec<_> = cli_groups
        .iter()
        .flat_map(|g| g.conversations.iter())
        .collect();
    flat_cli.sort_by_key(|c| std::cmp::Reverse(c.modified_ms));
    for item in flat_cli.into_iter().take(5) {
        let age = format_relative_time(item.modified_ms, now);
        println!(
            "  - [{}] {} ({age}, {} steps) — {}",
            item.project_name, item.title, item.step_count, item.id
        );
    }

    if let Some(conv) = newest {
        let mut ctx_engine = ContextEngine::new(paths.clone());
        let ctx = ctx_engine.read(Some(&conv.id), Some(&paths.cli_dir));
        println!(
            "Latest Context ({}): {} | {:.1}% ({} / {}) | Cache {:.0}% ({}) | Msg {} · Rep {} · Tool {} · Sys {}",
            conv.title,
            ctx.model_label,
            ctx.used_pct,
            compact_tokens(ctx.used_tokens, true),
            compact_tokens(ctx.context_limit, false),
            ctx.cache_hit_rate,
            compact_tokens(ctx.cache_read_tokens, false),
            compact_tokens(ctx.buckets.messages.tokens, true),
            compact_tokens(ctx.buckets.replies.tokens, true),
            compact_tokens(ctx.buckets.tools.tokens, true),
            compact_tokens(ctx.buckets.system.tokens, true),
        );
    } else {
        println!("Latest Context: (no CLI conversations found)");
    }

    let quota = fetch_agy_quota(None, 15_000);
    let snap = format_quota_snapshot(&quota, now_ms(), now_ms());
    if snap.available {
        let summary_parts: Vec<String> = snap
            .groups
            .iter()
            .flat_map(|g| g.rows.iter())
            .map(|r| {
                format!(
                    "{} {} ({})",
                    r.short_label,
                    r.percentage,
                    r.countdown.as_deref().unwrap_or("—")
                )
            })
            .collect();
        println!(
            "Quota ({}): {}",
            snap.plan.as_deref().unwrap_or("Unknown"),
            summary_parts.join(" | ")
        );
    } else {
        println!("Quota status: {}", snap.status.as_str());
    }
}

fn help_text() -> String {
    format!(
        "\
agy-tui {} — Standalone ultra-lightweight Rust TUI wrapper for Antigravity CLI

USAGE:
    agy-tui [OPTIONS]

OPTIONS:
    -h, --help          Print help information
    -V, --version       Print version information
        --check-data    Inspect SQLite conversations, latest context, and quotas

KEYBINDINGS:
    Alt+h/l, Alt+←/→    Switch focus between Sidebar and Agent pane
    Alt+v, Alt+[        Enter built-in Vim Copy Mode (scrollback + yank)
    Alt+e               Pick one or more files/images via desktop portal
    Alt+p               Preview clipboard image/files before inserting
    Alt+s               Toggle [CLI] vs [All] (CLI + Desktop [D]) conversations
    Alt+r               Refresh conversations & Model Quotas
    Alt+- / Alt+=       Shrink / grow Sidebar width
    a / r / d / e       New / Rename / Delete / Export Markdown (in Sidebar)
    q                   Quit agy-tui
",
        env!("CARGO_PKG_VERSION")
    )
}

fn main() {
    if env::args().any(|a| a == "-h" || a == "--help") {
        print!("{}", help_text());
        return;
    }

    if env::args().any(|a| a == "--version" || a == "-V") {
        println!("agy-tui {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    let Some(paths) = AppPaths::resolve() else {
        eprintln!("Lỗi: Không đọc được biến môi trường HOME.");
        std::process::exit(1);
    };

    if env::args().any(|a| a == "--check-data") {
        run_data_check(&paths);
        return;
    }

    if let Err(err) = app::run_tui(paths) {
        eprintln!("Lỗi chạy agy-tui: {err:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_text_includes_cli_flags_and_alt_focus_shortcuts() {
        let txt = help_text();
        assert!(txt.contains("--help"));
        assert!(txt.contains("--version"));
        assert!(txt.contains("--check-data"));
        assert!(txt.contains("Alt+h/l"));
    }
}
