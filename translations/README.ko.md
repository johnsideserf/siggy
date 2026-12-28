> This is the Korean translation of the siggy README.
> Last updated against English commit: 632002f
> The [English version](../README.md) is authoritative. If this translation has drifted, trust the English.
> This translation is maintainer-provided and awaiting native-speaker review. Corrections welcome - see issue #353.

<p align="center">
  <img src="https://raw.githubusercontent.com/johnsideserf/siggy/master/siggy-banner.png" alt="siggy" width="600">
</p>

<p align="center">
  <a href="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml"><img src="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/johnsideserf/siggy/releases/latest"><img src="https://img.shields.io/github/v/release/johnsideserf/siggy" alt="릴리스"></a>
  <a href="../LICENSE"><img src="https://img.shields.io/github/license/johnsideserf/siggy" alt="라이선스: AGPL-3.0"></a>
  <a href="https://crates.io/crates/siggy"><img src="https://img.shields.io/crates/v/siggy" alt="crates.io"></a>
  <a href="https://johnsideserf.github.io/siggy/"><img src="https://img.shields.io/badge/docs-siggy-blue" alt="문서"></a>
  <a href="https://ko-fi.com/johnsideserf"><img src="https://img.shields.io/badge/Ko--fi-Support%20siggy-ff5e5b?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://x.com/siggyapp"><img src="https://img.shields.io/badge/follow-@siggyapp-000000?logo=x&logoColor=white" alt="@siggyapp 팔로우"></a>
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
  <b>한국어</b>
  &nbsp;|&nbsp;
  <a href="README.zh-CN.md">简体中文</a>
  &nbsp;|&nbsp;
  <a href="README.zh-TW.md">繁體中文</a>
  &nbsp;|&nbsp;
  <a href="../TRANSLATING.md">번역에 참여하기</a>
</p>

IRC 감성을 담은 터미널 기반 Signal 메신저 클라이언트입니다. 메시징 백엔드로 [signal-cli](https://github.com/AsamK/signal-cli)를 JSON-RPC로 감싸서 사용합니다.

![siggy 스크린샷](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## 설치

### Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### 미리 빌드된 바이너리

[Releases](https://github.com/johnsideserf/siggy/releases)에서 사용 중인 플랫폼에 맞는 최신 릴리스를 내려받습니다.

**Linux / macOS** (한 줄 명령):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows** (PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

두 스크립트 모두 최신 릴리스 바이너리를 내려받고 signal-cli가 설치되어 있는지 확인합니다.

### crates.io에서 설치

Rust 1.90 이상이 필요합니다.

```sh
cargo install siggy
```

### 소스에서 빌드

또는 저장소를 클론해 로컬에서 빌드할 수 있습니다.

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## 사전 요구 사항

- [signal-cli](https://github.com/AsamK/signal-cli)가 설치되어 있고 PATH에서 실행할 수 있어야 합니다(또는 `signal_cli_path`로 경로 지정).
- 보조 기기로 연결된 Signal 계정(설정 마법사가 연결 과정을 처리합니다).

## 사용법

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

처음 실행하면 설정 마법사가 signal-cli 위치 찾기, 전화번호 입력, QR 코드를 통한 기기 연결 과정을 차례로 안내합니다.

## 설정

설정 파일은 다음 위치에서 읽어 옵니다.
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

모든 항목은 선택 사항입니다. `signal_cli_path`의 기본값은 `"signal-cli"`(PATH에서 검색)이고, `download_dir`의 기본값은 `~/signal-downloads/`입니다. Windows에서 `signal-cli.bat`이 PATH에 없다면 전체 경로를 지정하세요.

### tmux 안에서 인라인 이미지 표시

tmux 밖에서는 siggy가 Kitty / iTerm2 / WezTerm / Ghostty를 자동으로 감지해 첨부 이미지를 네이티브 픽셀 이미지로 렌더링합니다. tmux 안에서는 tmux가 바깥 터미널을 siggy에게 가리기 때문에 두 가지를 설정해야 합니다.

1. tmux가 알 수 없는 이스케이프 시퀀스를 그대로 전달하도록 설정합니다. tmux 3.3 이상이 필요합니다.

   ```
   set -g allow-passthrough on
   ```

   이전 버전의 tmux에서는 `set -g allow-passthrough all`을 사용합니다.

2. 바깥 터미널이 사용하는 프로토콜을 siggy에 알려 줍니다(자동 감지로는 tmux만 보입니다).

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

`SIGGY_IMAGE_PROTOCOL`이 설정되지 않으면 기존 자동 감지가 동작합니다(tmux 밖에서는 정확하게 감지하고, tmux 안에서는 halfblock으로 대체됩니다). Sixel은 tmux 3.4 이상에서 기본적으로 통과되므로 이 환경 변수가 필요 없습니다.

Sixel 미리보기를 더 크게 보려면 `image_mode = "native"`를 유지한 채
`config.toml`에서 터미널 셀 단위 제한값을 늘립니다.

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## 테마

테마 선택기는 `/theme`(별칭 `/t`) 또는 `/settings` > Theme에서 열 수 있습니다.
사용자 정의 `*.toml` 테마 파일을 테마 디렉터리
(Linux/macOS에서는 `~/.config/siggy/themes/`, Windows에서는 `%APPDATA%\siggy\themes\`)에
넣으면 선택기에 표시됩니다. 주석이 빠짐없이 달린 시작용 템플릿은
[`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml)을
참고하세요.

### Omarchy

[Omarchy](https://omarchy.org)에서는 별도 설정 없이 siggy가 데스크톱 테마를
따라갑니다. 새로 설치하면 현재 사용 중인 테마를 그대로 가져오고, `omarchy theme set`으로
테마를 바꾸면 재시작하지 않아도 약 10초 안에 siggy의 색상도 바뀝니다. 특정 테마로
고정하고 싶다면 `/theme`에서 다른 테마를 선택하면 됩니다.

새로 만든 `config.toml`에 `theme = "Omarchy"`가 들어 있는 이유가 바로 이것입니다. 이 값은
고정된 색 구성표를 가리키는 것이 아니라 "데스크톱 테마를 따른다"는 뜻입니다. Omarchy가
설치되지 않은 컴퓨터에서는 같은 설정이 siggy의 기본 제공 Default 테마로 대체되므로,
(그다지 흥미롭지는 않더라도) 그곳에서도 아무런 문제가 없습니다.

10초 이내가 아니라 즉시 색상이 바뀌게 하려면 theme-set 훅을 선택적으로 설치할 수
있습니다.

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

이 과정은 전적으로 선택 사항입니다. siggy는 `~/.config/omarchy/`에 직접 아무것도 쓰지
않으며, 훅이 없어도 10초 간격의 백그라운드 폴링이 동기화를 유지합니다.

테마 제작자는 테마 디렉터리의 `colors.toml` 옆에 (siggy 자체 테마 형식으로 작성한)
`siggy.toml`을 함께 배포해 siggy가 자동으로 만들어 내는 색상을 재정의할 수 있습니다.

## 기능

- **메시징** -- 1:1 메시지와 그룹 메시지 송수신
- **첨부 파일** -- 이미지 미리보기를 halfblock 아트로 인라인 렌더링하고, 이미지가 아닌 첨부 파일은 `[attachment: filename]`으로 표시
- **클릭 가능한 링크** -- URL과 파일 경로를 OSC 8 하이퍼링크로 표시(Windows Terminal, iTerm2 등의 터미널에서 클릭 가능)
- **입력 중 표시** -- 누가 입력 중인지 연락처 이름으로 표시
- **메시지 동기화** -- 휴대폰에서 보낸 메시지도 TUI에 표시
- **영구 저장** -- WAL 모드를 사용하는 SQLite 메시지 저장소로, 재시작해도 대화와 읽음 표시가 유지
- **읽지 않은 메시지 추적** -- 사이드바에 읽지 않은 메시지 수를 표시하고, 채팅에 "새 메시지" 구분선 표시
- **알림** -- 새 메시지가 오면 터미널 벨 울림(1:1/그룹별 설정, 대화별 음소거 가능) 및 OS 수준 데스크톱 알림
- **연락처 이름 확인** -- Signal 주소록의 이름을 사용하고, 시작 시 그룹 목록을 자동으로 불러옴
- **메시지 반응** -- Normal 모드에서 `r`로 반응을 남기며, 이모지 선택기와 배지 표시(`👍 2 ❤️ 1`) 지원
- **답장 / 인용** -- 포커스된 메시지에서 `q`를 누르면 원문을 인용해 답장
- **메시지 수정** -- `e`를 눌러 내가 보낸 메시지를 수정
- **메시지 삭제** -- `d`를 눌러 로컬에서 삭제하거나 원격으로 삭제(내 메시지의 경우)
- **대화 삭제** -- `/delete`로 현재 대화를 로컬에서 삭제(대기 중인 메시지 요청은 거절됨)
- **메시지 검색** -- `/search <query>`로 검색하고 `n`/`N`으로 결과 사이를 이동
- **@멘션** -- 그룹 채팅에서 `@`를 입력하면 자동 완성으로 멤버를 멘션
- **메시지 선택** -- 스크롤할 때 포커스된 메시지를 강조 표시하고, `J`/`K`로 메시지 사이를 이동
- **읽음 확인** -- 보낸 메시지에 상태 기호 표시(전송 중 → 전송됨 → 전달됨 → 읽음 → 열람함)
- **사라지는 메시지** -- Signal의 사라지는 메시지 타이머를 따르며, `/disappearing`으로 대화별 설정 가능
- **그룹 관리** -- `/group`으로 그룹 생성, 멤버 추가/제거, 이름 변경, 나가기
- **메시지 요청** -- 모르는 발신자의 메시지를 수락하거나 삭제
- **차단 / 차단 해제** -- `/block`과 `/unblock`으로 연락처나 그룹을 차단 또는 차단 해제
- **마우스 지원** -- 사이드바의 대화 클릭, 메시지 스크롤, 클릭으로 커서 위치 지정
- **색상 테마** -- `/theme` 또는 `/settings`에서 테마 선택
- **설정 마법사** -- QR 코드 기기 연결을 포함한 첫 실행 안내
- **Vim 키 바인딩** -- 모달 편집(Normal/Insert)과 완전한 커서 이동 지원
- **명령어 자동 완성** -- 슬래시 명령어를 위한 Tab 자동 완성 팝업
- **설정 오버레이** -- 앱 안에서 알림, 사이드바, 인라인 이미지를 켜고 끔
- **반응형 레이아웃** -- 크기를 조절할 수 있는 사이드바로, 좁은 터미널(60열 미만)에서는 자동으로 숨겨짐
- **시크릿 모드** -- `--incognito`는 메모리 내 저장소만 사용하며, 종료 후에는 아무것도 남지 않음
- **데모 모드** -- signal-cli 없이 UI를 체험(`--demo`)
- **업데이트 확인** -- `/update` 또는 `/about`에서 `u`를 누르면 새 릴리스가 있는지와 업그레이드 명령어를 보여 줌. 누를 때 GitHub에 요청을 한 번 보낼 뿐 그 외의 통신은 없음. 설치 방식 감지는 로컬에서만 수행

## 명령어

| 명령어 | 별칭 | 설명 |
|---|---|---|
| `/join <name>` | `/j` | 연락처 이름, 번호 또는 그룹으로 대화 전환 |
| `/part` | `/p` | 현재 대화에서 나가기 |
| `/delete` | | 현재 대화 삭제(대기 중인 메시지 요청은 거절됨) |
| `/attach` | `/a` | 파일 탐색기를 열어 파일 첨부 |
| `/search <query>` | `/s` | 현재 대화(또는 모든 대화)에서 메시지 검색 |
| `/sidebar` | `/sb` | 사이드바 표시/숨기기 |
| `/bell [type]` | `/notify` | 알림 켜기/끄기(`direct`, `group` 또는 둘 다) |
| `/mute [duration]` | | 현재 대화 음소거/음소거 해제(예: `1h`, `8h`, `1d`, `1w`) |
| `/block` | | 현재 연락처 또는 그룹 차단 |
| `/unblock` | | 현재 연락처 또는 그룹 차단 해제 |
| `/disappearing <dur>` | `/dm` | 사라지는 메시지 타이머 설정(`off`, `30s`, `5m`, `1h`, `1d`, `1w`) |
| `/group` | `/g` | 그룹 관리 메뉴 열기 |
| `/theme` | `/t` | 테마 선택기 열기 |
| `/contacts` | `/c` | 동기화된 연락처 둘러보기 |
| `/settings` | | 설정 오버레이 열기 |
| `/lock` | | 세션 잠금 |
| `/lock-reset` | | 잠금 암호 문구 변경(현재 암호 문구 필요) |
| `/help` | `/h` | 도움말 오버레이 표시 |
| `/quit` | `/q` | siggy 종료 |

`/`를 입력하면 자동 완성 팝업이 열립니다. `Tab`으로 완성하고 방향키로 이동합니다.

새 연락처에 메시지를 보내려면 `/join +15551234567`(E.164 형식)을 입력합니다.

**잠금 암호 문구를 잊어버렸나요?** siggy를 종료(또는 프로세스를 강제 종료)한 뒤 `siggy --reset-lock`을 실행하세요. 저장된 암호 문구 해시를 삭제하고 삭제한 파일의 경로를 출력합니다. 다음에 `/lock`을 실행하면 새 암호 문구를 설정하게 됩니다.

## 키보드 단축키

이 앱은 **Insert**(기본값)와 **Normal** 두 가지 모드로 이루어진 vim 스타일 모달 편집을 사용합니다.

### 전역(두 모드 공통)

| 키 | 동작 |
|---|---|
| `Ctrl+C` | 작성 중인 글이 있으면 경고 후 지우고, 그다음 종료. 입력창이 비어 있으면 바로 종료 |
| `Tab` / `Shift+Tab` | 다음 / 이전 대화 |
| `PgUp` / `PgDn` | 메시지 스크롤(5줄) |
| `Ctrl+Left` / `Ctrl+Right` | 사이드바 크기 조절 |

### Normal 모드

`Esc`를 누르면 Normal 모드로 들어갑니다.

| 키 | 동작 |
|---|---|
| `j` / `k` | 아래 / 위로 1줄 스크롤 |
| `J` / `K` | 이전 / 다음 메시지로 이동 |
| `Ctrl+D` / `Ctrl+U` | 아래 / 위로 반 페이지 스크롤 |
| `g` / `G` | 맨 위 / 맨 아래로 스크롤 |
| `h` / `l` | 커서를 왼쪽 / 오른쪽으로 이동 |
| `w` / `b` | 다음 / 이전 단어로 이동 |
| `0` / `$` | 줄의 처음 / 끝 |
| `x` | 커서 위치의 문자 삭제 |
| `D` | 커서부터 끝까지 삭제 |
| `y` / `Y` | 메시지 본문 / 줄 전체 복사 |
| `r` | 포커스된 메시지에 반응 |
| `q` | 포커스된 메시지에 답장 / 인용 |
| `e` | 내가 보낸 메시지 수정 |
| `d` | 메시지 삭제(로컬 또는 원격) |
| `n` / `N` | 다음 / 이전 검색 결과로 이동 |
| `i` | Insert 모드로 전환 |
| `a` | Insert 모드로 전환(커서를 오른쪽으로 1칸) |
| `I` / `A` | 줄의 처음 / 끝에서 Insert 모드로 전환 |
| `o` | Insert 모드로 전환(입력 버퍼 비움) |
| `/` | `/`가 미리 입력된 상태로 Insert 모드로 전환 |

### Insert 모드(기본값)

| 키 | 동작 |
|---|---|
| `Esc` | Normal 모드로 전환 |
| `Enter` | 메시지 전송 / 명령어 실행 |
| `Shift+Enter` / `Alt+Enter` | 줄 바꿈 삽입(여러 줄 메시지용) |
| `Backspace` / `Delete` | 문자 삭제 |
| `Up` / `Down` | 입력 기록 불러오기 |
| `Left` / `Right` | 커서 이동 |
| `Home` / `End` | 줄의 처음 / 끝으로 이동 |

## 아키텍처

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

[Tokio](https://tokio.rs/) 비동기 런타임 위에서 [Ratatui](https://ratatui.rs/)와 [Crossterm](https://github.com/crossterm-rs/crossterm)으로 만들었습니다.

## 라이선스

[AGPL-3.0](../LICENSE)

siggy는 네이티브 Signal 엔진([#635](https://github.com/johnsideserf/siggy/issues/635))을
준비하면서 라이선스를 GPL-3.0에서 AGPL-3.0으로 변경했습니다. 이 엔진은 Whisperfish
프로젝트의 [presage](https://github.com/whisperfish/presage)와 Signal의 공식
[libsignal](https://github.com/signalapp/libsignal)을 기반으로 하며, 둘 다 AGPL-3.0
라이선스입니다.

siggy는 독립 프로젝트이며 Signal Messenger LLC 또는 Signal Foundation과 제휴 관계가
없고, 이들로부터 보증을 받지도 않았습니다.
