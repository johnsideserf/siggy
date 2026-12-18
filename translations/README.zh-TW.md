> This is the Traditional Chinese translation of the siggy README.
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
  <a href="README.vi.md">Tiếng Việt</a>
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
  <b>繁體中文</b>
  &nbsp;|&nbsp;
  <a href="../TRANSLATING.md">參與翻譯</a>
</p>

一款在終端機中執行的 Signal 通訊軟體用戶端，帶有 IRC 的復古風格。訊息後端透過 JSON-RPC 包裝 [signal-cli](https://github.com/AsamK/signal-cli)。

![siggy 螢幕截圖](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## 安裝

### Homebrew（macOS）

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### 預先編譯的執行檔

請到 [Releases](https://github.com/johnsideserf/siggy/releases) 下載適用於您平台的最新版本。

**Linux / macOS**（一行指令）：

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows**（PowerShell）：

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

兩支腳本都會下載最新版本的執行檔，並檢查是否已安裝 signal-cli。

### 從 crates.io 安裝

需要 Rust 1.90+。

```sh
cargo install siggy
```

### 從原始碼建置

也可以複製（clone）儲存庫後在本機建置：

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## 事前準備

- 已安裝 [signal-cli](https://github.com/AsamK/signal-cli)，且可從 PATH 找到（或透過 `signal_cli_path` 指定路徑）
- 一個以次要裝置身分連結的 Signal 帳號（設定精靈會協助完成）

## 使用方式

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

第一次啟動時，設定精靈會引導您找到 signal-cli、輸入手機號碼，並掃描 QR Code 連結裝置。

## 設定

設定檔的讀取位置：
- **Linux/macOS：** `~/.config/siggy/config.toml`
- **Windows：** `%APPDATA%\siggy\config.toml`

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

所有欄位皆為選填。`signal_cli_path` 預設為 `"signal-cli"`（從 PATH 尋找），`download_dir` 預設為 `~/signal-downloads/`。在 Windows 上，如果 `signal-cli.bat` 不在 PATH 中，請填入它的完整路徑。

### 在 tmux 中顯示內嵌圖片

在 tmux 之外，siggy 會自動偵測 Kitty / iTerm2 / WezTerm / Ghostty，並以原生像素圖片顯示附件。在 tmux 裡面，由於 tmux 會對 siggy 隱藏外層終端機，因此需要做兩項設定：

1. 讓 tmux 轉送無法辨識的跳脫序列。需要 tmux 3.3+：

   ```
   set -g allow-passthrough on
   ```

   較舊版本的 tmux 請使用 `set -g allow-passthrough all`。

2. 告訴 siggy 外層終端機使用哪一種圖片協定（自動偵測只看得到 tmux）：

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

若未設定 `SIGGY_IMAGE_PROTOCOL`，則沿用原本的自動偵測（在 tmux 之外能正確判斷，在 tmux 內則退回半格字元 halfblock 顯示）。tmux 3.4+ 原生支援 Sixel 直通，不需要設定這個環境變數。

如果想要更大的 Sixel 預覽，請維持 `image_mode = "native"`，並在 `config.toml` 中調高以終端機字元格為單位的尺寸上限：

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## 主題

使用 `/theme`（別名 `/t`）或從 `/settings` > Theme 開啟主題選擇器。將自訂的 `*.toml` 主題檔放進主題目錄（Linux/macOS 為 `~/.config/siggy/themes/`，Windows 為 `%APPDATA%\siggy\themes\`），它就會出現在選擇器中。可以參考附有完整註解的範本 [`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml) 開始製作。

### Omarchy

在 [Omarchy](https://omarchy.org) 上，siggy 開箱即可跟隨桌面主題：全新安裝後會直接套用您目前使用的主題，而用 `omarchy theme set` 切換主題時，siggy 也會在約 10 秒內自動換上新配色，無須重新啟動。若想固定使用某個主題，從 `/theme` 另選一個即可。

這就是為什麼全新的 `config.toml` 會帶有 `theme = "Omarchy"`：它指的不是某套固定的配色，而是「跟隨桌面主題」。在沒有安裝 Omarchy 的電腦上，同樣的設定只會退回 siggy 內建的 Default 主題，所以放在那裡也無害（只是沒什麼作用）。

如果希望立即換色，而不是等上最多 10 秒，可以選擇安裝 theme-set hook：

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

這完全是選用的：siggy 本身絕不會寫入 `~/.config/omarchy/`，即使不安裝這個 hook，背景每 10 秒一次的輪詢也會保持同步。

主題作者可以在主題目錄中、與 `colors.toml` 並列放一個 `siggy.toml`（使用 siggy 自己的主題格式），藉此覆寫 siggy 自動推導出的顏色。

## 功能

- **收發訊息** -- 傳送與接收一對一及群組訊息
- **附件** -- 圖片預覽以半格字元（halfblock）圖像內嵌顯示；非圖片附件顯示為 `[attachment: filename]`
- **可點擊的連結** -- 網址與檔案路徑都是 OSC 8 超連結（可在 Windows Terminal、iTerm2 等終端機中點擊）
- **輸入中提示** -- 顯示誰正在輸入，並解析為聯絡人名稱
- **訊息同步** -- 從手機傳送的訊息也會出現在 TUI 中
- **資料保存** -- 以 SQLite（WAL 模式）儲存訊息；對話與已讀標記在重新啟動後依然保留
- **未讀追蹤** -- 側邊欄顯示未讀數量，聊天畫面中以「新訊息」分隔線標示
- **通知** -- 收到新訊息時響起終端機提示音（可分別設定一對一／群組，也可針對單一對話設為靜音），並支援作業系統層級的桌面通知
- **聯絡人解析** -- 名稱取自您的 Signal 通訊錄；群組會在啟動時自動載入
- **表情回應** -- 在 Normal 模式下按 `r` 回應；提供表情符號選擇器，並以徽章顯示統計（`👍 2 ❤️ 1`）
- **回覆／引用** -- 在選取的訊息上按 `q`，即可附帶引用內容回覆
- **編輯訊息** -- 按 `e` 編輯自己已傳送的訊息
- **刪除訊息** -- 按 `d` 在本機刪除，或遠端刪除（限自己的訊息）
- **刪除對話** -- 使用 `/delete` 在本機移除目前的對話（並拒絕待處理的訊息請求）
- **搜尋訊息** -- `/search <query>`，以 `n`/`N` 在結果之間跳轉
- **@提及** -- 在群組聊天中輸入 `@` 提及成員，並有自動完成
- **選取訊息** -- 捲動時醒目標示目前選取的訊息；以 `J`/`K` 在訊息之間跳轉
- **已讀回條** -- 在送出的訊息上顯示狀態符號（傳送中 → 已傳送 → 已送達 → 已讀 → 已檢視）
- **自動銷毀訊息** -- 遵循 Signal 的自動銷毀訊息計時器；可用 `/disappearing` 為個別對話設定
- **群組管理** -- 透過 `/group` 建立群組、新增／移除成員、重新命名、退出群組
- **訊息請求** -- 接受或刪除來自陌生傳送者的訊息
- **封鎖／解除封鎖** -- 使用 `/block` 與 `/unblock` 封鎖聯絡人或群組
- **滑鼠支援** -- 點擊側邊欄的對話、捲動訊息、點擊以定位游標
- **色彩主題** -- 透過 `/theme` 或 `/settings` 選擇主題
- **設定精靈** -- 第一次執行時的引導流程，以 QR Code 連結裝置
- **Vim 按鍵配置** -- 模式化編輯（Normal／Insert），支援完整的游標移動
- **指令自動完成** -- 斜線指令的 Tab 補全彈出選單
- **設定面板** -- 直接在程式內切換通知、側邊欄、內嵌圖片
- **自適應版面** -- 可調整寬度的側邊欄，在較窄的終端機（<60 欄）上會自動隱藏
- **無痕模式** -- `--incognito` 僅使用記憶體儲存，結束後不留下任何資料
- **示範模式** -- 不需要 signal-cli 也能試用介面（`--demo`）
- **檢查更新** -- 使用 `/update`，或在 `/about` 中按 `u`，即可查看是否有新版本以及升級指令。只有在您按下時才會向 GitHub 發出一次請求，除此之外不會連線。安裝方式的偵測完全在本機進行

## 指令

| 指令 | 別名 | 說明 |
|---|---|---|
| `/join <name>` | `/j` | 依聯絡人名稱、號碼或群組切換對話 |
| `/part` | `/p` | 離開目前的對話 |
| `/delete` | | 刪除目前的對話（並拒絕待處理的訊息請求） |
| `/attach` | `/a` | 開啟檔案瀏覽器以附加檔案 |
| `/search <query>` | `/s` | 在目前（或所有）對話中搜尋訊息 |
| `/sidebar` | `/sb` | 顯示／隱藏側邊欄 |
| `/bell [type]` | `/notify` | 切換通知（`direct`、`group` 或兩者） |
| `/mute [duration]` | | 將目前的對話設為靜音／取消靜音（例如 `1h`、`8h`、`1d`、`1w`） |
| `/block` | | 封鎖目前的聯絡人或群組 |
| `/unblock` | | 解除封鎖目前的聯絡人或群組 |
| `/disappearing <dur>` | `/dm` | 設定自動銷毀訊息計時器（`off`、`30s`、`5m`、`1h`、`1d`、`1w`） |
| `/group` | `/g` | 開啟群組管理選單 |
| `/theme` | `/t` | 開啟主題選擇器 |
| `/contacts` | `/c` | 瀏覽已同步的聯絡人 |
| `/settings` | | 開啟設定面板 |
| `/lock` | | 鎖定工作階段 |
| `/lock-reset` | | 變更鎖定密碼（需要輸入目前的密碼） |
| `/help` | `/h` | 顯示說明面板 |
| `/quit` | `/q` | 結束 siggy |

輸入 `/` 即可開啟自動完成彈出選單。按 `Tab` 補全，用方向鍵移動。

要傳訊息給新的聯絡人：`/join +15551234567`（E.164 格式）。

**忘記鎖定密碼了？** 結束 siggy（或強制終止程序），然後執行 `siggy --reset-lock`。它會刪除已儲存的密碼雜湊值，並印出被刪除檔案的路徑。下次執行 `/lock` 時就能設定新的密碼。

## 鍵盤快捷鍵

本程式採用 Vim 風格的模式化編輯，共有兩種模式：**Insert**（預設）與 **Normal**。

### 全域（兩種模式皆適用）

| 按鍵 | 動作 |
|---|---|
| `Ctrl+C` | 有草稿時：先警告、再清除、最後結束。輸入框為空時直接結束 |
| `Tab` / `Shift+Tab` | 下一個／上一個對話 |
| `PgUp` / `PgDn` | 捲動訊息（5 行） |
| `Ctrl+Left` / `Ctrl+Right` | 調整側邊欄寬度 |

### Normal 模式

按 `Esc` 進入 Normal 模式。

| 按鍵 | 動作 |
|---|---|
| `j` / `k` | 向下／向上捲動 1 行 |
| `J` / `K` | 跳到上一則／下一則訊息 |
| `Ctrl+D` / `Ctrl+U` | 向下／向上捲動半頁 |
| `g` / `G` | 捲動到最上方／最下方 |
| `h` / `l` | 游標左移／右移 |
| `w` / `b` | 往後／往前移動一個單字 |
| `0` / `$` | 行首／行尾 |
| `x` | 刪除游標所在的字元 |
| `D` | 從游標刪除到行尾 |
| `y` / `Y` | 複製訊息內文／整行 |
| `r` | 對選取的訊息做出表情回應 |
| `q` | 回覆／引用選取的訊息 |
| `e` | 編輯自己已傳送的訊息 |
| `d` | 刪除訊息（本機或遠端） |
| `n` / `N` | 跳到下一個／上一個搜尋結果 |
| `i` | 進入 Insert 模式 |
| `a` | 進入 Insert 模式（游標右移 1 格） |
| `I` / `A` | 在行首／行尾進入 Insert 模式 |
| `o` | 進入 Insert 模式（清空緩衝區） |
| `/` | 進入 Insert 模式並預先輸入 `/` |

### Insert 模式（預設）

| 按鍵 | 動作 |
|---|---|
| `Esc` | 切換到 Normal 模式 |
| `Enter` | 傳送訊息／執行指令 |
| `Shift+Enter` / `Alt+Enter` | 插入換行（用於多行訊息） |
| `Backspace` / `Delete` | 刪除字元 |
| `Up` / `Down` | 叫出先前的輸入紀錄 |
| `Left` / `Right` | 移動游標 |
| `Home` / `End` | 跳到行首／行尾 |

## 架構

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

以 [Ratatui](https://ratatui.rs/) + [Crossterm](https://github.com/crossterm-rs/crossterm) 打造，執行於 [Tokio](https://tokio.rs/) 非同步執行環境之上。

## 授權條款

[AGPL-3.0](../LICENSE)

為了準備原生 Signal 引擎（[#635](https://github.com/johnsideserf/siggy/issues/635)），siggy 已將授權從 GPL-3.0 改為 AGPL-3.0。該引擎建立在 Whisperfish 專案的 [presage](https://github.com/whisperfish/presage) 與 Signal 官方的 [libsignal](https://github.com/signalapp/libsignal) 之上，兩者皆採用 AGPL-3.0 授權。

siggy 是獨立專案，與 Signal Messenger LLC 或 Signal Foundation 並無關聯，也未獲得其背書。
