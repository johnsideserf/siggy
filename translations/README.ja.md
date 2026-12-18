> This is the Japanese translation of the siggy README.
> Last updated against English commit: 632002f
> The [English version](../README.md) is authoritative. If this translation has drifted, trust the English.
> This translation is maintainer-provided and awaiting native-speaker review. Corrections welcome - see issue #353.

<p align="center">
  <img src="https://raw.githubusercontent.com/johnsideserf/siggy/master/siggy-banner.png" alt="siggy" width="600">
</p>

<p align="center">
  <a href="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml"><img src="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/johnsideserf/siggy/releases/latest"><img src="https://img.shields.io/github/v/release/johnsideserf/siggy" alt="リリース"></a>
  <a href="../LICENSE"><img src="https://img.shields.io/github/license/johnsideserf/siggy" alt="ライセンス: AGPL-3.0"></a>
  <a href="https://crates.io/crates/siggy"><img src="https://img.shields.io/crates/v/siggy" alt="crates.io"></a>
  <a href="https://johnsideserf.github.io/siggy/"><img src="https://img.shields.io/badge/docs-siggy-blue" alt="ドキュメント"></a>
  <a href="https://ko-fi.com/johnsideserf"><img src="https://img.shields.io/badge/Ko--fi-Support%20siggy-ff5e5b?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://x.com/siggyapp"><img src="https://img.shields.io/badge/follow-@siggyapp-000000?logo=x&logoColor=white" alt="@siggyapp をフォロー"></a>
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
  <b>日本語</b>
  &nbsp;|&nbsp;
  <a href="README.ko.md">한국어</a>
  &nbsp;|&nbsp;
  <a href="README.zh-CN.md">简体中文</a>
  &nbsp;|&nbsp;
  <a href="README.zh-TW.md">繁體中文</a>
  &nbsp;|&nbsp;
  <a href="../TRANSLATING.md">翻訳に協力する</a>
</p>

IRC 風の見た目を持つ、ターミナルで動作する Signal メッセンジャークライアントです。メッセージングのバックエンドには [signal-cli](https://github.com/AsamK/signal-cli) を JSON-RPC 経由で利用しています。

![siggy のスクリーンショット](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## インストール

### Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### ビルド済みバイナリ

お使いのプラットフォーム向けの最新リリースを [Releases](https://github.com/johnsideserf/siggy/releases) からダウンロードしてください。

**Linux / macOS**(ワンライナー):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows**(PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

どちらのスクリプトも最新リリースのバイナリをダウンロードし、signal-cli がインストールされているかを確認します。

### crates.io から

Rust 1.90 以上が必要です。

```sh
cargo install siggy
```

### ソースからビルド

リポジトリをクローンしてローカルでビルドすることもできます:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## 前提条件

- [signal-cli](https://github.com/AsamK/signal-cli) がインストールされ、PATH から実行できること(または `signal_cli_path` で設定済みであること)
- セカンダリデバイスとしてリンクされた Signal アカウント(セットアップウィザードが処理します)

## 使い方

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

初回起動時には、セットアップウィザードが signal-cli の場所の指定、電話番号の入力、QR コードによるデバイスのリンクまでを案内します。

## 設定

設定ファイルは次の場所から読み込まれます:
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

すべての項目は省略可能です。`signal_cli_path` のデフォルトは `"signal-cli"`(PATH から検索)、`download_dir` のデフォルトは `~/signal-downloads/` です。Windows で signal-cli が PATH に含まれていない場合は、`signal-cli.bat` をフルパスで指定してください。

### tmux 内でのインライン画像表示

tmux の外では、siggy は Kitty / iTerm2 / WezTerm / Ghostty を自動検出し、添付画像をネイティブのピクセル画像として描画します。tmux の中では、tmux が外側のターミナルを siggy から隠してしまうため、次の 2 つの設定が必要です:

1. 未知のエスケープシーケンスを転送するよう tmux に指示します。tmux 3.3 以降が必要です:

   ```
   set -g allow-passthrough on
   ```

   古い tmux では `set -g allow-passthrough all` を使います。

2. 外側のターミナルが対応しているプロトコルを siggy に伝えます(自動検出では tmux しか見えないため):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

`SIGGY_IMAGE_PROTOCOL` が未設定の場合は、従来どおり自動検出が行われます(tmux の外では正しく検出され、tmux の中では halfblock にフォールバックします)。Sixel は tmux 3.4 以降ではそのまま透過されるため、この環境変数は不要です。

Sixel のプレビューをもっと大きく表示したい場合は、`image_mode = "native"` のまま、`config.toml` でターミナルのセル数の上限を引き上げてください:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## テーマ

テーマピッカーは `/theme`(エイリアス `/t`)、または `/settings` > Theme から開けます。カスタムテーマの `*.toml` ファイルをテーマディレクトリ(Linux/macOS では `~/.config/siggy/themes/`、Windows では `%APPDATA%\siggy\themes\`)に置くと、ピッカーに表示されます。すべての項目にコメントが付いたひな形として [`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml) を参考にしてください。

### Omarchy

[Omarchy](https://omarchy.org) 上では、siggy は追加設定なしでデスクトップのテーマに追従します。新規インストール時には現在使用中のテーマがそのまま反映され、`omarchy theme set` でテーマを切り替えると、再起動しなくても約 10 秒以内に siggy の配色も切り替わります。特定のテーマに固定したい場合は、`/theme` から別のテーマを選んでください。

新しく作成される `config.toml` に `theme = "Omarchy"` が書かれているのはこのためです。これは特定の配色を指すものではなく、「デスクトップのテーマに追従する」という意味です。Omarchy がインストールされていないマシンでは、この設定は siggy 組み込みの Default テーマにフォールバックするだけなので、そのままにしておいても害はありません(特に意味もありませんが)。

10 秒以内ではなく即座に配色を切り替えたい場合は、必要に応じて theme-set フックをインストールしてください:

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

これは完全に任意です。siggy 自身が `~/.config/omarchy/` に書き込むことはなく、フックがなくても 10 秒ごとのバックグラウンドのポーリングで同期が保たれます。

テーマの作者は、テーマディレクトリ内の `colors.toml` と並べて `siggy.toml`(siggy 独自のテーマ形式)を同梱することで、siggy が自動で導出する色を上書きできます。

## 機能

- **メッセージング** -- 1 対 1 およびグループでのメッセージの送受信
- **添付ファイル** -- 画像はハーフブロックアートとしてインラインでプレビュー表示。画像以外の添付ファイルは `[attachment: filename]` と表示
- **クリック可能なリンク** -- URL やファイルパスは OSC 8 ハイパーリンクになります(Windows Terminal や iTerm2 などのターミナルでクリック可能)
- **入力中インジケーター** -- 誰が入力中かを、連絡先名を解決したうえで表示
- **メッセージの同期** -- スマートフォンから送信したメッセージも TUI に表示
- **永続化** -- WAL モードの SQLite にメッセージを保存。会話や既読位置は再起動後も保持
- **未読管理** -- サイドバーに未読数を表示し、チャット内には「新着メッセージ」の区切り線を表示
- **通知** -- 新着メッセージ時のターミナルベル(個別チャット/グループごと、チャットごとのミュートを設定可能)と OS のデスクトップ通知
- **連絡先の解決** -- Signal のアドレス帳から名前を取得。グループは起動時に自動で読み込み
- **リアクション** -- Normal モードで `r` を押してリアクション。絵文字ピッカーとバッジ表示(`👍 2 ❤️ 1`)
- **返信 / 引用** -- フォーカス中のメッセージで `q` を押すと、引用付きで返信
- **メッセージの編集** -- `e` で自分が送信したメッセージを編集
- **メッセージの削除** -- `d` でローカルから削除、または(自分のメッセージなら)相手側からも削除
- **会話の削除** -- `/delete` で現在の会話をローカルから削除(保留中のメッセージリクエストは拒否されます)
- **メッセージ検索** -- `/search <query>` で検索し、`n`/`N` で結果間を移動
- **@メンション** -- グループチャットで `@` を入力すると、補完付きでメンバーをメンション
- **メッセージの選択** -- スクロール時にフォーカス中のメッセージをハイライト。`J`/`K` でメッセージ間を移動
- **既読通知** -- 送信メッセージにステータス記号を表示(送信中 → 送信済み → 配信済み → 既読 → 閲覧済み)
- **消えるメッセージ** -- Signal の消えるメッセージのタイマーに対応。`/disappearing` で会話ごとに設定可能
- **グループ管理** -- `/group` からグループの作成、メンバーの追加/削除、名前の変更、退出が可能
- **メッセージリクエスト** -- 知らない相手からのメッセージを承認または削除
- **ブロック / ブロック解除** -- `/block` と `/unblock` で連絡先やグループをブロック
- **マウス対応** -- サイドバーの会話をクリック、メッセージをスクロール、クリックでカーソルを移動
- **カラーテーマ** -- `/theme` または `/settings` からテーマを選択可能
- **セットアップウィザード** -- 初回起動時に QR コードによるデバイスリンクまでを案内
- **Vim キーバインド** -- フルカーソル移動に対応したモーダル編集(Normal/Insert)
- **コマンド補完** -- スラッシュコマンドを Tab で補完するポップアップ
- **設定オーバーレイ** -- 通知、サイドバー、インライン画像をアプリ内から切り替え
- **レスポンシブレイアウト** -- サイズ変更可能なサイドバー。狭いターミナル(60 列未満)では自動で非表示
- **シークレットモード** -- `--incognito` でメモリ内にのみ保存し、終了後には何も残りません
- **デモモード** -- signal-cli なしで UI を試せます(`--demo`)
- **アップデート確認** -- `/update`、または `/about` で `u` を押すと、新しいリリースがあるかどうかとアップグレード用のコマンドを表示します。通信は押したときに GitHub へ 1 回リクエストを送るだけで、それ以外は行いません。インストール方法の判定はローカルのみで行います

## コマンド

| コマンド | エイリアス | 説明 |
|---|---|---|
| `/join <name>` | `/j` | 連絡先名、電話番号、またはグループ名で会話を切り替える |
| `/part` | `/p` | 現在の会話から抜ける |
| `/delete` | | 現在の会話を削除する(保留中のメッセージリクエストは拒否されます) |
| `/attach` | `/a` | ファイルブラウザーを開いてファイルを添付する |
| `/search <query>` | `/s` | 現在の会話(またはすべての会話)のメッセージを検索する |
| `/sidebar` | `/sb` | サイドバーの表示/非表示を切り替える |
| `/bell [type]` | `/notify` | 通知を切り替える(`direct`、`group`、または両方) |
| `/mute [duration]` | | 現在の会話のミュート/ミュート解除(例: `1h`、`8h`、`1d`、`1w`) |
| `/block` | | 現在の連絡先またはグループをブロックする |
| `/unblock` | | 現在の連絡先またはグループのブロックを解除する |
| `/disappearing <dur>` | `/dm` | 消えるメッセージのタイマーを設定する(`off`、`30s`、`5m`、`1h`、`1d`、`1w`) |
| `/group` | `/g` | グループ管理メニューを開く |
| `/theme` | `/t` | テーマピッカーを開く |
| `/contacts` | `/c` | 同期済みの連絡先を一覧表示する |
| `/settings` | | 設定オーバーレイを開く |
| `/lock` | | セッションをロックする |
| `/lock-reset` | | ロック用パスフレーズを変更する(現在のパスフレーズが必要) |
| `/help` | `/h` | ヘルプオーバーレイを表示する |
| `/quit` | `/q` | siggy を終了する |

`/` を入力すると補完ポップアップが開きます。`Tab` で補完し、矢印キーで選択します。

新しい連絡先にメッセージを送るには: `/join +15551234567`(E.164 形式)。

**ロック用パスフレーズを忘れた場合は?** siggy を終了(またはプロセスを強制終了)してから `siggy --reset-lock` を実行してください。保存されているパスフレーズのハッシュが削除され、削除したファイルのパスが表示されます。次に `/lock` を実行すると、新しいパスフレーズを設定できます。

## キーボードショートカット

このアプリは Vim 風のモーダル編集を採用しており、**Insert**(デフォルト)と **Normal** の 2 つのモードがあります。

### グローバル(両モード共通)

| キー | 動作 |
|---|---|
| `Ctrl+C` | 下書きがある場合: 警告、次にクリア、その次に終了。入力欄が空なら終了 |
| `Tab` / `Shift+Tab` | 次 / 前の会話へ |
| `PgUp` / `PgDn` | メッセージをスクロール(5 行) |
| `Ctrl+Left` / `Ctrl+Right` | サイドバーの幅を変更 |

### Normal モード

`Esc` を押すと Normal モードに入ります。

| キー | 動作 |
|---|---|
| `j` / `k` | 1 行下 / 上にスクロール |
| `J` / `K` | 前 / 次のメッセージへ移動 |
| `Ctrl+D` / `Ctrl+U` | 半ページ下 / 上にスクロール |
| `g` / `G` | 先頭 / 末尾までスクロール |
| `h` / `l` | カーソルを左 / 右へ移動 |
| `w` / `b` | 単語単位で前進 / 後退 |
| `0` / `$` | 行頭 / 行末 |
| `x` | カーソル位置の文字を削除 |
| `D` | カーソル位置から末尾まで削除 |
| `y` / `Y` | メッセージ本文 / 行全体をコピー |
| `r` | フォーカス中のメッセージにリアクション |
| `q` | フォーカス中のメッセージに返信 / 引用 |
| `e` | 自分が送信したメッセージを編集 |
| `d` | メッセージを削除(ローカルまたはリモート) |
| `n` / `N` | 次 / 前の検索結果へ移動 |
| `i` | Insert モードに入る |
| `a` | Insert モードに入る(カーソルを 1 つ右へ) |
| `I` / `A` | 行頭 / 行末で Insert モードに入る |
| `o` | Insert モードに入る(入力内容をクリア) |
| `/` | `/` が入力済みの状態で Insert モードに入る |

### Insert モード(デフォルト)

| キー | 動作 |
|---|---|
| `Esc` | Normal モードに切り替え |
| `Enter` | メッセージを送信 / コマンドを実行 |
| `Shift+Enter` / `Alt+Enter` | 改行を挿入(複数行のメッセージ用) |
| `Backspace` / `Delete` | 文字を削除 |
| `Up` / `Down` | 入力履歴を呼び出す |
| `Left` / `Right` | カーソルを移動 |
| `Home` / `End` | 行頭 / 行末へ移動 |

## アーキテクチャ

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

[Ratatui](https://ratatui.rs/) と [Crossterm](https://github.com/crossterm-rs/crossterm) を使い、[Tokio](https://tokio.rs/) の非同期ランタイム上で構築されています。

## ライセンス

[AGPL-3.0](../LICENSE)

siggy は、ネイティブ Signal エンジン([#635](https://github.com/johnsideserf/siggy/issues/635))の準備として、ライセンスを GPL-3.0 から AGPL-3.0 に変更しました。このエンジンは、Whisperfish プロジェクトによる [presage](https://github.com/whisperfish/presage) と Signal 公式の [libsignal](https://github.com/signalapp/libsignal) をベースにしており、どちらも AGPL-3.0 です。

siggy は独立したプロジェクトであり、Signal Messenger LLC および Signal Foundation とは提携関係になく、また両者による承認や推奨を受けたものでもありません。
