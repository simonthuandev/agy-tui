[English](README.md) | **Tiếng Việt**

# agy-tui

Giao diện TUI độc lập viết bằng Rust (`ratatui` + `portable-pty`) cho **Antigravity CLI (`agy`)**. Chạy nhẹ nhàng trên mọi trình giả lập terminal Linux hoặc bên trong `tmux` với Sidebar nhóm theo Project/Conversation, bảng Context & Model Quotas theo thời gian thực, hộp thoại tệp/thư mục native, Copy Mode kiểu Vim tích hợp sẵn và xem trước ảnh clipboard sắc nét ngay trong terminal.

---

## Tính năng nổi bật

- **Binary độc lập siêu nhẹ (~2.0 MB PSS khi chờ):** Biên dịch thuần Rust thành 1 file binary duy nhất **`6.7 MB`** (`lto = true`, `strip = true`), bỏ hoàn toàn chuỗi Kitty/Node.js/Kitten (~225 MB trước đây) mà vẫn nhúng trọn vẹn `agy` bên trong PTY.
- **Giao diện 2 khung trên mọi Terminal / `tmux`:** Sidebar bên trái (mặc định `44` cột, co giãn bằng `Alt+-` / `Alt+=` hoặc kéo chuột ở đường viền) + khung PTY `agy` bên phải. Khi mới mở hiển thị màn hình **Welcome** gọn gàng, không tự spawn `agy` thừa khi chưa chọn hội thoại.
- **Đồng bộ Desktop `[D]` tức thì & Auto-Import:** Đọc và gộp dữ liệu từ cả DB của CLI lẫn DB của Antigravity Desktop `conversation_summaries.db` (chỉ đọc + cache fingerprint WAL) để các chat `[D]` xuất hiện ngay trong `[All]` (`Alt+s`) và hỗ trợ tự động import vào CLI chỉ bằng `Enter` → `y`.
- **Theo dõi Context Orchestrator, Quota live & Thông báo:** Đọc token API thật (`Plan`/`Exec`, thanh 2 tông `Cached`/`Uncached`, `Last +in / out`, `Cmp`) tự nhận diện mọi dòng model Orchestrator + hook `statusLine` live (sáng chấm `●` cả trạng thái `working` của `agy v1.6.x`), đồng bộ **Model Quotas** tức thì sau mỗi turn kèm tự làm mới nền 3 phút & khi hết hạn reset (`Alt+r` thủ công), và chuyển tiếp thông báo terminal (`OSC 9`/`99`/`777`, `BEL`) qua `tmux`.
- **Khung soạn Prompt Vim nổi (`Alt+i`) & Self-Management CLI:** Soạn prompt dài an toàn với `INSERT`/`NORMAL`/`VISUAL`, lưu nháp riêng từng hội thoại, `Ctrl+s` (Gửi & Giữ), `Alt+Enter` (Gửi & Xóa), chèn đường dẫn thẳng từ `Alt+e`/`Alt+p`; tự quản lý cài đặt ngay bằng `--update`, `--install-version <VER>`, và `--uninstall`.
- **Hỗ trợ tiếng Việt UTF-8 & Bộ gõ chuẩn:** Soạn thảo an toàn theo grapheme (`unicode-segmentation`), lọc sự kiện `Release` cho `fcitx5`, hỗ trợ đầy đủ `CSI CBT/CHT` tránh đè layout banner, bracketed paste và cuộn chuột SGR.
- **Thao tác CRUD, Native Portal & Xuất Markdown:** Tạo chat mới (`a` với 4 tùy chọn, hỗ trợ `~`), đổi tên (`r`) ghi atomic vào `.pbtxt` + SQLite, xóa 1 lần tự giải phóng lock (`d`), và xuất Hỏi/Đáp ra `.md` (`e`) qua `ashpd` (`xdg-desktop-portal` + fallback `zenity`).
- **Vim Copy Mode tích hợp (`Alt+v` / `Alt+[`):** Con trỏ tự do trên toàn bộ 10.000 dòng scrollback, bôi đen vàng `v`/`V`/`Ctrl+v`, tìm kiếm `/` có dấu tiếng Việt (`n`/`N`), copy sạch qua `wl-copy`/`xclip` + **OSC 52**.
- **Chọn nhiều tệp (`Alt+e`) & Preview ảnh Clipboard (`Alt+p`):** Chọn nhiều tệp/ảnh qua hộp thoại hệ thống hoặc xem trước ảnh/tệp clipboard bằng `ratatui-image` (**Kitty Graphics + `tmux` passthrough**, Sixel, iTerm2 hoặc Halfblocks 24-bit). Nhấn `Enter` để lưu ảnh vào `brain/<id>/.user_uploaded/` và chèn đúng đường dẫn thô vào `agy`, hoặc nhấn `c` để gửi `Ctrl+V` gốc.

---

## Thông số thực tế (Benchmark)

Đo trực tiếp trên CachyOS `x86_64` từ file `target/release/agy-tui` (`opt-level = 3`, `lto = true`, `codegen-units = 1`, `strip = true`):

| Chỉ số | Giá trị thực tế | Ghi chú |
| --- | --- | --- |
| Dung lượng binary release | **`6.7 MB`** (`6,942,912` bytes) | Không phụ thuộc `.so` ngoài hệ thống (bản release `musl` liên kết tĩnh hoàn toàn) |
| RAM phần vỏ `agy-tui` (`smaps_rollup`) | **`~2.0 MB PSS`** (`2,012 kB`) / **`~4.2 MB RSS`** (`4,324 kB`) | Đo lúc Sidebar + SQLite + Quotas đã nạp ở Welcome (chưa tính tiến trình con `agy`) |

---

## Dependencies (Gói phụ thuộc)

Tên các gói dưới đây lấy theo chuẩn **Arch Linux / AUR**. Nếu bạn dùng distro Linux khác (Ubuntu, Debian, Fedora, Alpine, openSUSE, NixOS...), hãy tự cài đặt các gói tương ứng trên trình quản lý gói của distro đó.

### Bắt buộc khi chạy
- **`antigravity-cli`** (AUR — cung cấp lệnh `agy`, cần đã đăng nhập sẵn tài khoản)

### Tùy chọn (Khuyên dùng để đủ tính năng)
- **`wl-clipboard`** (`wl-copy` / `wl-paste` trên Wayland) **hoặc** **`xclip`** (X11) — dùng cho đọc clipboard (`Alt+p`) và copy (`y`)
- **`xdg-desktop-portal`** kèm backend desktop (VD: **`xdg-desktop-portal-gtk`**) **hoặc** **`zenity`** — hộp thoại GUI chọn thư mục (`a -> 3`), chọn nhiều tệp (`Alt+e`) và lưu file Markdown (`e`)
- Terminal hỗ trợ **Kitty Graphics** (VD: `kitty`, `ghostty`, `wezterm`) hoặc **Sixel** để xem trước ảnh độ phân giải gốc ở `Alt+p`; các terminal khác sẽ tự động fallback sang Halfblocks 24-bit.
  - Nếu chạy `agy-tui` bên trong **`tmux`**, thêm dòng sau vào `~/.tmux.conf` rồi reload (`tmux source ~/.tmux.conf`):
    ```tmux
    set -g allow-passthrough on
    ```

### Chỉ cần khi tự biên dịch từ mã nguồn
- **`rustup`** (toolchain Rust `stable`) và **`base-devel`** (trình biên dịch C để build `rusqlite` bundled)
- Tùy chọn tăng tốc link trên Arch/CachyOS (`x86_64`): **`clang`** và **`mold`** (dùng kèm `.cargo/config.toml.example`)

---

## Cài đặt

Các bản phát hành dựng sẵn (`x86_64-unknown-linux-musl` và `aarch64-unknown-linux-musl`) được liên kết tĩnh với `musl`, giúp chạy trực tiếp trên **mọi distro Linux** không phụ thuộc phiên bản `glibc`.

### Cách 1: Cài nhanh bằng script `install.sh` (Mọi Linux `x86_64` / `aarch64`)

```sh
curl -fsSL https://raw.githubusercontent.com/simonthuandev/agy-tui/main/install.sh | sh
```

- Tự tải bản `.tar.gz` phù hợp từ GitHub Releases, kiểm tra `SHA256SUMS.txt` và cài vào `~/.local/bin/agy-tui` (có thể đổi thư mục bằng `AGY_TUI_INSTALL_DIR=...`, hoặc chọn phiên bản qua `AGY_TUI_VERSION=v0.1.0`).
- Gỡ cài đặt:
  ```sh
  curl -fsSL https://raw.githubusercontent.com/simonthuandev/agy-tui/main/install.sh | sh -s -- --uninstall
  ```

### Cách 2: Tải gói `.tar.gz` thủ công

Tải file `agy-tui-<tag>-<arch>-unknown-linux-musl.tar.gz` và `SHA256SUMS.txt` tại [GitHub Releases](https://github.com/simonthuandev/agy-tui/releases):

```sh
sha256sum -c SHA256SUMS.txt --ignore-missing
tar -xzf agy-tui-*.tar.gz
install -Dm755 agy-tui-*/agy-tui ~/.local/bin/agy-tui
```

Đảm bảo thư mục `~/.local/bin` đã có trong biến môi trường `$PATH`.

### Cách 3: Tự build từ mã nguồn

```sh
git clone https://github.com/simonthuandev/agy-tui.git
cd agy-tui

# Tùy chọn trên Arch/CachyOS x86_64 nếu đã cài clang & mold:
# cp .cargo/config.toml.example .cargo/config.toml

cargo build --release
install -Dm755 target/release/agy-tui ~/.local/bin/agy-tui
```

---

## Cách dùng & Phím tắt

```sh
agy-tui                        # Mở giao diện TUI 2 khung
agy-tui --help                 # Xem trợ giúp và phím tắt cơ bản
agy-tui --version              # Xem phiên bản
agy-tui --check-data           # Kiểm tra dữ liệu SQLite, context & quota trên terminal
agy-tui --update               # Tự cập nhật lên bản GitHub Release mới nhất (--force để cài lại)
agy-tui --install-version v0.1.1 # Cài đặt hoặc hạ cấp về đúng tag chỉ định
agy-tui --uninstall            # Gỡ cài đặt binary (-y/--yes để bỏ qua hỏi xác nhận)
```

### Phím tắt `Alt` toàn cục (Dùng được từ cả 2 khung)

| Phím | Chức năng |
| --- | --- |
| `Alt+h` / `Alt+←` | Chuyển focus sang Sidebar trái |
| `Alt+l` / `Alt+→` | Chuyển focus sang khung Agent phải |
| `Alt+x` | Đóng phiên chat đang mở về màn Welcome (bật lại preview Context trên Sidebar) |
| `Alt+i` | Bật/tắt khung soạn prompt Vim nổi ở đáy khung Agent |
| `Alt+v` / `Alt+[` | Bật/tắt Vim Copy Mode tích hợp |
| `Alt+e` | Mở portal chọn một hoặc nhiều tệp/ảnh chèn đường dẫn vào `agy` |
| `Alt+p` | Xem trước ảnh hoặc tệp đang có trong clipboard |
| `Alt+s` | Đổi chế độ hiển thị `[CLI]` ↔ `[All]` (gồm cả Desktop `[D]`) |
| `Alt+r` | Làm mới danh sách hội thoại & Model Quotas |
| `Alt+-` / `Alt+=` | Thu nhỏ / nới rộng Sidebar (có thể kéo đường chia bằng chuột) |

### Phím tắt trong Sidebar

| Phím | Chức năng |
| --- | --- |
| `j` / `k` hoặc `↑` / `↓` | Di chuyển lựa chọn |
| `g` / `G` hoặc `Home` / `End` | Nhảy lên đầu / xuống cuối danh sách |
| `Ctrl+u` / `Ctrl+d` / `PgUp` / `PgDn` | Cuộn nhanh theo trang |
| `Enter` / `Space` | Mở chat (hoặc xác nhận import `[D]`) / gập-mở Project |
| `h` / `←` và `l` / `→` | Thu gọn / bung nhóm Project |
| `/` và `Esc` | Lọc tìm kiếm / xóa bộ lọc |
| `a` | Tạo hội thoại mới (Project hiện tại, No Project, Pick Folder, nhập path `~`) |
| `r` | Đổi tên cuộc trò chuyện CLI đang chọn |
| `d` | Xóa cuộc trò chuyện CLI đang chọn |
| `e` | Xuất cuộc trò chuyện (`[D]` hoặc CLI) ra file Markdown Hỏi/Đáp |
| `q` | Thoát `agy-tui` |

### Khung soạn prompt Vim nổi (`Alt+i`)

| Phím | Chức năng |
| --- | --- |
| `Esc` (1 lần) / `i`/`a`/`I`/`A`/`o`/`O` | Chuyển qua lại giữa `NORMAL` và `INSERT` mode |
| `Esc` (2 lần) hoặc `Alt+i` | Ẩn khung Composer và giữ nguyên bản nháp |
| `Ctrl+s` *(mọi mode)* | Đưa prompt (+ đường dẫn tệp/ảnh) sang `agy` và **giữ nguyên** nháp |
| `Alt+Enter` *(mọi mode)* | Đưa prompt sang `agy` và **xóa sạch** nháp (lỡ tay vẫn `Alt+i` → `u` cứu được) |
| `ggdG` / `ggVG` + `d`, `dd`, `dw`, `yy`, `p`/`P`, `u`/`Ctrl+r` | Đầy đủ thao tác Vim cơ bản, chọn vùng `v`/`V` và Undo/Redo |
| `Alt+e` / `Alt+p` | Chèn đường dẫn tệp/ảnh thẳng vào vị trí con trỏ nháp (`c` gửi `Ctrl+V` gốc kèm badge `[+N img]`) |

### Vim Copy Mode (`Alt+v` / `Alt+[`)

| Phím | Chức năng |
| --- | --- |
| `h`/`j`/`k`/`l`, phím mũi tên | Di chuyển con trỏ tự do (kể cả khoảng trống) |
| `0` / `^` / `$`, `w` / `b` / `e` | Nhảy đầu/cuối dòng và nhảy theo từ |
| `g` / `G`, `H` / `M` / `L`, `Ctrl+u` / `Ctrl+d` | Cuộn mượt qua toàn bộ 10.000 dòng scrollback |
| `v` / `V` / `Ctrl+v`, `o` | Bôi đen vàng theo ký tự / cả dòng / khối chữ nhật, đổi đầu neo |
| `/` rồi `Enter`, `n` / `N` | Tìm kiếm tiếng Việt & nhảy kết quả tiếp/trước |
| `y` / `Enter` | Copy vùng chọn qua `wl-copy`/`xclip` + OSC 52 |
| `Esc` / `q` | Bỏ bôi đen trước, nhấn tiếp để thoát Copy Mode |

---

## Giấy phép

Phát hành theo giấy phép [MIT](LICENSE).
