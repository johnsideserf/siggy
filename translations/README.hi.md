> This is the Hindi translation of the siggy README.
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
  <b>हिन्दी</b>
  &nbsp;|&nbsp;
  <a href="README.ja.md">日本語</a>
  &nbsp;|&nbsp;
  <a href="README.ko.md">한국어</a>
  &nbsp;|&nbsp;
  <a href="README.zh-CN.md">简体中文</a>
  &nbsp;|&nbsp;
  <a href="README.zh-TW.md">繁體中文</a>
  &nbsp;|&nbsp;
  <a href="../TRANSLATING.md">अनुवाद में योगदान दें</a>
</p>

IRC जैसे अंदाज़ वाला, टर्मिनल पर चलने वाला Signal messenger client। मैसेजिंग backend के लिए यह JSON-RPC के ज़रिए [signal-cli](https://github.com/AsamK/signal-cli) का इस्तेमाल करता है।

![siggy का स्क्रीनशॉट](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## इंस्टॉल करें

### Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### पहले से बनी binaries

अपने प्लैटफ़ॉर्म के लिए नवीनतम release [Releases](https://github.com/johnsideserf/siggy/releases) से डाउनलोड करें।

**Linux / macOS** (एक लाइन में):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows** (PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

दोनों scripts नवीनतम release की binary डाउनलोड करती हैं और जाँचती हैं कि signal-cli मौजूद है या नहीं।

### crates.io से

Rust 1.90+ ज़रूरी है।

```sh
cargo install siggy
```

### source से build करें

या फिर repository को clone करके लोकल रूप से build करें:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## ज़रूरी चीज़ें

- [signal-cli](https://github.com/AsamK/signal-cli) इंस्टॉल हो और PATH पर उपलब्ध हो (या `signal_cli_path` के ज़रिए कॉन्फ़िगर किया गया हो)
- एक Signal अकाउंट, जो secondary device के रूप में लिंक हो (setup wizard यह काम कर देता है)

## इस्तेमाल

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

पहली बार चलाने पर setup wizard आपको signal-cli ढूँढने, अपना फ़ोन नंबर डालने और QR code से अपना device लिंक करने के सभी चरणों में मदद करता है।

## कॉन्फ़िगरेशन

कॉन्फ़िगरेशन यहाँ से लोड होता है:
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

सभी fields वैकल्पिक हैं। `signal_cli_path` का डिफ़ॉल्ट मान `"signal-cli"` है (जो PATH में खोजा जाता है), और `download_dir` का डिफ़ॉल्ट `~/signal-downloads/` है। Windows पर, अगर `signal-cli.bat` आपके PATH में नहीं है, तो उसका पूरा path दें।

### tmux के अंदर inline images

tmux के बाहर siggy अपने-आप Kitty / iTerm2 / WezTerm / Ghostty को पहचान लेता है और attachments को असली pixel images के रूप में दिखाता है। tmux के अंदर दो चीज़ें सेट करनी पड़ती हैं, क्योंकि tmux बाहरी टर्मिनल को siggy से छिपा देता है:

1. tmux को अनजान escape sequences आगे भेजने के लिए कहें। इसके लिए tmux 3.3+ चाहिए:

   ```
   set -g allow-passthrough on
   ```

   पुराने tmux में `set -g allow-passthrough all` इस्तेमाल होता है।

2. siggy को बताएँ कि बाहरी टर्मिनल कौन-सा protocol इस्तेमाल करता है (auto-detection को सिर्फ़ tmux दिखता है):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

अगर `SIGGY_IMAGE_PROTOCOL` सेट नहीं है, तो मौजूदा auto-detection चलता है (tmux के बाहर सही काम करता है, उसके अंदर halfblock पर लौट आता है)। Sixel, tmux 3.4+ में अपने-आप पास हो जाता है और उसे इस env var की ज़रूरत नहीं होती।

बड़े Sixel previews के लिए `image_mode = "native"` रहने दें और `config.toml` में
terminal-cell की सीमाएँ बढ़ाएँ:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## थीम

theme picker को `/theme` (alias `/t`) से या `/settings` > Theme से खोलें।
अपनी custom `*.toml` theme file को themes directory में डाल दें
(Linux/macOS पर `~/.config/siggy/themes/`, Windows पर
`%APPDATA%\siggy\themes\`), और वह picker में दिखने लगेगी; शुरुआत के लिए
पूरी तरह comments वाली [`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml)
फ़ाइल देखें।

### Omarchy

[Omarchy](https://omarchy.org) पर siggy बिना किसी सेटिंग के आपके desktop की थीम
अपना लेता है -- नया इंस्टॉल वही थीम ले लेता है जो आप चला रहे हैं, और
`omarchy theme set` से थीम बदलने पर siggy लगभग 10 सेकंड के अंदर, बिना restart
किए, नए रंगों में ढल जाता है। अगर आप कोई और थीम स्थायी रूप से रखना चाहते हैं, तो उसे `/theme` से चुन लें।

इसीलिए नई `config.toml` में `theme = "Omarchy"` होता है: यह किसी तय color scheme
का नाम नहीं है, बल्कि इसका मतलब है "desktop की थीम के साथ चलो।" जिस मशीन पर
Omarchy इंस्टॉल नहीं है, वहाँ यही सेटिंग बस siggy की built-in Default थीम पर
लौट आती है, इसलिए वहाँ भी इस मान से कोई नुकसान नहीं (भले ही कोई ख़ास फ़ायदा
भी न हो)।

10 सेकंड के अंदर की बजाय तुरंत रंग बदलने के लिए, चाहें तो theme-set hook
इंस्टॉल कर सकते हैं:

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

यह पूरी तरह वैकल्पिक है -- siggy ख़ुद कभी `~/.config/omarchy/` में कुछ नहीं
लिखता, और इसके बिना भी 10 सेकंड वाला background poll सब कुछ sync में रखता है।

थीम बनाने वाले, थीम directory में `colors.toml` के साथ एक `siggy.toml`
(siggy के अपने theme format में) रखकर siggy के derived रंगों को override कर सकते हैं।

## सुविधाएँ

- **मैसेजिंग** -- 1:1 और ग्रुप मैसेज भेजें और पाएँ
- **Attachments** -- image previews चैट में ही halfblock art के रूप में दिखते हैं; बाकी attachments `[attachment: filename]` के रूप में दिखते हैं
- **क्लिक करने लायक लिंक** -- URLs और file paths OSC 8 hyperlinks होते हैं (Windows Terminal, iTerm2 जैसे टर्मिनलों में क्लिक किए जा सकते हैं)
- **Typing indicators** -- दिखाता है कि कौन टाइप कर रहा है, contact के नाम के साथ
- **मैसेज sync** -- आपके फ़ोन से भेजे गए मैसेज TUI में भी दिखते हैं
- **Persistence** -- WAL mode के साथ SQLite में मैसेज स्टोरेज; बातचीत और read markers restart के बाद भी बने रहते हैं
- **Unread tracking** -- sidebar में unread की गिनती, और चैट में "new messages" separator
- **Notifications** -- नए मैसेज पर terminal bell (direct/group के लिए अलग-अलग सेट करें, हर चैट को अलग से mute करें) और OS-level desktop notifications
- **Contact resolution** -- नाम आपकी Signal address book से आते हैं; startup पर ग्रुप अपने-आप लोड हो जाते हैं
- **मैसेज reactions** -- Normal mode में `r` दबाकर react करें; badge display के साथ emoji picker (`👍 2 ❤️ 1`)
- **Reply / quote** -- चुने हुए (focused) मैसेज पर `q` दबाकर quote के साथ जवाब दें
- **मैसेज edit करें** -- अपने भेजे हुए मैसेज edit करने के लिए `e` दबाएँ
- **मैसेज delete करें** -- `d` दबाकर लोकल रूप से या remote रूप से delete करें (अपने मैसेज के लिए)
- **बातचीत delete करें** -- `/delete` से मौजूदा बातचीत को लोकल रूप से हटाएँ (pending message requests को अस्वीकार कर देता है)
- **मैसेज search** -- `/search <query>`, और नतीजों के बीच जाने के लिए `n`/`N`
- **@mentions** -- ग्रुप चैट में `@` टाइप करके autocomplete के साथ सदस्यों को mention करें
- **मैसेज selection** -- scroll करते समय focused मैसेज highlight होता है; मैसेजों के बीच जाने के लिए `J`/`K`
- **Read receipts** -- भेजे गए मैसेजों पर status symbols (Sending → Sent → Delivered → Read → Viewed)
- **Disappearing messages** -- Signal के disappearing message timers का पालन करता है; हर बातचीत के लिए `/disappearing` से सेट करें
- **ग्रुप मैनेजमेंट** -- `/group` से ग्रुप बनाएँ, सदस्य जोड़ें/हटाएँ, नाम बदलें, ग्रुप छोड़ें
- **Message requests** -- अनजान भेजने वालों के मैसेज स्वीकार करें या delete करें
- **Block / unblock** -- `/block` और `/unblock` से contacts या ग्रुप block करें
- **माउस सपोर्ट** -- sidebar में बातचीत पर क्लिक करें, मैसेज scroll करें, क्लिक करके cursor रखें
- **Color themes** -- `/theme` या `/settings` से थीम चुनें
- **Setup wizard** -- पहली बार चलाने पर QR code से device लिंक करने वाली onboarding
- **Vim keybindings** -- पूरे cursor movement के साथ modal editing (Normal/Insert)
- **Command autocomplete** -- slash commands के लिए Tab-completion popup
- **Settings overlay** -- app के अंदर से ही notifications, sidebar और inline images को चालू/बंद करें
- **Responsive layout** -- आकार बदलने लायक sidebar, जो पतले टर्मिनलों (<60 columns) पर अपने-आप छिप जाता है
- **Incognito mode** -- `--incognito` सिर्फ़ memory में स्टोर करता है; बाहर निकलने के बाद कुछ भी नहीं बचता
- **Demo mode** -- signal-cli के बिना UI आज़माएँ (`--demo`)
- **Update check** -- `/update` या `/about` में `u` दबाने पर दिखता है कि कोई नया release उपलब्ध है या नहीं, और upgrade का command भी। इसे दबाने पर GitHub को सिर्फ़ एक request जाती है, और कुछ नहीं। इंस्टॉलेशन की पहचान पूरी तरह लोकल होती है

## कमांड्स

| Command | Alias | विवरण |
|---|---|---|
| `/join <name>` | `/j` | contact के नाम, नंबर या ग्रुप से किसी बातचीत पर जाएँ |
| `/part` | `/p` | मौजूदा बातचीत से बाहर निकलें |
| `/delete` | | मौजूदा बातचीत delete करें (pending message requests को अस्वीकार कर देता है) |
| `/attach` | `/a` | फ़ाइल attach करने के लिए file browser खोलें |
| `/search <query>` | `/s` | मौजूदा (या सभी) बातचीत में मैसेज खोजें |
| `/sidebar` | `/sb` | sidebar दिखाएँ/छिपाएँ |
| `/bell [type]` | `/notify` | notifications चालू/बंद करें (`direct`, `group`, या दोनों) |
| `/mute [duration]` | | मौजूदा बातचीत को mute/unmute करें (जैसे `1h`, `8h`, `1d`, `1w`) |
| `/block` | | मौजूदा contact या ग्रुप को block करें |
| `/unblock` | | मौजूदा contact या ग्रुप को unblock करें |
| `/disappearing <dur>` | `/dm` | disappearing message timer सेट करें (`off`, `30s`, `5m`, `1h`, `1d`, `1w`) |
| `/group` | `/g` | ग्रुप मैनेजमेंट मेनू खोलें |
| `/theme` | `/t` | theme picker खोलें |
| `/contacts` | `/c` | sync किए गए contacts देखें |
| `/settings` | | settings overlay खोलें |
| `/lock` | | session को lock करें |
| `/lock-reset` | | lock passphrase बदलें (मौजूदा passphrase ज़रूरी है) |
| `/help` | `/h` | help overlay दिखाएँ |
| `/quit` | `/q` | siggy से बाहर निकलें |

autocomplete popup खोलने के लिए `/` टाइप करें। पूरा करने के लिए `Tab`, और आगे-पीछे जाने के लिए arrow keys इस्तेमाल करें।

किसी नए contact को मैसेज भेजने के लिए: `/join +15551234567` (E.164 format)।

**lock passphrase भूल गए?** siggy बंद करें (या process को kill करें) और `siggy --reset-lock` चलाएँ। यह स्टोर किया गया passphrase hash delete कर देता है और हटाए गए path को print करता है। अगला `/lock` नया passphrase सेट करेगा।

## कीबोर्ड शॉर्टकट

यह app vim जैसी modal editing इस्तेमाल करता है, जिसमें दो modes हैं: **Insert** (डिफ़ॉल्ट) और **Normal**।

### ग्लोबल (दोनों मोड में)

| Key | काम |
|---|---|
| `Ctrl+C` | draft होने पर: पहले चेतावनी, फिर draft साफ़, फिर बाहर निकलना। composer खाली हो तो सीधे बाहर निकलता है |
| `Tab` / `Shift+Tab` | अगली / पिछली बातचीत |
| `PgUp` / `PgDn` | मैसेज scroll करें (5 lines) |
| `Ctrl+Left` / `Ctrl+Right` | sidebar का आकार बदलें |

### Normal मोड

Normal mode में जाने के लिए `Esc` दबाएँ।

| Key | काम |
|---|---|
| `j` / `k` | 1 line नीचे / ऊपर scroll करें |
| `J` / `K` | पिछले / अगले मैसेज पर जाएँ |
| `Ctrl+D` / `Ctrl+U` | आधा पेज नीचे / ऊपर scroll करें |
| `g` / `G` | सबसे ऊपर / सबसे नीचे scroll करें |
| `h` / `l` | cursor बाएँ / दाएँ ले जाएँ |
| `w` / `b` | एक शब्द आगे / पीछे |
| `0` / `$` | line की शुरुआत / अंत |
| `x` | cursor वाला अक्षर delete करें |
| `D` | cursor से अंत तक delete करें |
| `y` / `Y` | मैसेज का text / पूरी line copy करें |
| `r` | focused मैसेज पर react करें |
| `q` | focused मैसेज का reply / quote करें |
| `e` | अपना भेजा हुआ मैसेज edit करें |
| `d` | मैसेज delete करें (लोकल या remote) |
| `n` / `N` | अगले / पिछले search नतीजे पर जाएँ |
| `i` | Insert mode में जाएँ |
| `a` | Insert mode में जाएँ (cursor 1 दाएँ) |
| `I` / `A` | line की शुरुआत / अंत पर Insert mode में जाएँ |
| `o` | Insert mode में जाएँ (buffer साफ़ करके) |
| `/` | पहले से टाइप किए `/` के साथ Insert mode में जाएँ |

### Insert मोड (डिफ़ॉल्ट)

| Key | काम |
|---|---|
| `Esc` | Normal mode पर जाएँ |
| `Enter` | मैसेज भेजें / command चलाएँ |
| `Shift+Enter` / `Alt+Enter` | नई line डालें (कई lines वाले मैसेज के लिए) |
| `Backspace` / `Delete` | अक्षर delete करें |
| `Up` / `Down` | पिछला input history से वापस लाएँ |
| `Left` / `Right` | cursor ले जाएँ |
| `Home` / `End` | line की शुरुआत / अंत पर जाएँ |

## आर्किटेक्चर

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

[Tokio](https://tokio.rs/) async runtime पर [Ratatui](https://ratatui.rs/) + [Crossterm](https://github.com/crossterm-rs/crossterm) से बना है।

## लाइसेंस

[AGPL-3.0](../LICENSE)

native Signal engine ([#635](https://github.com/johnsideserf/siggy/issues/635)) की
तैयारी में siggy का लाइसेंस GPL-3.0 से बदलकर AGPL-3.0 कर दिया गया है। यह engine
Whisperfish प्रोजेक्ट के [presage](https://github.com/whisperfish/presage) और
Signal की आधिकारिक [libsignal](https://github.com/signalapp/libsignal) पर आधारित है,
और ये दोनों AGPL-3.0 के तहत हैं।

siggy एक स्वतंत्र प्रोजेक्ट है और Signal Messenger LLC या Signal Foundation से
इसका कोई संबंध नहीं है, न ही उनके द्वारा इसका समर्थन किया गया है।
