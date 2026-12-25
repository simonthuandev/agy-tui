**English** | [Tiếng Việt](README.vi.md)

# agy-tui

Ultra-lightweight standalone Rust Terminal UI (`ratatui` + `portable-pty`) wrapper for **Antigravity CLI (`agy`)**. Run inside any Linux terminal emulator or `tmux` with a Project/Conversation sidebar, real-time Context & Model Quotas dashboard, native desktop file dialogs, built-in Vim Copy Mode, and crisp terminal image previews.

---

## Highlights

- **Standalone Binary (~2.0 MB PSS Idle RAM):** Built in pure Rust as a single `6.7 MB` stripped binary (`lto = true`), eliminating the ~225 MB Kitty/Node.js/Kitten wrapper stack while keeping `agy` itself embedded inside a lightweight PTY.
- **2-Pane Layout (Any Terminal / `tmux`):** Left Sidebar (`44` cols default, resizable via `Alt+-` / `Alt+=` or mouse drag) + embedded `agy` PTY pane on the right. Shows a clean **Welcome screen** on startup without spawning idle `agy` processes prematurely.
- **Live Desktop `[D]` Sync & Auto-Import:** Merges both CLI and Antigravity Desktop `conversation_summaries.db` (read-only with WAL fingerprinting) so `[D]` chats appear immediately in `[All]` (`Alt+s`) and can be auto-imported into the CLI with confirmation (`Enter` → `y`).
- **Real-Time Orchestrator Context, Live Quotas & Notifications:** Tracks real API tokens (`Plan`/`Exec`, 2-tone `Cached`/`Uncached` bar, `Last +in / out`, `Cmp`) via model-agnostic Orchestrator detection + live `statusLine` telemetry (with `agy v1.6.x` `working` dot), updates **Model Quotas** instantly per turn with a 3-minute background refresh & expiry auto-refresh (`Alt+r` manual), and forwards terminal notifications (`OSC 9`/`99`/`777`, `BEL`) with `tmux` passthrough.
- **Floating Vim Prompt Composer (`Alt+i`) & Self-Management CLI:** Draft long prompts with `INSERT`/`NORMAL`/`VISUAL` editing, per-chat draft persistence, `Ctrl+s` (Send & Keep), `Alt+Enter` (Send & Clear), and direct `Alt+e`/`Alt+p` path insertion; manage installs directly via `--update`, `--install-version <VER>`, and `--uninstall`.
- **Full UTF-8 & IME Support:** Safe Vietnamese grapheme editing (`unicode-segmentation`), proper `fcitx5` release-event filtering, CSI `CBT`/`CHT` horizontal tab stop translation, bracketed paste, and SGR mouse scrolling.
- **CRUD Modals, Native Portals & Markdown Export:** Create chats (`a` — Current Project, No Project, GUI folder picker, or `~` path), atomically rename CLI chats (`r`), single-press lock-safe delete (`d`), and clean Q&A Markdown export (`e`) via `ashpd` (`xdg-desktop-portal` + `zenity` fallback).
- **Built-in Vim Copy Mode (`Alt+v` / `Alt+[`):** Free cursor navigation across 10,000 scrollback lines, `v`/`V`/`Ctrl+v` yellow visual selection, `/` incremental search (`n`/`N`), and yank via `wl-copy`/`xclip` + **OSC 52**.
- **Multi-File Picker (`Alt+e`) & Image Preview (`Alt+p`):** Select multiple files/images via native portal, or preview clipboard images & copied file lists with `ratatui-image` (**Kitty Graphics + `tmux` DCS passthrough**, Sixel, iTerm2, or 24-bit Halfblocks fallback). Press `Enter` to save clipboard images into `brain/<id>/.user_uploaded/` and insert clean shell-quoted raw paths, or `c` to forward native `Ctrl+V`.

---

## Footprint Benchmarks

Measured on CachyOS `x86_64` from `target/release/agy-tui` (`opt-level = 3`, `lto = true`, `codegen-units = 1`, `strip = true`):

| Metric | Value | Notes |
| --- | --- | --- |
| Release binary size | **`6.7 MB`** (`6,942,912` bytes) | Zero external `.so` deps beyond `libc`/`libm`/`libgcc_s` (`musl` release archives are static) |
| Idle wrapper RAM (`smaps_rollup`) | **`~2.0 MB PSS`** (`2,012 kB`) / **`~4.2 MB RSS`** (`4,324 kB`) | Sidebar + SQLite store + Quotas active on Welcome screen (excludes spawned `agy` child process) |

---

## Dependencies

Package names below follow **Arch Linux / AUR** naming; if you use another Linux distribution (Debian, Ubuntu, Fedora, Alpine, openSUSE, NixOS, etc.), install the equivalent packages from your distro repositories.

### Required at Runtime
- **`antigravity-cli`** (AUR — provides the `agy` binary; must already be authenticated)

### Optional Runtime (Recommended)
- **`wl-clipboard`** (Wayland `wl-copy` / `wl-paste`) **or** **`xclip`** (X11) — required for `Alt+p` clipboard reading and Copy Mode (`y`)
- **`xdg-desktop-portal`** + desktop backend (e.g. **`xdg-desktop-portal-gtk`**) **or** **`zenity`** — native GUI dialogs for folder selection (`a -> 3`), multi-file attach (`Alt+e`), and Markdown export (`e`)
- Terminal supporting **Kitty Graphics** (e.g. `kitty`, `ghostty`, `wezterm`) or **Sixel** for full-resolution image previews (`Alt+p`); falls back to 24-bit Unicode Halfblocks otherwise.
  - If running inside **`tmux`**, add the following to `~/.tmux.conf` and reload (`tmux source ~/.tmux.conf`):
    ```tmux
    set -g allow-passthrough on
    ```

### Build from Source Only
- **`rustup`** (stable Rust toolchain) and **`base-devel`** (C compiler/toolchain for bundled `rusqlite`)
- Optional fast linker on Arch/CachyOS (`x86_64`): **`clang`** and **`mold`** (with `.cargo/config.toml.example`)

---

## Installation

Prebuilt release archives (`x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`) are statically linked with `musl`, so they run on **any Linux distribution** regardless of `glibc` version.

### Option 1: Install Script (Any Linux `x86_64` / `aarch64`)

```sh
curl -fsSL https://raw.githubusercontent.com/simonthuandev/agy-tui/main/install.sh | sh
```

- Installs the verified binary to `~/.local/bin/agy-tui` (override directory with `AGY_TUI_INSTALL_DIR=...`, or pin a release with `AGY_TUI_VERSION=v0.1.0`).
- To uninstall:
  ```sh
  curl -fsSL https://raw.githubusercontent.com/simonthuandev/agy-tui/main/install.sh | sh -s -- --uninstall
  ```

### Option 2: Download `.tar.gz` Archive Manually

Download the matching `agy-tui-<tag>-<arch>-unknown-linux-musl.tar.gz` and `SHA256SUMS.txt` from [GitHub Releases](https://github.com/simonthuandev/agy-tui/releases):

```sh
sha256sum -c SHA256SUMS.txt --ignore-missing
tar -xzf agy-tui-*.tar.gz
install -Dm755 agy-tui-*/agy-tui ~/.local/bin/agy-tui
```

Ensure `~/.local/bin` is in your `$PATH`.

### Option 3: Build from Source

```sh
git clone https://github.com/simonthuandev/agy-tui.git
cd agy-tui

# Optional on Arch/CachyOS x86_64 if clang & mold are installed:
# cp .cargo/config.toml.example .cargo/config.toml

cargo build --release
install -Dm755 target/release/agy-tui ~/.local/bin/agy-tui
```

---

## Usage & Keybindings

```sh
agy-tui                        # Launch interactive 2-pane TUI
agy-tui --help                 # Print options and keybinding summary
agy-tui --version              # Print version
agy-tui --check-data           # Inspect SQLite conversations, context, and quota from CLI
agy-tui --update               # Update to latest GitHub release (add --force to reinstall)
agy-tui --install-version v0.1.1 # Install or downgrade to a specific release tag
agy-tui --uninstall            # Remove installed binary (add -y/--yes to skip prompt)
```

### Global `Alt` Shortcuts (Work from Both Sidebar & Agent Pane)

| Key | Action |
| --- | --- |
| `Alt+h` / `Alt+←` | Focus left Sidebar |
| `Alt+l` / `Alt+→` | Focus right Agent pane |
| `Alt+x` | Close active chat (back to Welcome & restore Sidebar Context preview) |
| `Alt+i` | Toggle floating bottom Vim prompt composer |
| `Alt+v` / `Alt+[` | Toggle built-in Vim Copy Mode |
| `Alt+e` | Pick one or more files/images via desktop portal |
| `Alt+p` | Preview clipboard image or copied files (`Enter` insert path, `c` native `Ctrl+V`) |
| `Alt+s` | Toggle `[CLI]` vs `[All]` (CLI + Desktop `[D]`) |
| `Alt+r` | Refresh conversation tree & Model Quotas |
| `Alt+-` / `Alt+=` | Shrink / grow Sidebar width (also supports dragging divider with mouse) |

### Sidebar Keys

| Key | Action |
| --- | --- |
| `j` / `k` or `↑` / `↓` | Move selection |
| `g` / `G` or `Home` / `End` | Jump to top / bottom |
| `Ctrl+u` / `Ctrl+d` / `PgUp` / `PgDn` | Page up / down |
| `Enter` / `Space` | Open conversation (or confirm import for `[D]`) / toggle project group |
| `h` / `←` and `l` / `→` | Collapse / expand project group |
| `/` and `Esc` | Incremental search / clear search filter |
| `a` | New conversation modal (Current Project, No Project, Pick Folder, Type Path) |
| `r` | Rename selected CLI conversation |
| `d` | Delete selected CLI conversation |
| `e` | Export selected conversation (`[D]` or CLI) to Markdown Q&A |
| `q` | Quit `agy-tui` |

### Floating Vim Prompt Composer (`Alt+i`)

| Key | Action |
| --- | --- |
| `Esc` (once) / `i`/`a`/`I`/`A`/`o`/`O` | Switch between `NORMAL` and `INSERT` modes |
| `Esc` (twice) or `Alt+i` | Hide Composer and keep the current draft |
| `Ctrl+s` *(any mode)* | Send prompt (+ file/image paths) to `agy` and **keep** draft |
| `Alt+Enter` *(any mode)* | Send prompt to `agy` and **clear** draft (recoverable via `u`) |
| `ggdG` / `ggVG` + `d`, `dd`, `dw`, `yy`, `p`/`P`, `u`/`Ctrl+r` | Standard Vim editing, Visual selection (`v`/`V`), and Undo/Redo |
| `Alt+e` / `Alt+p` | Insert file/image paths straight into Composer cursor (`c` attaches native `Ctrl+V` with `[+N img]` badge) |

### Built-in Vim Copy Mode (`Alt+v` / `Alt+[`)

| Key | Action |
| --- | --- |
| `h`/`j`/`k`/`l`, arrows | Move cursor freely (including blank columns) |
| `0` / `^` / `$`, `w` / `b` / `e` | Line & word motions |
| `g` / `G`, `H` / `M` / `L`, `Ctrl+u` / `Ctrl+d` | Jump top/bottom/screen positions & half-page scroll across 10k scrollback |
| `v` / `V` / `Ctrl+v`, `o` | Start char / line / block visual selection (yellow highlight), swap anchor |
| `/` then `Enter`, `n` / `N` | Incremental UTF-8 search & next/previous match |
| `y` / `Enter` | Copy clean selection via `wl-copy`/`xclip` + OSC 52 |
| `Esc` / `q` | Clear selection first, or exit Copy Mode |

---

## License

Released under the [MIT License](LICENSE).
