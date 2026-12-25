mod app;
mod config;
#[allow(dead_code)]
mod data;
mod keymap;
mod pty;
mod system;
mod ui;

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use config::AppPaths;
use data::context::{compact_tokens, ContextEngine};
use data::conversations::{format_relative_time, ConversationStore, ListScope};
use data::now_ms;
use data::quota::{fetch_agy_quota, format_quota_snapshot};
use system::updater::{run_self_action, SelfAction};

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
        let orch_part = if ctx.is_orchestrator && ctx.planner_tokens > 0 && ctx.executor_tokens > 0
        {
            format!(
                " | Plan {} ({}) / Exec {} ({})",
                compact_tokens(ctx.planner_tokens, true),
                ctx.planner_short,
                compact_tokens(ctx.executor_tokens, true),
                ctx.executor_short
            )
        } else {
            String::new()
        };
        println!(
            "Latest Context ({}): {} | {:.1}% ({} / {}) | Cache {:.0}% ({}){} | Last +{} / {} | Cmp {}",
            conv.title,
            ctx.model_label,
            ctx.used_pct,
            compact_tokens(ctx.used_tokens, true),
            compact_tokens(ctx.context_limit, false),
            ctx.cache_hit_rate,
            compact_tokens(ctx.cache_read_tokens, false),
            orch_part,
            compact_tokens(ctx.last_input_tokens, true),
            compact_tokens(ctx.last_output_tokens, true),
            ctx.compaction_count,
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
    -h, --help                Print help information
    -V, --version             Print version information
        --check-data          Inspect SQLite conversations, latest context, and quotas
        --update [--force]    Update agy-tui to the latest GitHub release
        --install-version <V> Install or downgrade to a specific release tag (e.g. v0.1.1)
        --uninstall [-y]      Remove the installed agy-tui binary

KEYBINDINGS:
    Alt+h/l, Alt+←/→    Switch focus between Sidebar and Agent pane
    Alt+x               Close active chat (return to Welcome)
    Alt+i               Toggle floating Vim prompt composer (Ctrl+s / Alt+Enter)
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

/// Ghi atomic payload JSON từ `agy` statusLine hook mà không xuất bất kỳ ký tự nào ra stdout.
fn write_statusline_sink(target: &Path) -> std::io::Result<()> {
    let mut buf = Vec::new();
    std::io::stdin().read_to_end(&mut buf)?;
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let tmp = PathBuf::from(format!("{}.tmp.{}", target.display(), std::process::id()));
    fs::write(&tmp, &buf)?;
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliCommand {
    StatusLineSink(PathBuf),
    Help,
    Version,
    CheckData,
    SelfManage(SelfAction),
    RunTui,
}

fn parse_cli_command(args: &[String]) -> Result<CliCommand, String> {
    if args.is_empty() {
        return Ok(CliCommand::RunTui);
    }
    if args[0] == "--statusline-sink" {
        let target = args
            .get(1)
            .map(PathBuf::from)
            .ok_or_else(|| "--statusline-sink requires a path".to_string())?;
        return Ok(CliCommand::StatusLineSink(target));
    }

    let mut update = false;
    let mut force = false;
    let mut install_version: Option<String> = None;
    let mut uninstall = false;
    let mut yes = false;
    let mut check_data = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "-V" | "--version" => return Ok(CliCommand::Version),
            "--check-data" => check_data = true,
            "--update" => update = true,
            "--force" => force = true,
            "--uninstall" => uninstall = true,
            "-y" | "--yes" => yes = true,
            "--install-version" => {
                let ver = args.get(i + 1).ok_or_else(|| {
                    "--install-version requires a version (e.g. --install-version v0.1.1)"
                        .to_string()
                })?;
                if ver.trim().is_empty() || ver.starts_with('-') {
                    return Err(
                        "--install-version requires a version (e.g. --install-version v0.1.1)"
                            .to_string(),
                    );
                }
                install_version = Some(ver.clone());
                i += 1;
            }
            _ if arg.starts_with("--install-version=") => {
                let ver = &arg["--install-version=".len()..];
                if ver.trim().is_empty() {
                    return Err(
                        "--install-version requires a version (e.g. --install-version=v0.1.1)"
                            .to_string(),
                    );
                }
                install_version = Some(ver.to_string());
            }
            _ if arg.starts_with('-') => {
                return Err(format!(
                    "Unknown option: {arg}\nRun `agy-tui --help` for usage."
                ));
            }
            _ => {
                return Err(format!(
                    "Unexpected argument: {arg}\nRun `agy-tui --help` for usage."
                ));
            }
        }
        i += 1;
    }

    let action_count = usize::from(update)
        + usize::from(install_version.is_some())
        + usize::from(uninstall)
        + usize::from(check_data);
    if action_count > 1 {
        return Err(
            "Options --update, --install-version, --uninstall, and --check-data are mutually exclusive."
                .to_string(),
        );
    }

    if force && !update {
        return Err("--force can only be used with --update.".to_string());
    }
    if yes && !uninstall {
        return Err("-y/--yes can only be used with --uninstall.".to_string());
    }

    if check_data {
        Ok(CliCommand::CheckData)
    } else if update {
        Ok(CliCommand::SelfManage(SelfAction::Update { force }))
    } else if let Some(version) = install_version {
        Ok(CliCommand::SelfManage(SelfAction::InstallVersion {
            version,
        }))
    } else if uninstall {
        Ok(CliCommand::SelfManage(SelfAction::Uninstall { yes }))
    } else {
        Ok(CliCommand::RunTui)
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let command = match parse_cli_command(&args) {
        Ok(cmd) => cmd,
        Err(msg) => {
            eprintln!("Error: {msg}");
            std::process::exit(2);
        }
    };

    match command {
        CliCommand::StatusLineSink(target) => {
            let _ = write_statusline_sink(&target);
        }
        CliCommand::Help => {
            print!("{}", help_text());
        }
        CliCommand::Version => {
            println!("agy-tui {}", env!("CARGO_PKG_VERSION"));
        }
        CliCommand::CheckData => {
            let Some(paths) = AppPaths::resolve() else {
                eprintln!("Lỗi: Không đọc được biến môi trường HOME.");
                std::process::exit(1);
            };
            run_data_check(&paths);
        }
        CliCommand::SelfManage(action) => {
            if let Err(err) = run_self_action(action) {
                eprintln!("Error: {err:#}");
                std::process::exit(1);
            }
        }
        CliCommand::RunTui => {
            let Some(paths) = AppPaths::resolve() else {
                eprintln!("Lỗi: Không đọc được biến môi trường HOME.");
                std::process::exit(1);
            };
            if let Err(err) = app::run_tui(paths) {
                eprintln!("Lỗi chạy agy-tui: {err:#}");
                std::process::exit(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn help_text_includes_cli_flags_and_alt_focus_shortcuts() {
        let txt = help_text();
        assert!(txt.contains("--help"));
        assert!(txt.contains("--version"));
        assert!(txt.contains("--check-data"));
        assert!(txt.contains("--update"));
        assert!(txt.contains("--install-version"));
        assert!(txt.contains("--uninstall"));
        assert!(txt.contains("Alt+h/l"));
        assert!(txt.contains("Alt+x"));
        assert!(txt.contains("Alt+i"));
    }

    #[test]
    fn parses_self_management_and_standard_cli_flags() {
        assert_eq!(parse_cli_command(&args(&[])), Ok(CliCommand::RunTui));
        assert_eq!(parse_cli_command(&args(&["--help"])), Ok(CliCommand::Help));
        assert_eq!(
            parse_cli_command(&args(&["--version"])),
            Ok(CliCommand::Version)
        );
        assert_eq!(
            parse_cli_command(&args(&["--check-data"])),
            Ok(CliCommand::CheckData)
        );
        assert_eq!(
            parse_cli_command(&args(&["--statusline-sink", "/tmp/sl.json"])),
            Ok(CliCommand::StatusLineSink(PathBuf::from("/tmp/sl.json")))
        );
        assert_eq!(
            parse_cli_command(&args(&["--update"])),
            Ok(CliCommand::SelfManage(SelfAction::Update { force: false }))
        );
        assert_eq!(
            parse_cli_command(&args(&["--update", "--force"])),
            Ok(CliCommand::SelfManage(SelfAction::Update { force: true }))
        );
        assert_eq!(
            parse_cli_command(&args(&["--install-version", "v0.1.1"])),
            Ok(CliCommand::SelfManage(SelfAction::InstallVersion {
                version: "v0.1.1".to_string()
            }))
        );
        assert_eq!(
            parse_cli_command(&args(&["--install-version=0.1.1"])),
            Ok(CliCommand::SelfManage(SelfAction::InstallVersion {
                version: "0.1.1".to_string()
            }))
        );
        assert_eq!(
            parse_cli_command(&args(&["--uninstall", "-y"])),
            Ok(CliCommand::SelfManage(SelfAction::Uninstall { yes: true }))
        );

        assert!(parse_cli_command(&args(&["--install-version"])).is_err());
        assert!(parse_cli_command(&args(&["--install-version="])).is_err());
        assert!(parse_cli_command(&args(&["--bogus"])).is_err());
        assert!(parse_cli_command(&args(&["--update", "--uninstall"])).is_err());
        assert!(parse_cli_command(&args(&["--force"])).is_err());
        assert!(parse_cli_command(&args(&["-y"])).is_err());
    }
}
