> This is the Simplified Chinese translation of the siggy README.
> Last updated against English commit: 216023e
> The [English version](../README.md) is authoritative. If this translation has drifted, trust the English.

<p align="center">
  <img src="../siggy-banner.png" alt="siggy" width="600">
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
  <b>简体中文</b>
  &nbsp;|&nbsp;
  <a href="README.zh-TW.md">繁體中文</a>
  &nbsp;|&nbsp;
  <a href="../TRANSLATING.md">贡献翻译</a>
</p>

一个基于终端的 Signal 即时通讯客户端，采用 IRC 风格设计。通过 JSON-RPC 封装 [signal-cli](https://github.com/AsamK/signal-cli) 作为消息后端。

![siggy 截图](../screenshot.png)

## 安装

### Homebrew（macOS）

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### 预编译二进制文件

从 [Releases](https://github.com/johnsideserf/siggy/releases) 下载对应平台的最新版本。

**Linux / macOS**（一行命令）：

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows**（PowerShell）：

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

两个脚本都会下载最新的 Release 二进制文件，并检查 signal-cli 是否已安装。

### 通过 crates.io 安装

需要 Rust 1.90+。

```sh
cargo install siggy
```

### 从源码构建

或者克隆仓库本地构建：

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# 二进制文件位于 target/release/siggy
```

## 前置条件

- 已安装 [signal-cli](https://github.com/AsamK/signal-cli) 并可在 PATH 中访问（或通过 `signal_cli_path` 配置路径）
- 一个已作为辅助设备关联的 Signal 账户（首次设置向导会引导完成此步骤）

## 使用方法

```sh
siggy                        # 启动（使用配置文件）
siggy -a +15551234567        # 指定账户
siggy -c /path/to/config.toml  # 自定义配置文件路径
siggy --setup                # 重新运行首次设置向导
siggy --demo                 # 使用模拟数据启动（无需 signal-cli）
siggy --incognito            # 无本地消息存储（仅内存模式）
```

首次启动时，设置向导会引导你找到 signal-cli、输入手机号，并通过 QR 码关联设备。

## 配置

配置文件加载路径：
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
theme = "Default"
```

所有字段均为可选。`signal_cli_path` 默认为 `"signal-cli"`（通过 PATH 查找），`download_dir` 默认为 `~/signal-downloads/`。在 Windows 上，如果 `signal-cli.bat` 不在 PATH 中，请使用其完整路径。

### 在 tmux 中显示内联图片

在 tmux 之外，siggy 会自动检测 Kitty / iTerm2 / WezTerm / Ghostty，并将附件渲染为原生像素图片。在 tmux 内部，由于 tmux 会对 siggy 隐藏外层终端，需要完成两项设置：

1. 让 tmux 转发未知的转义序列。需要 tmux 3.3+：

   ```
   set -g allow-passthrough on
   ```

   较旧版本的 tmux 使用 `set -g allow-passthrough all`。

2. 告诉 siggy 外层终端使用哪种图片协议（自动检测只能看到 tmux）：

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # 或 iterm2 / sixel / halfblock
   ```

如果未设置 `SIGGY_IMAGE_PROTOCOL`，则使用现有的自动检测逻辑（在 tmux 外检测正确，在 tmux 内回退为半块字符渲染）。Sixel 在 tmux 3.4+ 中可原生穿透，无需设置该环境变量。

## 功能特性

- **消息收发** -- 发送和接收一对一及群组消息
- **附件** -- 图片预览以内联半块字符艺术渲染；非图片附件显示为 `[attachment: filename]`
- **可点击链接** -- URL 和文件路径采用 OSC 8 超链接格式（可在 Windows Terminal、iTerm2 等终端中点击）
- **输入提示** -- 显示正在输入的联系人，并解析联系人姓名
- **消息同步** -- 从手机发送的消息会同步显示在 TUI 中
- **消息持久化** -- SQLite 存储，采用 WAL 模式；对话和已读标记会在重启后保留
- **未读跟踪** -- 侧边栏显示未读计数，对话中有"新消息"分隔线
- **通知** -- 新消息时终端响铃（可按单聊/群聊分别配置，支持按对话静音），并支持操作系统级桌面通知
- **联系人解析** -- 使用 Signal 通讯录中的姓名；群组在启动时自动填充
- **消息反应** -- 在普通模式下按 `r` 进行反应；表情选择器带计数显示（`👍 2 ❤️ 1`）
- **回复/引用** -- 在聚焦的消息上按 `q` 可引用该消息进行回复
- **编辑消息** -- 按 `e` 编辑自己已发送的消息
- **删除消息** -- 按 `d` 删除本地或远程消息（远程删除仅限自己发送的消息）
- **删除对话** -- 使用 `/delete` 在本地删除当前对话（同时拒绝待处理的消息请求）
- **消息搜索** -- `/search <关键词>`，用 `n`/`N` 在结果间跳转
- **@提及** -- 在群聊中输入 `@` 来提及成员，带自动补全
- **消息选择** -- 滚动时高亮当前聚焦的消息；`J`/`K` 在消息间跳转
- **已读回执** -- 发出消息上的状态符号（发送中 → 已发送 → 已送达 → 已读 → 已查看）
- **限时消息** -- 遵循 Signal 的限时消息（阅后即焚）计时器；可通过 `/disappearing` 按对话设置
- **群组管理** -- 通过 `/group` 创建群组、添加/移除成员、重命名、退出群组
- **消息请求** -- 接受或删除来自陌生人的消息
- **拉黑/取消拉黑** -- 使用 `/block` 和 `/unblock` 拉黑联系人或群组
- **鼠标支持** -- 点击侧边栏切换对话、滚动消息、点击定位光标
- **颜色主题** -- 通过 `/theme` 或 `/settings` 选择主题
- **设置向导** -- 首次运行的引导流程，支持 QR 码设备关联
- **Vim 键位** -- 模态编辑（普通模式/插入模式），完整的光标移动
- **命令自动补全** -- Tab 补全弹出框，支持斜杠命令
- **设置覆盖层** -- 可在应用内切换通知、侧边栏、内联图片
- **响应式布局** -- 可调整大小的侧边栏，窄终端（<60 列）时自动隐藏
- **无痕模式** -- `--incognito` 使用内存存储，退出后不留下任何痕迹
- **演示模式** -- 无需 signal-cli 即可体验 UI（`--demo`）

## 命令

| 命令 | 别名 | 描述 |
|---|---|---|
| `/join <名称>` | `/j` | 按联系人姓名、号码或群组名切换到对话 |
| `/part` | `/p` | 离开当前对话 |
| `/delete` | | 删除当前对话（拒绝待处理的消息请求） |
| `/attach` | `/a` | 打开文件浏览器选择附件 |
| `/search <关键词>` | `/s` | 在当前（或所有）对话中搜索消息 |
| `/sidebar` | `/sb` | 切换侧边栏显示 |
| `/bell [类型]` | `/notify` | 切换通知（`direct`、`group` 或两者） |
| `/mute [时长]` | | 静音/取消静音当前对话（如 `1h`、`8h`、`1d`、`1w`） |
| `/block` | | 拉黑当前联系人或群组 |
| `/unblock` | | 取消拉黑当前联系人或群组 |
| `/disappearing <时长>` | `/dm` | 设置限时消息计时器（`off`、`30s`、`5m`、`1h`、`1d`、`1w`） |
| `/group` | `/g` | 打开群组管理菜单 |
| `/theme` | `/t` | 打开主题选择器 |
| `/contacts` | `/c` | 浏览已同步的联系人 |
| `/settings` | | 打开设置覆盖层 |
| `/lock` | | 锁定当前会话 |
| `/lock-reset` | | 更改锁定密码（需输入当前密码） |
| `/help` | `/h` | 显示帮助覆盖层 |
| `/quit` | `/q` | 退出 siggy |

输入 `/` 打开自动补全弹出框。用 `Tab` 补全，方向键导航。

向新联系人发送消息：`/join +15551234567`（E.164 格式）。

**忘记锁定密码？** 退出 siggy（或终止进程）后运行 `siggy --reset-lock`。该命令会删除已存储的密码哈希，并打印所删除文件的路径。下次使用 `/lock` 时即可设置新密码。

## 键盘快捷键

应用采用 Vim 风格的模态编辑，有两种模式：**插入模式**（默认）和**普通模式**。

### 全局（两种模式通用）

| 键 | 功能 |
|---|---|
| `Ctrl+C` | 退出 |
| `Tab` / `Shift+Tab` | 切换到下一个/上一个对话 |
| `PgUp` / `PgDn` | 滚动消息（5 行） |
| `Ctrl+Left` / `Ctrl+Right` | 调整侧边栏大小 |

### 普通模式

按 `Esc` 进入普通模式。

| 键 | 功能 |
|---|---|
| `j` / `k` | 向下/向上滚动 1 行 |
| `J` / `K` | 跳转到上一条/下一条消息 |
| `Ctrl+D` / `Ctrl+U` | 向下/向上滚动半页 |
| `g` / `G` | 滚动到顶部/底部 |
| `h` / `l` | 光标左/右移动 |
| `w` / `b` | 光标前移/后移一个词 |
| `0` / `$` | 行首/行尾 |
| `x` | 删除光标处的字符 |
| `D` | 从光标处删除到行尾 |
| `y` / `Y` | 复制消息内容/整行 |
| `r` | 对聚焦的消息进行反应 |
| `q` | 引用/回复聚焦的消息 |
| `e` | 编辑自己已发送的消息 |
| `d` | 删除消息（本地或远程） |
| `n` / `N` | 跳转到下一个/上一个搜索匹配项 |
| `i` | 进入插入模式 |
| `a` | 进入插入模式（光标右移 1 位） |
| `I` / `A` | 在行首/行尾进入插入模式 |
| `o` | 进入插入模式（清空缓冲区） |
| `/` | 进入插入模式并预先输入 `/` |

### 插入模式（默认）

| 键 | 功能 |
|---|---|
| `Esc` | 切换到普通模式 |
| `Enter` | 发送消息 / 执行命令 |
| `Shift+Enter` / `Alt+Enter` | 插入换行符（用于多行消息） |
| `Backspace` / `Delete` | 删除字符 |
| `Up` / `Down` | 调出输入历史 |
| `Left` / `Right` | 移动光标 |
| `Home` / `End` | 跳转到行首/行尾 |

## 架构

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

基于 [Ratatui](https://ratatui.rs/) + [Crossterm](https://github.com/crossterm-rs/crossterm) 构建，运行于 [Tokio](https://tokio.rs/) 异步运行时。

## 许可证

[AGPL-3.0](../LICENSE)
