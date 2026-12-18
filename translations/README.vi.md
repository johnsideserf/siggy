> This is the Vietnamese translation of the siggy README.
> Last updated against English commit: 632002f
> The [English version](../README.md) is authoritative. If this translation has drifted, trust the English.
> This translation is maintainer-provided and awaiting native-speaker review. Corrections welcome - see issue #353.

<p align="center">
  <img src="https://raw.githubusercontent.com/johnsideserf/siggy/master/siggy-banner.png" alt="siggy" width="600">
</p>

<p align="center">
  <a href="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml"><img src="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/johnsideserf/siggy/releases/latest"><img src="https://img.shields.io/github/v/release/johnsideserf/siggy" alt="Release"></a>
  <a href="../LICENSE"><img src="https://img.shields.io/github/license/johnsideserf/siggy" alt="License: AGPL-3.0"></a>
  <a href="https://crates.io/crates/siggy"><img src="https://img.shields.io/crates/v/siggy" alt="crates.io"></a>
  <a href="https://johnsideserf.github.io/siggy/"><img src="https://img.shields.io/badge/docs-siggy-blue" alt="Docs"></a>
  <a href="https://ko-fi.com/johnsideserf"><img src="https://img.shields.io/badge/Ko--fi-Support%20siggy-ff5e5b?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://x.com/siggyapp"><img src="https://img.shields.io/badge/follow-@siggyapp-000000?logo=x&logoColor=white" alt="Follow @siggyapp"></a>
</p>

<p align="center">
  <a href="../README.md">English</a>
  &nbsp;|&nbsp;
  <a href="README.id.md">Bahasa Indonesia</a>
  &nbsp;|&nbsp;
  <a href="README.cs.md">Čeština</a>
  &nbsp;|&nbsp;
  <a href="README.da.md">Dansk</a>
  &nbsp;|&nbsp;
  <a href="README.de.md">Deutsch</a>
  &nbsp;|&nbsp;
  <a href="README.es.md">Español</a>
  &nbsp;|&nbsp;
  <a href="README.fr.md">Français</a>
  &nbsp;|&nbsp;
  <a href="README.it.md">Italiano</a>
  &nbsp;|&nbsp;
  <a href="README.nl.md">Nederlands</a>
  &nbsp;|&nbsp;
  <a href="README.pl.md">Polski</a>
  &nbsp;|&nbsp;
  <a href="README.pt-BR.md">Português</a>
  &nbsp;|&nbsp;
  <a href="README.fi.md">Suomi</a>
  &nbsp;|&nbsp;
  <a href="README.sv.md">Svenska</a>
  &nbsp;|&nbsp;
  <b>Tiếng Việt</b>
  &nbsp;|&nbsp;
  <a href="README.tr.md">Türkçe</a>
  &nbsp;|&nbsp;
  <a href="README.ru.md">Русский</a>
  &nbsp;|&nbsp;
  <a href="README.uk.md">Українська</a>
  &nbsp;|&nbsp;
  <a href="README.ar.md">العربية</a>
  &nbsp;|&nbsp;
  <a href="README.fa.md">فارسی</a>
  &nbsp;|&nbsp;
  <a href="README.hi.md">हिन्दी</a>
  &nbsp;|&nbsp;
  <a href="README.ja.md">日本語</a>
  &nbsp;|&nbsp;
  <a href="README.ko.md">한국어</a>
  &nbsp;|&nbsp;
  <a href="README.zh-CN.md">简体中文</a>
  &nbsp;|&nbsp;
  <a href="README.zh-TW.md">繁體中文</a>
  &nbsp;|&nbsp;
  <a href="../TRANSLATING.md">Đóng góp bản dịch</a>
</p>

Ứng dụng nhắn tin Signal chạy trên terminal, mang phong cách IRC. siggy dùng [signal-cli](https://github.com/AsamK/signal-cli) qua JSON-RPC làm backend nhắn tin.

![Ảnh chụp màn hình siggy](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## Cài đặt

### Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### Bản dựng sẵn (binary)

Tải bản phát hành mới nhất cho nền tảng của bạn từ trang [Releases](https://github.com/johnsideserf/siggy/releases).

**Linux / macOS** (một dòng lệnh):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows** (PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

Cả hai script đều tải binary của bản phát hành mới nhất và kiểm tra xem signal-cli đã có sẵn hay chưa.

### Từ crates.io

Yêu cầu Rust 1.90+.

```sh
cargo install siggy
```

### Biên dịch từ mã nguồn

Hoặc clone repository và biên dịch trên máy:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## Yêu cầu trước khi cài đặt

- Đã cài [signal-cli](https://github.com/AsamK/signal-cli) và có thể gọi được từ PATH (hoặc cấu hình qua `signal_cli_path`)
- Một tài khoản Signal được liên kết dưới dạng thiết bị phụ (trình hướng dẫn thiết lập sẽ lo việc này)

## Cách sử dụng

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

Ở lần chạy đầu tiên, trình hướng dẫn thiết lập sẽ giúp bạn tìm signal-cli, nhập số điện thoại và liên kết thiết bị bằng mã QR.

## Cấu hình

Tệp cấu hình được đọc từ:
- **Linux/macOS:** `~/.config/siggy/config.toml`
- **Windows:** `%APPDATA%\siggy\config.toml`

```toml
account = "+15551234567"
signal_cli_path = "signal-cli"
download_dir = "/home/user/signal-downloads"
notify_direct = true
notify_group = true
desktop_notifications = false
inline_images = true
mouse_enabled = true
send_read_receipts = true
theme = "Omarchy"
```

Mọi trường đều không bắt buộc. `signal_cli_path` mặc định là `"signal-cli"` (tìm qua PATH), còn `download_dir` mặc định là `~/signal-downloads/`. Trên Windows, nếu `signal-cli.bat` không nằm trong PATH, hãy dùng đường dẫn đầy đủ tới tệp này.

### Hiển thị ảnh trực tiếp bên trong tmux

Khi chạy ngoài tmux, siggy tự động nhận diện Kitty / iTerm2 / WezTerm / Ghostty và hiển thị tệp đính kèm dưới dạng ảnh điểm ảnh gốc. Khi chạy trong tmux, bạn cần thiết lập hai việc, vì tmux che mất terminal bên ngoài khỏi siggy:

1. Cho tmux chuyển tiếp các chuỗi escape mà nó không nhận ra. Yêu cầu tmux 3.3+:

   ```
   set -g allow-passthrough on
   ```

   Các phiên bản tmux cũ hơn dùng `set -g allow-passthrough all`.

2. Cho siggy biết terminal bên ngoài dùng giao thức nào (cơ chế tự động nhận diện chỉ thấy được tmux):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

Nếu không đặt `SIGGY_IMAGE_PROTOCOL`, siggy sẽ dùng cơ chế tự động nhận diện sẵn có (chính xác khi ở ngoài tmux, còn bên trong tmux thì chuyển về halfblock). Sixel được tmux 3.4+ chuyển tiếp nguyên bản nên không cần biến môi trường này.

Để xem trước ảnh Sixel ở kích thước lớn hơn, hãy giữ `image_mode = "native"` và tăng giới hạn
số ô terminal trong `config.toml`:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## Giao diện (theme)

Mở bộ chọn theme bằng `/theme` (bí danh `/t`) hoặc từ `/settings` > Theme.
Đặt một tệp theme tùy chỉnh `*.toml` vào thư mục themes của bạn
(`~/.config/siggy/themes/` trên Linux/macOS, `%APPDATA%\siggy\themes\` trên
Windows) và theme đó sẽ xuất hiện trong bộ chọn; xem
[`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml) để có một
mẫu khởi đầu được chú thích đầy đủ.

### Omarchy

Trên [Omarchy](https://omarchy.org), siggy tự động theo theme của desktop mà không cần
cấu hình gì -- bản cài mới sẽ dùng đúng theme bạn đang chạy, và khi bạn đổi
theme bằng `omarchy theme set`, siggy sẽ đổi màu theo trong khoảng 10 giây mà không
cần khởi động lại. Nếu muốn cố định một theme khác, chỉ cần chọn nó từ `/theme`.

Đó là lý do một tệp `config.toml` mới có sẵn dòng `theme = "Omarchy"`: giá trị này không
chỉ định một bảng màu cố định, mà có nghĩa là "theo theme của desktop". Trên máy
không cài Omarchy, thiết lập này chỉ đơn giản quay về theme Default có sẵn
của siggy, nên giá trị đó vẫn vô hại (dù cũng chẳng có gì đặc biệt)
ở đó.

Nếu muốn đổi màu tức thì thay vì trong vòng 10 giây, bạn có thể cài thêm
hook theme-set:

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

Bước này hoàn toàn không bắt buộc -- siggy không bao giờ tự ghi vào `~/.config/omarchy/`,
và cơ chế kiểm tra nền mỗi 10 giây vẫn giữ mọi thứ đồng bộ khi không có hook.

Tác giả theme có thể ghi đè các màu mà siggy tự suy ra bằng cách kèm theo một tệp `siggy.toml`
(theo định dạng theme riêng của siggy) bên cạnh `colors.toml` trong thư mục theme.

## Tính năng

- **Nhắn tin** -- Gửi và nhận tin nhắn 1:1 và tin nhắn nhóm
- **Tệp đính kèm** -- Ảnh được xem trước ngay trong khung chat dưới dạng halfblock; tệp đính kèm không phải ảnh hiển thị là `[attachment: filename]`
- **Liên kết bấm được** -- URL và đường dẫn tệp là siêu liên kết OSC 8 (bấm được trong các terminal như Windows Terminal, iTerm2, v.v.)
- **Báo đang nhập** -- Cho biết ai đang gõ, kèm tên liên hệ
- **Đồng bộ tin nhắn** -- Tin nhắn gửi từ điện thoại cũng hiện trong TUI
- **Lưu trữ lâu dài** -- Lưu tin nhắn bằng SQLite ở chế độ WAL; cuộc trò chuyện và mốc đã đọc vẫn còn sau khi khởi động lại
- **Theo dõi tin chưa đọc** -- Số tin chưa đọc hiện ở thanh bên, kèm đường phân cách "tin nhắn mới" trong khung chat
- **Thông báo** -- Chuông terminal khi có tin nhắn mới (cấu hình riêng cho chat trực tiếp/nhóm, tắt tiếng theo từng cuộc trò chuyện) và thông báo desktop ở cấp hệ điều hành
- **Nhận diện liên hệ** -- Tên lấy từ danh bạ Signal của bạn; danh sách nhóm được tự động nạp khi khởi động
- **Bày tỏ cảm xúc** -- Nhấn `r` ở chế độ Normal để bày tỏ cảm xúc; bộ chọn emoji kèm huy hiệu đếm (`👍 2 ❤️ 1`)
- **Trả lời / trích dẫn** -- Nhấn `q` trên tin nhắn đang chọn để trả lời kèm nội dung trích dẫn
- **Sửa tin nhắn** -- Nhấn `e` để sửa tin nhắn bạn đã gửi
- **Xóa tin nhắn** -- Nhấn `d` để xóa trên máy hoặc xóa cho mọi người (với tin nhắn của chính bạn)
- **Xóa cuộc trò chuyện** -- Dùng `/delete` để xóa cuộc trò chuyện hiện tại trên máy (đồng thời từ chối các yêu cầu nhắn tin đang chờ)
- **Tìm kiếm tin nhắn** -- `/search <query>`, dùng `n`/`N` để nhảy giữa các kết quả
- **@nhắc tên** -- Gõ `@` trong chat nhóm để nhắc tên thành viên, có tự động hoàn thành
- **Chọn tin nhắn** -- Làm nổi bật tin nhắn đang chọn khi cuộn; `J`/`K` để nhảy giữa các tin nhắn
- **Xác nhận đã đọc** -- Ký hiệu trạng thái trên tin nhắn gửi đi (Đang gửi → Đã gửi → Đã nhận → Đã đọc → Đã xem)
- **Tin nhắn tự hủy** -- Tuân theo hẹn giờ tin nhắn tự hủy của Signal; đặt riêng cho từng cuộc trò chuyện bằng `/disappearing`
- **Quản lý nhóm** -- Tạo nhóm, thêm/xóa thành viên, đổi tên, rời nhóm qua `/group`
- **Yêu cầu nhắn tin** -- Chấp nhận hoặc xóa tin nhắn từ người gửi lạ
- **Chặn / bỏ chặn** -- Chặn liên hệ hoặc nhóm bằng `/block` và `/unblock`
- **Hỗ trợ chuột** -- Bấm vào cuộc trò chuyện ở thanh bên, cuộn tin nhắn, bấm để đặt con trỏ
- **Theme màu** -- Chọn theme qua `/theme` hoặc `/settings`
- **Trình hướng dẫn thiết lập** -- Hướng dẫn lần chạy đầu, liên kết thiết bị bằng mã QR
- **Phím tắt kiểu Vim** -- Chỉnh sửa theo chế độ (Normal/Insert) với đầy đủ thao tác di chuyển con trỏ
- **Tự động hoàn thành lệnh** -- Popup hoàn thành bằng Tab cho các lệnh gạch chéo
- **Bảng cài đặt** -- Bật/tắt thông báo, thanh bên, ảnh hiển thị trực tiếp ngay trong ứng dụng
- **Bố cục co giãn** -- Thanh bên đổi được kích thước và tự ẩn khi terminal hẹp (<60 cột)
- **Chế độ ẩn danh** -- `--incognito` chỉ lưu trong bộ nhớ; không còn gì sau khi thoát
- **Chế độ demo** -- Dùng thử giao diện mà không cần signal-cli (`--demo`)
- **Kiểm tra cập nhật** -- `/update` hoặc `u` trong `/about` cho biết đã có bản phát hành mới hơn hay chưa, kèm lệnh nâng cấp. Chỉ gửi một yêu cầu tới GitHub khi bạn nhấn, ngoài ra không gì khác. Việc nhận diện cách cài đặt chỉ diễn ra trên máy

## Lệnh

| Lệnh | Bí danh | Mô tả |
|---|---|---|
| `/join <name>` | `/j` | Chuyển sang cuộc trò chuyện theo tên liên hệ, số điện thoại hoặc nhóm |
| `/part` | `/p` | Rời cuộc trò chuyện hiện tại |
| `/delete` | | Xóa cuộc trò chuyện hiện tại (từ chối các yêu cầu nhắn tin đang chờ) |
| `/attach` | `/a` | Mở trình duyệt tệp để đính kèm tệp |
| `/search <query>` | `/s` | Tìm tin nhắn trong cuộc trò chuyện hiện tại (hoặc tất cả) |
| `/sidebar` | `/sb` | Hiện/ẩn thanh bên |
| `/bell [type]` | `/notify` | Bật/tắt thông báo (`direct`, `group` hoặc cả hai) |
| `/mute [duration]` | | Tắt/bật tiếng cuộc trò chuyện hiện tại (ví dụ `1h`, `8h`, `1d`, `1w`) |
| `/block` | | Chặn liên hệ hoặc nhóm hiện tại |
| `/unblock` | | Bỏ chặn liên hệ hoặc nhóm hiện tại |
| `/disappearing <dur>` | `/dm` | Đặt hẹn giờ tin nhắn tự hủy (`off`, `30s`, `5m`, `1h`, `1d`, `1w`) |
| `/group` | `/g` | Mở menu quản lý nhóm |
| `/theme` | `/t` | Mở bộ chọn theme |
| `/contacts` | `/c` | Duyệt danh bạ đã đồng bộ |
| `/settings` | | Mở bảng cài đặt |
| `/lock` | | Khóa phiên làm việc |
| `/lock-reset` | | Đổi cụm mật khẩu khóa (cần cụm mật khẩu hiện tại) |
| `/help` | `/h` | Hiện bảng trợ giúp |
| `/quit` | `/q` | Thoát siggy |

Gõ `/` để mở popup tự động hoàn thành. Dùng `Tab` để hoàn thành, các phím mũi tên để di chuyển.

Để nhắn tin cho một liên hệ mới: `/join +15551234567` (định dạng E.164).

**Quên cụm mật khẩu khóa?** Thoát siggy (hoặc kill tiến trình) rồi chạy `siggy --reset-lock`. Lệnh này xóa mã băm cụm mật khẩu đã lưu và in ra đường dẫn đã xóa. Lần `/lock` tiếp theo sẽ đặt một cụm mật khẩu mới.

## Phím tắt

Ứng dụng dùng cơ chế chỉnh sửa theo chế độ kiểu vim với hai chế độ: **Insert** (mặc định) và **Normal**.

### Chung (cả hai chế độ)

| Phím | Thao tác |
|---|---|
| `Ctrl+C` | Khi có bản nháp: cảnh báo, rồi xóa nháp, rồi thoát. Nếu ô soạn tin trống thì thoát |
| `Tab` / `Shift+Tab` | Cuộc trò chuyện tiếp theo / trước đó |
| `PgUp` / `PgDn` | Cuộn tin nhắn (5 dòng) |
| `Ctrl+Left` / `Ctrl+Right` | Thay đổi kích thước thanh bên |

### Chế độ Normal

Nhấn `Esc` để vào chế độ Normal.

| Phím | Thao tác |
|---|---|
| `j` / `k` | Cuộn xuống / lên 1 dòng |
| `J` / `K` | Nhảy tới tin nhắn trước / sau |
| `Ctrl+D` / `Ctrl+U` | Cuộn xuống / lên nửa trang |
| `g` / `G` | Cuộn lên đầu / xuống cuối |
| `h` / `l` | Di chuyển con trỏ sang trái / phải |
| `w` / `b` | Tiến / lùi một từ |
| `0` / `$` | Đầu / cuối dòng |
| `x` | Xóa ký tự tại con trỏ |
| `D` | Xóa từ con trỏ đến cuối |
| `y` / `Y` | Sao chép nội dung tin nhắn / cả dòng |
| `r` | Bày tỏ cảm xúc với tin nhắn đang chọn |
| `q` | Trả lời / trích dẫn tin nhắn đang chọn |
| `e` | Sửa tin nhắn bạn đã gửi |
| `d` | Xóa tin nhắn (trên máy hoặc cho mọi người) |
| `n` / `N` | Nhảy tới kết quả tìm kiếm tiếp theo / trước đó |
| `i` | Vào chế độ Insert |
| `a` | Vào chế độ Insert (con trỏ dịch phải 1) |
| `I` / `A` | Vào chế độ Insert ở đầu / cuối dòng |
| `o` | Vào chế độ Insert (xóa nội dung đang nhập) |
| `/` | Vào chế độ Insert với `/` đã gõ sẵn |

### Chế độ Insert (mặc định)

| Phím | Thao tác |
|---|---|
| `Esc` | Chuyển sang chế độ Normal |
| `Enter` | Gửi tin nhắn / thực thi lệnh |
| `Shift+Enter` / `Alt+Enter` | Xuống dòng (cho tin nhắn nhiều dòng) |
| `Backspace` / `Delete` | Xóa ký tự |
| `Up` / `Down` | Gọi lại lịch sử nhập |
| `Left` / `Right` | Di chuyển con trỏ |
| `Home` / `End` | Nhảy tới đầu / cuối dòng |

## Kiến trúc

```
Keyboard --> InputAction --> App state --> SignalClient (mpsc) --> signal-cli (JSON-RPC stdin/stdout)
signal-cli --> JsonRpcResponse --> SignalEvent (mpsc) --> App state --> SQLite + Ratatui render
```

```
+------------+   mpsc channels   +----------------+
|  TUI       | <---------------> |  Signal        |
|  (main     |   SignalEvent     |  Backend       |
|  thread)   |   UserCommand     |  (tokio task)  |
+------------+                   +--------+-------+
                                          |
                                   stdin/stdout
                                          |
                                 +--------v-------+
                                 |  signal-cli    |
                                 |  (child proc)  |
                                 +----------------+
```

Được xây dựng bằng [Ratatui](https://ratatui.rs/) + [Crossterm](https://github.com/crossterm-rs/crossterm) trên runtime bất đồng bộ [Tokio](https://tokio.rs/).

## Giấy phép

[AGPL-3.0](../LICENSE)

siggy đã chuyển giấy phép từ GPL-3.0 sang AGPL-3.0 để chuẩn bị cho engine
Signal gốc ([#635](https://github.com/johnsideserf/siggy/issues/635)),
vốn được xây dựng dựa trên [presage](https://github.com/whisperfish/presage) của
dự án Whisperfish và thư viện chính thức của Signal là
[libsignal](https://github.com/signalapp/libsignal), cả hai đều dùng AGPL-3.0.

siggy là một dự án độc lập, không liên kết với và không được bảo trợ bởi
Signal Messenger LLC hay Signal Foundation.
