> This is the Persian translation of the siggy README.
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
  <b>فارسی</b>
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
  <a href="../TRANSLATING.md">مشارکت در ترجمه</a>
</p>

یک کلاینت پیام‌رسان Signal برای ترمینال، با حال‌وهوای IRC. این برنامه برای بخش پشتیبان (backend) پیام‌رسانی، از طریق JSON-RPC روی [signal-cli](https://github.com/AsamK/signal-cli) کار می‌کند.

![نمایی از siggy](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## نصب

### نصب با Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### فایل‌های اجرایی آماده

آخرین نسخهٔ منتشرشده برای پلتفرم خود را از [صفحهٔ Releases](https://github.com/johnsideserf/siggy/releases) دانلود کنید.

**در Linux / macOS** (با یک دستور):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**در Windows** (با PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

هر دو اسکریپت آخرین فایل اجرایی منتشرشده را دانلود می‌کنند و وجود signal-cli را بررسی می‌کنند.

### نصب از crates.io

نیازمند Rust 1.90+ است.

```sh
cargo install siggy
```

### ساخت از کد منبع

یا مخزن را کلون کنید و به‌صورت محلی بسازید:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## پیش‌نیازها

- نصب بودن [signal-cli](https://github.com/AsamK/signal-cli) و در دسترس بودن آن در PATH (یا تعیین مسیرش با `signal_cli_path`)
- یک حساب Signal که به‌عنوان دستگاه ثانویه پیوند داده شده باشد (دستیار راه‌اندازی این کار را انجام می‌دهد)

## استفاده

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

در نخستین اجرا، دستیار راه‌اندازی شما را در پیدا کردن signal-cli، وارد کردن شمارهٔ تلفن و پیوند دادن دستگاه با کد QR راهنمایی می‌کند.

## پیکربندی

پیکربندی از این مسیرها خوانده می‌شود:
- **در Linux/macOS:** `~/.config/siggy/config.toml`
- **در Windows:** `%APPDATA%\siggy\config.toml`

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

همهٔ فیلدها اختیاری‌اند. مقدار پیش‌فرض `signal_cli_path` برابر `"signal-cli"` است (که از طریق PATH پیدا می‌شود) و مقدار پیش‌فرض `download_dir` برابر `~/signal-downloads/` است. در Windows، اگر `signal-cli.bat` در PATH نیست، مسیر کامل آن را وارد کنید.

### تصاویر درون‌خطی در tmux

بیرون از tmux، siggy به‌طور خودکار Kitty / iTerm2 / WezTerm / Ghostty را تشخیص می‌دهد و پیوست‌ها را به‌صورت تصاویر پیکسلی بومی نمایش می‌دهد. درون tmux باید دو چیز را تنظیم کنید، چون tmux ترمینال بیرونی را از دید siggy پنهان می‌کند:

1. به tmux بگویید دنباله‌های گریز (escape sequence) ناشناخته را عبور دهد. نیازمند tmux 3.3+ است:

   ```
   set -g allow-passthrough on
   ```

   در نسخه‌های قدیمی‌تر tmux از `set -g allow-passthrough all` استفاده کنید.

2. به siggy بگویید ترمینال بیرونی از کدام پروتکل پشتیبانی می‌کند (تشخیص خودکار فقط tmux را می‌بیند):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

اگر `SIGGY_IMAGE_PROTOCOL` تنظیم نشده باشد، همان تشخیص خودکار همیشگی اجرا می‌شود (که بیرون از tmux درست کار می‌کند و درون آن به halfblock برمی‌گردد). Sixel از tmux 3.4 به بعد به‌طور بومی از tmux عبور می‌کند و به این متغیر محیطی نیازی ندارد.

برای پیش‌نمایش‌های بزرگ‌تر با Sixel، مقدار `image_mode = "native"` را نگه دارید و سقف اندازه (بر حسب خانه‌های ترمینال) را در `config.toml` بالا ببرید:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## تم‌ها

انتخابگر تم را با `/theme` (نام مستعار `/t`) یا از مسیر `/settings` > Theme باز کنید.
یک فایل تم سفارشی `*.toml` را در پوشهٔ تم‌های خود بگذارید
(`~/.config/siggy/themes/` در Linux/macOS و `%APPDATA%\siggy\themes\` در
Windows) تا در انتخابگر ظاهر شود. برای یک نقطهٔ شروع با توضیحات کامل،
[`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml) را
ببینید.

### Omarchy

در [Omarchy](https://omarchy.org)، siggy بدون هیچ تنظیمی از تم دسکتاپ شما پیروی
می‌کند -- نصب تازه هر تمی را که در حال استفاده است برمی‌دارد، و تغییر تم با
`omarchy theme set` ظرف حدود ۱۰ ثانیه و بدون نیاز به راه‌اندازی مجدد، رنگ‌های
siggy را به‌روز می‌کند. اگر می‌خواهید تم ثابت بماند، هر تم دیگری را از `/theme`
انتخاب کنید.

به همین دلیل است که یک `config.toml` تازه شامل `theme = "Omarchy"` است: این
مقدار نام یک طرح رنگی ثابت نیست، بلکه یعنی «از تم دسکتاپ پیروی کن». روی سیستمی
که Omarchy روی آن نصب نیست، همین تنظیم صرفاً به تم پیش‌فرض داخلی siggy
(Default) برمی‌گردد، پس آنجا هم بی‌ضرر است (هرچند چندان جالب هم نیست).

برای به‌روز شدن فوری رنگ‌ها به‌جای حداکثر ۱۰ ثانیه، می‌توانید به‌دلخواه هوک
theme-set را نصب کنید:

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

این کار کاملاً اختیاری است -- siggy خودش هرگز چیزی در `~/.config/omarchy/`
نمی‌نویسد و بررسی دوره‌ای ۱۰ ثانیه‌ای در پس‌زمینه، بدون آن هم همه‌چیز را هماهنگ
نگه می‌دارد.

سازندگان تم می‌توانند رنگ‌هایی را که siggy خودش استخراج می‌کند بازنویسی کنند؛
کافی است یک فایل `siggy.toml` (در قالب تم خود siggy) را کنار `colors.toml` در
پوشهٔ تم قرار دهند.

## امکانات

- **پیام‌رسانی** -- ارسال و دریافت پیام‌های دونفره و گروهی
- **پیوست‌ها** -- پیش‌نمایش درون‌خطی تصاویر با گرافیک halfblock؛ پیوست‌های غیرتصویری به شکل `[attachment: filename]` نمایش داده می‌شوند
- **پیوندهای قابل کلیک** -- نشانی‌های وب و مسیرهای فایل به‌صورت پیوندهای OSC 8 درمی‌آیند (در ترمینال‌هایی مانند Windows Terminal، iTerm2 و غیره قابل کلیک‌اند)
- **نشانگر در حال تایپ** -- نشان می‌دهد چه کسی در حال تایپ است، همراه با نام مخاطب
- **همگام‌سازی پیام‌ها** -- پیام‌هایی که از تلفن خود می‌فرستید در TUI هم نمایش داده می‌شوند
- **ماندگاری داده‌ها** -- ذخیره‌سازی پیام‌ها در SQLite با حالت WAL؛ گفتگوها و نشانگرهای خوانده‌شدن پس از راه‌اندازی مجدد حفظ می‌شوند
- **پیگیری پیام‌های خوانده‌نشده** -- شمار پیام‌های خوانده‌نشده در نوار کناری، همراه با جداکنندهٔ «پیام‌های جدید» در گفتگو
- **اعلان‌ها** -- زنگ ترمینال هنگام دریافت پیام جدید (قابل تنظیم جداگانه برای گفتگوهای دونفره و گروهی، با امکان بی‌صدا کردن هر گفتگو) و اعلان‌های دسکتاپ در سطح سیستم‌عامل
- **شناسایی مخاطبان** -- نام‌ها از دفترچهٔ نشانی Signal شما خوانده می‌شوند؛ گروه‌ها هنگام شروع برنامه خودکار بارگذاری می‌شوند
- **واکنش به پیام‌ها** -- با کلید `r` در حالت Normal واکنش نشان دهید؛ انتخابگر ایموجی با نمایش شمارنده (`👍 2 ❤️ 1`)
- **پاسخ / نقل‌قول** -- روی پیام انتخاب‌شده `q` را بزنید تا با نقل‌قول از آن پاسخ دهید
- **ویرایش پیام‌ها** -- با `e` پیام‌هایی را که خودتان فرستاده‌اید ویرایش کنید
- **حذف پیام‌ها** -- با `d` پیام را به‌صورت محلی یا (برای پیام‌های خودتان) برای همه حذف کنید
- **حذف گفتگوها** -- با `/delete` گفتگوی فعلی را به‌صورت محلی حذف کنید (درخواست‌های پیامِ در انتظار رد می‌شوند)
- **جستجوی پیام‌ها** -- با `/search <query>` جستجو کنید و با `n`/`N` بین نتایج جابه‌جا شوید
- **اشاره با @** -- در گفتگوهای گروهی `@` را تایپ کنید تا با تکمیل خودکار به اعضا اشاره کنید
- **انتخاب پیام** -- هنگام پیمایش، پیام انتخاب‌شده برجسته می‌شود؛ با `J`/`K` بین پیام‌ها بپرید
- **رسید خواندن** -- نمادهای وضعیت روی پیام‌های ارسالی (در حال ارسال ← ارسال‌شده ← تحویل‌شده ← خوانده‌شده ← دیده‌شده)
- **پیام‌های ناپدیدشونده** -- زمان‌سنج پیام‌های ناپدیدشوندهٔ Signal رعایت می‌شود؛ برای هر گفتگو می‌توانید آن را با `/disappearing` تنظیم کنید
- **مدیریت گروه** -- ساختن گروه، افزودن و حذف اعضا، تغییر نام و ترک گروه با `/group`
- **درخواست‌های پیام** -- پیام‌های فرستندگان ناشناس را بپذیرید یا حذف کنید
- **مسدود کردن / رفع مسدودیت** -- مخاطبان یا گروه‌ها را با `/block` و `/unblock` مسدود کنید یا از مسدودی درآورید
- **پشتیبانی از ماوس** -- کلیک روی گفتگوهای نوار کناری، پیمایش پیام‌ها، کلیک برای جابه‌جا کردن مکان‌نما
- **تم‌های رنگی** -- تم‌های قابل انتخاب از طریق `/theme` یا `/settings`
- **دستیار راه‌اندازی** -- راه‌اندازی اولیه در نخستین اجرا، با پیوند دادن دستگاه از طریق کد QR
- **کلیدهای میانبر به سبک Vim** -- ویرایش دوحالته (Normal/Insert) با امکانات کامل جابه‌جایی مکان‌نما
- **تکمیل خودکار فرمان‌ها** -- پنجرهٔ بازشو برای تکمیل فرمان‌های اسلش‌دار با Tab
- **پنل تنظیمات** -- روشن و خاموش کردن اعلان‌ها، نوار کناری و تصاویر درون‌خطی از داخل برنامه
- **چیدمان واکنش‌گرا** -- نوار کناری با اندازهٔ قابل تغییر که در ترمینال‌های باریک (کمتر از ۶۰ ستون) خودبه‌خود پنهان می‌شود
- **حالت ناشناس** -- با `--incognito` پیام‌ها فقط در حافظه نگه داشته می‌شوند؛ پس از خروج چیزی باقی نمی‌ماند
- **حالت نمایشی** -- رابط کاربری را بدون signal-cli امتحان کنید (`--demo`)
- **بررسی به‌روزرسانی** -- `/update` یا کلید `u` در `/about` نشان می‌دهد که نسخهٔ جدیدتری منتشر شده یا نه، و فرمان ارتقا را نمایش می‌دهد. فقط وقتی آن را بزنید یک درخواست به GitHub فرستاده می‌شود و نه چیز دیگری. تشخیص روش نصب کاملاً محلی انجام می‌شود

## فرمان‌ها

| فرمان | نام مستعار | توضیح |
|---|---|---|
| `/join <name>` | `/j` | رفتن به یک گفتگو با نام مخاطب، شماره یا گروه |
| `/part` | `/p` | خروج از گفتگوی فعلی |
| `/delete` | | حذف گفتگوی فعلی (درخواست‌های پیامِ در انتظار رد می‌شوند) |
| `/attach` | `/a` | باز کردن مرورگر فایل برای پیوست کردن فایل |
| `/search <query>` | `/s` | جستجوی پیام‌ها در گفتگوی فعلی (یا همهٔ گفتگوها) |
| `/sidebar` | `/sb` | نمایش یا پنهان کردن نوار کناری |
| `/bell [type]` | `/notify` | روشن و خاموش کردن اعلان‌ها (`direct`، `group` یا هر دو) |
| `/mute [duration]` | | بی‌صدا کردن یا برگرداندن صدای گفتگوی فعلی (مثلاً `1h`، `8h`، `1d`، `1w`) |
| `/block` | | مسدود کردن مخاطب یا گروه فعلی |
| `/unblock` | | رفع مسدودیت مخاطب یا گروه فعلی |
| `/disappearing <dur>` | `/dm` | تنظیم زمان‌سنج پیام‌های ناپدیدشونده (`off`، `30s`، `5m`، `1h`، `1d`، `1w`) |
| `/group` | `/g` | باز کردن منوی مدیریت گروه |
| `/theme` | `/t` | باز کردن انتخابگر تم |
| `/contacts` | `/c` | مرور مخاطبان همگام‌شده |
| `/settings` | | باز کردن پنل تنظیمات |
| `/lock` | | قفل کردن نشست |
| `/lock-reset` | | تغییر عبارت عبور قفل (عبارت عبور فعلی لازم است) |
| `/help` | `/h` | نمایش پنل راهنما |
| `/quit` | `/q` | خروج از siggy |

برای باز کردن پنجرهٔ تکمیل خودکار، `/` را تایپ کنید. با `Tab` تکمیل کنید و با کلیدهای جهت‌نما بین گزینه‌ها جابه‌جا شوید.

برای پیام دادن به یک مخاطب جدید: `/join +15551234567` (در قالب E.164).

**عبارت عبور قفل را فراموش کرده‌اید؟** از siggy خارج شوید (یا فرایندش را ببندید) و `siggy --reset-lock` را اجرا کنید. این فرمان هش ذخیره‌شدهٔ عبارت عبور را پاک می‌کند و مسیر فایل حذف‌شده را چاپ می‌کند. دفعهٔ بعد که `/lock` را بزنید، عبارت عبور تازه‌ای تعیین می‌کنید.

## کلیدهای میانبر

برنامه از ویرایش دوحالته به سبک vim استفاده می‌کند: **Insert** (پیش‌فرض) و **Normal**.

### سراسری (در هر دو حالت)

| کلید | عملکرد |
|---|---|
| `Ctrl+C` | اگر پیش‌نویسی در کار باشد: اول هشدار، بعد پاک کردن، بعد خروج. اگر کادر نوشتن خالی باشد، خارج می‌شود |
| `Tab` / `Shift+Tab` | گفتگوی بعدی / قبلی |
| `PgUp` / `PgDn` | پیمایش پیام‌ها (۵ خط) |
| `Ctrl+Left` / `Ctrl+Right` | تغییر اندازهٔ نوار کناری |

### حالت Normal

برای ورود به حالت Normal، `Esc` را بزنید.

| کلید | عملکرد |
|---|---|
| `j` / `k` | پیمایش یک خط به پایین / بالا |
| `J` / `K` | پرش به پیام قبلی / بعدی |
| `Ctrl+D` / `Ctrl+U` | پیمایش نیم صفحه به پایین / بالا |
| `g` / `G` | رفتن به ابتدا / انتها |
| `h` / `l` | جابه‌جایی مکان‌نما به چپ / راست |
| `w` / `b` | یک کلمه به جلو / عقب |
| `0` / `$` | ابتدا / انتهای خط |
| `x` | حذف نویسهٔ زیر مکان‌نما |
| `D` | حذف از مکان‌نما تا انتها |
| `y` / `Y` | کپی متن پیام / کل خط |
| `r` | واکنش به پیام انتخاب‌شده |
| `q` | پاسخ / نقل‌قول از پیام انتخاب‌شده |
| `e` | ویرایش پیامی که خودتان فرستاده‌اید |
| `d` | حذف پیام (محلی یا برای همه) |
| `n` / `N` | پرش به نتیجهٔ بعدی / قبلی جستجو |
| `i` | ورود به حالت Insert |
| `a` | ورود به حالت Insert (مکان‌نما یک خانه به راست) |
| `I` / `A` | ورود به حالت Insert در ابتدا / انتهای خط |
| `o` | ورود به حالت Insert (با پاک کردن متن) |
| `/` | ورود به حالت Insert با `/` از پیش تایپ‌شده |

### حالت Insert (پیش‌فرض)

| کلید | عملکرد |
|---|---|
| `Esc` | رفتن به حالت Normal |
| `Enter` | ارسال پیام / اجرای فرمان |
| `Shift+Enter` / `Alt+Enter` | درج خط جدید (برای پیام‌های چندخطی) |
| `Backspace` / `Delete` | حذف نویسه‌ها |
| `Up` / `Down` | فراخوانی ورودی‌های قبلی |
| `Left` / `Right` | جابه‌جایی مکان‌نما |
| `Home` / `End` | پرش به ابتدا / انتهای خط |

## معماری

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

ساخته‌شده با [Ratatui](https://ratatui.rs/) و [Crossterm](https://github.com/crossterm-rs/crossterm) روی محیط اجرای ناهمگام [Tokio](https://tokio.rs/).

## مجوز

[AGPL-3.0](../LICENSE)

مجوز siggy برای آماده شدن جهت موتور بومی Signal
([#635](https://github.com/johnsideserf/siggy/issues/635)) از GPL-3.0 به AGPL-3.0
تغییر کرد؛ این موتور بر پایهٔ [presage](https://github.com/whisperfish/presage)
از پروژهٔ Whisperfish و [libsignal](https://github.com/signalapp/libsignal)
رسمی Signal ساخته می‌شود که هر دو تحت مجوز AGPL-3.0 هستند.

پروژهٔ siggy مستقل است و هیچ وابستگی یا تأییدی از سوی Signal Messenger LLC یا
Signal Foundation ندارد.
