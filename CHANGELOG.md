# Changelog

All notable changes to this project will be documented in this file.

## [0.1.2] - 2026-12-25

### Added
- **Self-Management CLI Flags:** Added `--update [--force]`, `--install-version <VER>`, and `--uninstall [-y/--yes]` directly in `agy-tui` with SemVer comparison (`already up to date`), SHA-256 verification, friendly HTTP 404 handling for nonexistent tags, and dev-build target protection (targeting `~/.local/bin/agy-tui` when run from Cargo `target/`).
- **Floating Vim Prompt Composer (`Alt+i`):** Added a bottom floating Vim-style prompt composer above `agy` with `INSERT` / `NORMAL` / `VISUAL` modes, `Ctrl+s` (Send & Keep draft), `Alt+Enter` (Send & Clear draft, undoable via `u`), double-`Esc` hide preserving per-conversation drafts, `ggdG` / `ggVG` + `d`, `dd`/`dw`/`yy`/`p`/`P`, and direct `Alt+e` / `Alt+p` path insertion (plus `[+N img]` badge on native `Ctrl+V`).
- **Live `statusLine` Quota Sync & Expiry Auto-Refresh:** Parsed live `quota` and `plan_tier` fields emitted by `agy v1.6.x` `statusLine` JSON so **Model Quotas** updates immediately after each turn with zero extra `agy usage` spawns, and automatically triggers a refresh (45s cooldown) shortly after any used window passes its reset time (`<1m`).

### Changed
- **Model-Agnostic Orchestrator Context Engine:** Replaced hardcoded `hydrogen`/`flash` executor checks with family-based grouping and planner metadata hints so `gemini-helium-high` (`Hel`) and future Google model codenames are automatically detected as Orchestrator Planner/Executor pairs without code updates.
- **3-Minute Background Quota Refresh:** Reduced `QUOTA_REFRESH_INTERVAL_MS` from `15` minutes to `3` minutes for idle/Welcome sessions and long-running tasks while keeping manual `Alt+r` refresh.

### Fixed
- **Active Agent Indicator on `agy v1.6.4+`:** Recognized both `agent_state == "running"` and `agent_state == "working"` for the Sidebar `●` active indicator dot.
- **False Compaction Counts on Resumed Chats:** Tightened implicit compaction fallback from `>12%` (`>5k`) to `>45%` (`>50k`) drops so server-side prompt trimming when resuming older conversations no longer inflates `Cmp`.

## [0.1.1] - 2026-12-16

### Added
- **Live `statusLine` Telemetry Bridge:** Added internal `--statusline-sink` mode wired via `agy --settings` (`stack_with_default: true`) to stream live model selection, `agent_state` (`●` running indicator), active `conversation_id`, and `current_usage` without touching `~/.gemini/antigravity-cli/settings.json`.
- **Close Active Session Shortcut (`Alt+x`):** Added global `Alt+x` keybinding (works across Sidebar, Agent pane, and Copy Mode) to close the running `agy` PTY cleanly, return to the Welcome screen, and immediately restore Sidebar Context previews.
- **Automated Release Notes Extraction:** Updated `.github/workflows/release.yml` to automatically extract the matching version section from `CHANGELOG.md` into GitHub Releases alongside generated changelog links.

### Changed
- **Orchestrator-Aware Context Panel:** Replaced heuristic token buckets (`Msg`/`Rep`/`Tool`/`Sys`) with real API metrics — tracking Planner + Executor deltas (`Plan` / `Exec`) in Orchestrator mode, a 2-tone `Cached` vs `Uncached` progress bar, `Last +in / out`, threshold alerts at `>= 80%` / `>= 95%`, and live Welcome-screen hover previews.

### Fixed
- **Terminal Notification Passthrough:** Forwarded `OSC 9`, `OSC 99`, `OSC 777;notify;`, and standalone `BEL` (`\x07`) sequences out of the embedded `agy` PTY (with automatic `tmux` DCS passthrough wrapping when `TMUX` is active), without false triggers from title/progress OSC terminators.
- **Orchestrator False Compaction & Ratchet Drift:** Stopped miscounting `Neon <-> Hydrogen` model switches as context compactions (`Cmp`) and eliminated the `reconcile()` ratchet inflation on Desktop-imported chats.
- **Prompt Preservation on `Enter`:** Pressing `Enter` on the already-open conversation in the Sidebar now focuses the Agent pane instead of restarting the `agy` PTY and discarding draft input.

## [0.1.0] - 2026-12-15

### Added
- **Standalone 2-Pane Ratatui TUI (`agy-tui`):** Works in any terminal emulator or inside `tmux` with zero Node.js, Python, or Kitty remote-control dependencies.
- **Data Layer & Live Desktop Sync:** Read-only SQLite + WAL-fingerprinted store reading both CLI and Antigravity Desktop `conversation_summaries.db` (`[CLI]` / `[All]` scope toggle via `Alt+s`, protobuf clone deduplication, real-time Context breakdown, and background Model Quotas meter).
- **Embedded PTY & VT Emulator:** Runs `agy` inside `portable-pty` + `vt100` (10,000-line scrollback, CSI `CBT`/`CHT` horizontal tab stop support, clean terminal clearing on switch, full UTF-8 / `fcitx5` Vietnamese input, bracketed paste, and SGR mouse forwarding).
- **Automated Desktop `[D]` Import:** Interactive state machine driving `/resume` (`ctrl+s` / `Enter` auto-detection and `Other` tab loading sync) to import Desktop chats into the CLI cleanly.
- **CRUD Modals, Native Portals & Markdown Exporter:** Project/folder/path New Chat (`a`), atomic `.pbtxt` + SQLite Rename (`r`), lock-safe single-press Delete (`d`), and Q&A Markdown Export (`e`) using `ashpd` (`xdg-desktop-portal`) with `zenity` fallback.
- **Built-in Vim Copy Mode (`Alt+v` / `Alt+[`):** Free cursor navigation across 10,000 scrollback lines, `v`/`V`/`Ctrl+v` yellow selection, `/` Vietnamese search (`n`/`N`), and clean `wl-copy`/`xclip` + OSC 52 yank.
- **Portal File Picker (`Alt+e`) & `ratatui-image` Preview (`Alt+p`):** Multi-file/image picker and clipboard image/files preview modal supporting Kitty Graphics (with `tmux` passthrough), Sixel, iTerm2, and 24-bit Halfblocks; inserts clean shell-escaped raw paths on `Enter` or sends native `Ctrl+V` on `c`.
- **CLI Utilities & Portable Packaging Config:** `-h`/`--help`, `-V`/`--version`, `--check-data`, MIT `LICENSE`, bilingual `README.md` / `README.vi.md`, and `.cargo/config.toml.example`.
