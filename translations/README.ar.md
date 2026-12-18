> This is the Arabic translation of the siggy README.
> Last updated against English commit: 632002f
> The [English version](../README.md) is authoritative. If this translation has drifted, trust the English.
> This translation is maintainer-provided and awaiting native-speaker review. Corrections welcome - see issue #353.

<p align="center">
  <img src="https://raw.githubusercontent.com/johnsideserf/siggy/master/siggy-banner.png" alt="siggy" width="600">
</p>

<p align="center">
  <a href="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml"><img src="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/johnsideserf/siggy/releases/latest"><img src="https://img.shields.io/github/v/release/johnsideserf/siggy" alt="الإصدار"></a>
  <a href="../LICENSE"><img src="https://img.shields.io/github/license/johnsideserf/siggy" alt="الرخصة: AGPL-3.0"></a>
  <a href="https://crates.io/crates/siggy"><img src="https://img.shields.io/crates/v/siggy" alt="crates.io"></a>
  <a href="https://johnsideserf.github.io/siggy/"><img src="https://img.shields.io/badge/docs-siggy-blue" alt="التوثيق"></a>
  <a href="https://ko-fi.com/johnsideserf"><img src="https://img.shields.io/badge/Ko--fi-Support%20siggy-ff5e5b?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://x.com/siggyapp"><img src="https://img.shields.io/badge/follow-@siggyapp-000000?logo=x&logoColor=white" alt="تابِع @siggyapp"></a>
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
  <b>العربية</b>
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
  <a href="../TRANSLATING.md">ساهِم في الترجمة</a>
</p>

عميلٌ لمراسلة Signal يعمل في الطرفية، بمظهر مستوحى من IRC. يعتمد على [signal-cli](https://github.com/AsamK/signal-cli) عبر JSON-RPC واجهةً خلفية للمراسلة.

![لقطة شاشة لـ siggy](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## التثبيت

### عبر Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### ملفات تنفيذية جاهزة

نزّل أحدث إصدار لمنصتك من صفحة [الإصدارات](https://github.com/johnsideserf/siggy/releases).

**على Linux / macOS** (أمر من سطر واحد):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**على Windows** (PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

يُنزّل كلا السكربتين أحدث ملف تنفيذي منشور، ويتحققان من وجود signal-cli.

### عبر crates.io

يتطلب Rust 1.90+.

```sh
cargo install siggy
```

### البناء من المصدر

أو انسخ المستودع وابنِه محليًا:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## المتطلبات المسبقة

- تثبيت [signal-cli](https://github.com/AsamK/signal-cli) وإتاحته عبر PATH (أو تحديد مساره في `signal_cli_path`)
- حساب Signal مرتبط كجهاز ثانوي (يتولّى معالج الإعداد ذلك)

## الاستخدام

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

عند التشغيل الأول، يرشدك معالج الإعداد خلال تحديد موقع signal-cli، وإدخال رقم هاتفك، وربط جهازك عبر رمز QR.

## الإعدادات

يُحمَّل ملف الإعدادات من:
- **على Linux/macOS:** `~/.config/siggy/config.toml`
- **على Windows:** `%APPDATA%\siggy\config.toml`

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

جميع الحقول اختيارية. القيمة الافتراضية لـ `signal_cli_path` هي `"signal-cli"` (يُعثر عليه عبر PATH)، والقيمة الافتراضية لـ `download_dir` هي `~/signal-downloads/`. على Windows، استخدم المسار الكامل إلى `signal-cli.bat` إن لم يكن ضمن PATH.

### عرض الصور داخل tmux

خارج tmux، يكتشف siggy تلقائيًا الطرفيات Kitty / iTerm2 / WezTerm / Ghostty ويعرض المرفقات صورًا حقيقية بدقة البكسل. أما داخل tmux فيلزم ضبط أمرين، لأن tmux يحجب الطرفية الخارجية عن siggy:

1. اطلب من tmux تمرير تسلسلات الهروب (escape sequences) غير المعروفة. يتطلب ذلك tmux 3.3+:

   ```
   set -g allow-passthrough on
   ```

   تستخدم الإصدارات الأقدم من tmux الأمر `set -g allow-passthrough all`.

2. أخبر siggy بالبروتوكول الذي تدعمه الطرفية الخارجية (فالاكتشاف التلقائي لا يرى سوى tmux):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

إذا لم يُضبط المتغير `SIGGY_IMAGE_PROTOCOL`، يعمل الاكتشاف التلقائي المعتاد (وهو صحيح خارج tmux، ويتراجع إلى halfblock داخله). أما Sixel فيمرّ عبر tmux 3.4+ مباشرةً ولا يحتاج إلى متغير البيئة.

للحصول على معاينات Sixel أكبر، أبقِ `image_mode = "native"` وارفع حدود خلايا الطرفية
في `config.toml`:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## السمات

افتح منتقي السمات بالأمر `/theme` (واختصاره `/t`) أو من `/settings` > Theme.
ضع ملف سمة مخصصًا بصيغة `*.toml` في مجلد السمات
(`~/.config/siggy/themes/` على Linux/macOS، و`%APPDATA%\siggy\themes\` على
Windows) وسيظهر في المنتقي؛ راجع
[`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml) للحصول على
نقطة انطلاق مشروحة بالتعليقات بالكامل.

### Omarchy

على [Omarchy](https://omarchy.org)، يتبع siggy سمة سطح المكتب تلقائيًا دون أي إعداد؛
فالتثبيت الجديد يعتمد السمة التي تستخدمها أيًّا كانت، وتبديل السمات بالأمر
`omarchy theme set` يعيد تلوين siggy خلال نحو 10 ثوانٍ دون إعادة تشغيل. وإن أردت
تثبيت سمة بعينها، فاختر أي سمة أخرى من `/theme`.

لهذا السبب يحتوي ملف `config.toml` الجديد على `theme = "Omarchy"`: فهذه القيمة لا تشير
إلى نظام ألوان ثابت، بل تعني «اتبع سمة سطح المكتب». وعلى جهاز لا يُثبَّت عليه Omarchy،
يعود الإعداد نفسه ببساطة إلى السمة الافتراضية المدمجة في siggy (Default)، لذا فالقيمة
غير ضارة هناك أيضًا (وإن لم تكن ذات فائدة تُذكر).

لإعادة التلوين فورًا بدلًا من الانتظار حتى 10 ثوانٍ، يمكنك اختياريًا تثبيت خطّاف
theme-set:

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

هذه الخطوة اختيارية تمامًا؛ فـ siggy لا يكتب أبدًا بنفسه داخل `~/.config/omarchy/`،
والفحص الدوري في الخلفية كل 10 ثوانٍ يُبقي كل شيء متزامنًا من دونها.

يمكن لمؤلفي السمات تجاوز الألوان التي يشتقّها siggy بإرفاق ملف `siggy.toml`
(بصيغة السمات الخاصة بـ siggy) إلى جانب `colors.toml` في مجلد السمة.

## الميزات

- **المراسلة** -- إرسال الرسائل الفردية والجماعية واستقبالها
- **المرفقات** -- تُعرض معاينات الصور داخل المحادثة برسومات halfblock؛ أما المرفقات الأخرى فتظهر بالشكل `[attachment: filename]`
- **روابط قابلة للنقر** -- عناوين URL ومسارات الملفات روابط تشعبية بتقنية OSC 8 (قابلة للنقر في طرفيات مثل Windows Terminal وiTerm2 وغيرها)
- **مؤشرات الكتابة** -- تُظهر من يكتب الآن مع عرض اسم جهة الاتصال
- **مزامنة الرسائل** -- تظهر الرسائل المرسلة من هاتفك في واجهة الطرفية (TUI)
- **الحفظ الدائم** -- تخزين الرسائل في SQLite بوضع WAL؛ وتبقى المحادثات وعلامات القراءة محفوظة بعد إعادة التشغيل
- **تتبّع غير المقروء** -- عدد الرسائل غير المقروءة في الشريط الجانبي، مع فاصل «رسائل جديدة» داخل المحادثة
- **الإشعارات** -- جرس الطرفية عند وصول رسائل جديدة (قابل للضبط للمحادثات الفردية والجماعية كلٍّ على حدة، مع إمكانية كتم كل محادثة) وإشعارات سطح المكتب على مستوى نظام التشغيل
- **التعرّف على جهات الاتصال** -- الأسماء مأخوذة من دفتر عناوين Signal لديك؛ وتُحمَّل المجموعات تلقائيًا عند بدء التشغيل
- **التفاعل مع الرسائل** -- تفاعل بالضغط على `r` في وضع Normal؛ مع منتقي رموز تعبيرية وعرض للتفاعلات على شكل شارات (`👍 2 ❤️ 1`)
- **الرد / الاقتباس** -- اضغط `q` على الرسالة المحددة للرد عليها مع اقتباس سياقها
- **تعديل الرسائل** -- اضغط `e` لتعديل رسائلك المرسلة
- **حذف الرسائل** -- اضغط `d` للحذف محليًا أو لدى الجميع (لرسائلك أنت)
- **حذف المحادثات** -- استخدم `/delete` لإزالة المحادثة الحالية محليًا (مع رفض طلبات المراسلة المعلّقة)
- **البحث في الرسائل** -- الأمر `/search <query>` مع `n`/`N` للتنقل بين النتائج
- **الإشارات (@)** -- اكتب `@` في المحادثات الجماعية للإشارة إلى الأعضاء مع إكمال تلقائي
- **تحديد الرسائل** -- إبراز الرسالة المحددة أثناء التمرير؛ و`J`/`K` للانتقال بين الرسائل
- **إيصالات القراءة** -- رموز حالة على الرسائل الصادرة (قيد الإرسال ← أُرسلت ← سُلِّمت ← قُرئت ← شوهدت)
- **الرسائل المختفية** -- يلتزم بمؤقتات اختفاء الرسائل في Signal؛ ويمكن ضبطها لكل محادثة عبر `/disappearing`
- **إدارة المجموعات** -- إنشاء المجموعات، وإضافة الأعضاء أو إزالتهم، وإعادة التسمية، والمغادرة عبر `/group`
- **طلبات المراسلة** -- قبول الرسائل الواردة من مرسلين غير معروفين أو حذفها
- **الحظر / إلغاء الحظر** -- حظر جهات الاتصال أو المجموعات بالأمرين `/block` و`/unblock`
- **دعم الفأرة** -- انقر على المحادثات في الشريط الجانبي، ومرّر الرسائل، وانقر لتحديد موضع المؤشر
- **سمات الألوان** -- سمات قابلة للاختيار عبر `/theme` أو `/settings`
- **معالج الإعداد** -- تهيئة عند التشغيل الأول مع ربط الجهاز عبر رمز QR
- **اختصارات Vim** -- تحرير بنظام الأوضاع (Normal/Insert) مع تحكم كامل في حركة المؤشر
- **إكمال الأوامر تلقائيًا** -- نافذة منبثقة للإكمال بمفتاح Tab لأوامر الشرطة المائلة
- **لوحة الإعدادات** -- تفعيل الإشعارات والشريط الجانبي والصور داخل المحادثة أو تعطيلها من داخل التطبيق
- **تخطيط متجاوب** -- شريط جانبي قابل لتغيير الحجم يختفي تلقائيًا في الطرفيات الضيقة (أقل من 60 عمودًا)
- **وضع التخفي** -- يستخدم `--incognito` التخزين في الذاكرة فقط؛ فلا يبقى شيء بعد الخروج
- **الوضع التجريبي** -- جرّب الواجهة دون signal-cli (`--demo`)
- **التحقق من التحديثات** -- يُظهر الأمر `/update` أو المفتاح `u` في `/about` ما إذا كان هناك إصدار أحدث، مع أمر الترقية. طلب واحد إلى GitHub عند الضغط، ولا شيء غير ذلك. أما اكتشاف طريقة التثبيت فيجري محليًا فقط

## الأوامر

| الأمر | الاختصار | الوصف |
|---|---|---|
| `/join <name>` | `/j` | الانتقال إلى محادثة باسم جهة الاتصال أو رقمها أو باسم المجموعة |
| `/part` | `/p` | مغادرة المحادثة الحالية |
| `/delete` | | حذف المحادثة الحالية (مع رفض طلبات المراسلة المعلّقة) |
| `/attach` | `/a` | فتح متصفح الملفات لإرفاق ملف |
| `/search <query>` | `/s` | البحث في رسائل المحادثة الحالية (أو كل المحادثات) |
| `/sidebar` | `/sb` | إظهار الشريط الجانبي أو إخفاؤه |
| `/bell [type]` | `/notify` | تفعيل الإشعارات أو تعطيلها (`direct` أو `group` أو كليهما) |
| `/mute [duration]` | | كتم المحادثة الحالية أو إلغاء كتمها (مثل `1h` و`8h` و`1d` و`1w`) |
| `/block` | | حظر جهة الاتصال أو المجموعة الحالية |
| `/unblock` | | إلغاء حظر جهة الاتصال أو المجموعة الحالية |
| `/disappearing <dur>` | `/dm` | ضبط مؤقت الرسائل المختفية (`off` و`30s` و`5m` و`1h` و`1d` و`1w`) |
| `/group` | `/g` | فتح قائمة إدارة المجموعة |
| `/theme` | `/t` | فتح منتقي السمات |
| `/contacts` | `/c` | تصفّح جهات الاتصال المتزامنة |
| `/settings` | | فتح لوحة الإعدادات |
| `/lock` | | قفل الجلسة |
| `/lock-reset` | | تغيير عبارة مرور القفل (تتطلب عبارة المرور الحالية) |
| `/help` | `/h` | عرض لوحة المساعدة |
| `/quit` | `/q` | الخروج من siggy |

اكتب `/` لفتح نافذة الإكمال التلقائي. استخدم `Tab` للإكمال، ومفاتيح الأسهم للتنقل.

لمراسلة جهة اتصال جديدة: `/join +15551234567` (بصيغة E.164).

**هل نسيت عبارة مرور القفل؟** أغلق siggy (أو أنهِ العملية) ثم شغّل `siggy --reset-lock`. يحذف هذا الأمر تجزئة (hash) عبارة المرور المخزّنة ويطبع مسار الملف الذي أزاله. وسيعيّن الأمر `/lock` التالي عبارة مرور جديدة.

## اختصارات لوحة المفاتيح

يستخدم التطبيق تحريرًا بنظام الأوضاع على طريقة vim، بوضعين: **Insert** (الافتراضي) و**Normal**.

### عامة (في كلا الوضعين)

| المفتاح | الإجراء |
|---|---|
| `Ctrl+C` | مع وجود مسودة: تحذير، ثم مسح، ثم خروج. إذا كان حقل الكتابة فارغًا فإنه يخرج مباشرة |
| `Tab` / `Shift+Tab` | المحادثة التالية / السابقة |
| `PgUp` / `PgDn` | تمرير الرسائل (5 أسطر) |
| `Ctrl+Left` / `Ctrl+Right` | تغيير حجم الشريط الجانبي |

### وضع Normal

اضغط `Esc` للدخول إلى وضع Normal.

| المفتاح | الإجراء |
|---|---|
| `j` / `k` | التمرير لأسفل / لأعلى سطرًا واحدًا |
| `J` / `K` | الانتقال إلى الرسالة السابقة / التالية |
| `Ctrl+D` / `Ctrl+U` | التمرير لأسفل / لأعلى نصف صفحة |
| `g` / `G` | التمرير إلى الأعلى / الأسفل |
| `h` / `l` | تحريك المؤشر يسارًا / يمينًا |
| `w` / `b` | كلمة للأمام / للخلف |
| `0` / `$` | بداية / نهاية السطر |
| `x` | حذف الحرف عند المؤشر |
| `D` | الحذف من المؤشر حتى النهاية |
| `y` / `Y` | نسخ نص الرسالة / السطر كاملًا |
| `r` | التفاعل مع الرسالة المحددة |
| `q` | الرد على الرسالة المحددة / اقتباسها |
| `e` | تعديل رسالتك المرسلة |
| `d` | حذف الرسالة (محليًا أو لدى الجميع) |
| `n` / `N` | الانتقال إلى نتيجة البحث التالية / السابقة |
| `i` | الدخول إلى وضع Insert |
| `a` | الدخول إلى وضع Insert (مع تحريك المؤشر خانة واحدة يمينًا) |
| `I` / `A` | الدخول إلى وضع Insert عند بداية / نهاية السطر |
| `o` | الدخول إلى وضع Insert (مع مسح المخزن المؤقت) |
| `/` | الدخول إلى وضع Insert مع كتابة `/` مسبقًا |

### وضع Insert (الافتراضي)

| المفتاح | الإجراء |
|---|---|
| `Esc` | التبديل إلى وضع Normal |
| `Enter` | إرسال الرسالة / تنفيذ الأمر |
| `Shift+Enter` / `Alt+Enter` | إدراج سطر جديد (للرسائل متعددة الأسطر) |
| `Backspace` / `Delete` | حذف الأحرف |
| `Up` / `Down` | استرجاع سجل الإدخال |
| `Left` / `Right` | تحريك المؤشر |
| `Home` / `End` | الانتقال إلى بداية / نهاية السطر |

## البنية المعمارية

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

مبني باستخدام [Ratatui](https://ratatui.rs/) و[Crossterm](https://github.com/crossterm-rs/crossterm) على بيئة التشغيل غير المتزامنة [Tokio](https://tokio.rs/).

## الرخصة

[AGPL-3.0](../LICENSE)

انتقل ترخيص siggy من GPL-3.0 إلى AGPL-3.0 استعدادًا لمحرك Signal الأصلي
([#635](https://github.com/johnsideserf/siggy/issues/635))، المبني على
[presage](https://github.com/whisperfish/presage) من مشروع Whisperfish وعلى مكتبة
Signal الرسمية [libsignal](https://github.com/signalapp/libsignal)، وكلتاهما مرخّصتان بـ AGPL-3.0.

يُعدّ siggy مشروعًا مستقلًا، ولا يرتبط بشركة Signal Messenger LLC ولا بمؤسسة
Signal Foundation، ولا يحظى بتأييد أيٍّ منهما.
