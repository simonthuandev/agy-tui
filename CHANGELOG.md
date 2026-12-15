# Changelog

All notable changes to this project will be documented in this file.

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
