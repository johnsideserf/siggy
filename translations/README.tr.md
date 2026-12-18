> This is the Turkish translation of the siggy README.
> Last updated against English commit: 632002f
> The [English version](../README.md) is authoritative. If this translation has drifted, trust the English.
> This translation is maintainer-provided and awaiting native-speaker review. Corrections welcome - see issue #353.

<p align="center">
  <img src="../siggy-banner.png" alt="siggy" width="600">
</p>

<p align="center">
  <a href="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml"><img src="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/johnsideserf/siggy/releases/latest"><img src="https://img.shields.io/github/v/release/johnsideserf/siggy" alt="Sürüm"></a>
  <a href="../LICENSE"><img src="https://img.shields.io/github/license/johnsideserf/siggy" alt="Lisans: AGPL-3.0"></a>
  <a href="https://crates.io/crates/siggy"><img src="https://img.shields.io/crates/v/siggy" alt="crates.io"></a>
  <a href="https://johnsideserf.github.io/siggy/"><img src="https://img.shields.io/badge/docs-siggy-blue" alt="Belgeler"></a>
  <a href="https://ko-fi.com/johnsideserf"><img src="https://img.shields.io/badge/Ko--fi-Support%20siggy-ff5e5b?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://x.com/siggyapp"><img src="https://img.shields.io/badge/follow-@siggyapp-000000?logo=x&logoColor=white" alt="@siggyapp hesabını takip edin"></a>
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
  <b>Türkçe</b>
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
  <a href="../TRANSLATING.md">Çeviriye katkıda bulunun</a>
</p>

IRC havasında, terminal tabanlı bir Signal mesajlaşma istemcisi. Mesajlaşma altyapısı olarak [signal-cli](https://github.com/AsamK/signal-cli) aracını JSON-RPC üzerinden kullanır.

![siggy ekran görüntüsü](../screenshot.png)

## Kurulum

### Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### Hazır derlenmiş ikili dosyalar

Platformunuza uygun en son sürümü [Sürümler](https://github.com/johnsideserf/siggy/releases) sayfasından indirin.

**Linux / macOS** (tek satırlık komut):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows** (PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

Her iki betik de en son sürümün ikili dosyasını indirir ve signal-cli'nin kurulu olup olmadığını denetler.

### crates.io üzerinden

Rust 1.90+ gerektirir.

```sh
cargo install siggy
```

### Kaynak koddan derleme

Alternatif olarak depoyu klonlayıp yerel olarak derleyebilirsiniz:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## Ön koşullar

- [signal-cli](https://github.com/AsamK/signal-cli) kurulu ve PATH üzerinden erişilebilir olmalıdır (ya da `signal_cli_path` ile yapılandırılmalıdır)
- İkincil cihaz olarak bağlanmış bir Signal hesabı (kurulum sihirbazı bu işi sizin yerinize halleder)

## Kullanım

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

İlk açılışta kurulum sihirbazı; signal-cli'nin konumunu bulma, telefon numaranızı girme ve cihazınızı QR kodu ile bağlama adımlarında size yol gösterir.

## Yapılandırma

Yapılandırma şu konumdan yüklenir:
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

Tüm alanlar isteğe bağlıdır. `signal_cli_path` için varsayılan değer `"signal-cli"`'dir (PATH üzerinden bulunur); `download_dir` ise varsayılan olarak `~/signal-downloads/` dizinini kullanır. Windows'ta `signal-cli.bat` PATH içinde değilse bu dosyanın tam yolunu belirtin.

### tmux içinde satır içi görseller

tmux dışında siggy; Kitty / iTerm2 / WezTerm / Ghostty terminallerini otomatik olarak algılar ve ekleri yerel piksel görselleri olarak işler. tmux içinde ise tmux dıştaki terminali siggy'den gizlediği için iki ayar yapmanız gerekir:

1. tmux'a bilinmeyen kaçış dizilerini iletmesini söyleyin. tmux 3.3+ gerektirir:

   ```
   set -g allow-passthrough on
   ```

   Daha eski tmux sürümlerinde `set -g allow-passthrough all` kullanılır.

2. siggy'ye dıştaki terminalin hangi protokolü kullandığını bildirin (otomatik algılama yalnızca tmux'u görür):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

`SIGGY_IMAGE_PROTOCOL` tanımlı değilse mevcut otomatik algılama çalışır (tmux dışında doğru sonuç verir, tmux içinde halfblock'a geri döner). Sixel, tmux 3.4+ sürümlerinde doğrudan iletilir ve bu ortam değişkenine ihtiyaç duymaz.

Daha büyük Sixel önizlemeleri için `image_mode = "native"` ayarını koruyun ve `config.toml` içindeki
terminal hücresi sınırlarını yükseltin:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## Temalar

Tema seçiciyi `/theme` (kısaltması `/t`) komutuyla ya da `/settings` > Theme yoluyla açın.
Özel bir `*.toml` tema dosyasını temalar dizininize
(Linux/macOS'ta `~/.config/siggy/themes/`, Windows'ta `%APPDATA%\siggy\themes\`)
bırakmanız yeterlidir; tema seçicide görünür. Tamamı açıklamalı bir başlangıç noktası için
[`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml) dosyasına
bakın.

### Omarchy

[Omarchy](https://omarchy.org) üzerinde siggy, hiçbir ayar gerektirmeden masaüstü
temanızı takip eder -- yeni bir kurulum o anda kullandığınız temayı alır ve
`omarchy theme set` ile tema değiştirdiğinizde siggy yeniden başlatma gerekmeden
yaklaşık 10 saniye içinde yeni renklere geçer. Bunun yerine sabit bir tema
kullanmak isterseniz `/theme` üzerinden başka herhangi bir tema seçin.

Yeni bir `config.toml` dosyasında `theme = "Omarchy"` satırının bulunmasının nedeni
budur: bu değer sabit bir renk şemasını belirtmez, "masaüstü temasını takip et"
anlamına gelir. Omarchy kurulu olmayan bir makinede aynı ayar siggy'nin yerleşik
Default temasına geri döner; dolayısıyla bu değer orada da zararsızdır (pek ilginç
olmasa da).

Renklerin 10 saniye içinde değil de anında güncellenmesini istiyorsanız, isteğe bağlı
olarak theme-set kancasını kurabilirsiniz:

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

Bu tamamen isteğe bağlıdır -- siggy `~/.config/omarchy/` dizinine kendisi hiçbir şey
yazmaz; arka planda 10 saniyede bir yapılan yoklama, kanca olmadan da her şeyi senkronize tutar.

Tema yazarları, tema dizininde `colors.toml` dosyasının yanına (siggy'nin kendi tema
biçiminde) bir `siggy.toml` dosyası ekleyerek siggy'nin türettiği renkleri geçersiz kılabilir.

## Özellikler

- **Mesajlaşma** -- Bire bir ve grup mesajları gönderin ve alın
- **Ekler** -- Görsel önizlemeleri satır içinde halfblock çizimi olarak işlenir; görsel olmayan ekler `[attachment: filename]` şeklinde gösterilir
- **Tıklanabilir bağlantılar** -- URL'ler ve dosya yolları OSC 8 köprüleridir (Windows Terminal, iTerm2 gibi terminallerde tıklanabilir)
- **Yazıyor göstergesi** -- Kimin yazmakta olduğunu kişi adını çözümleyerek gösterir
- **Mesaj senkronizasyonu** -- Telefonunuzdan gönderdiğiniz mesajlar TUI'de görünür
- **Kalıcılık** -- WAL kipinde SQLite mesaj depolaması; sohbetler ve okundu işaretleri yeniden başlatmalardan sonra da korunur
- **Okunmamış takibi** -- Kenar çubuğunda okunmamış mesaj sayıları, sohbette "yeni mesajlar" ayırıcısı
- **Bildirimler** -- Yeni mesajlarda terminal zili (bire bir/grup için ayrı ayrı ayarlanabilir, sohbet bazında sessize alma) ve işletim sistemi düzeyinde masaüstü bildirimleri
- **Kişi çözümleme** -- Adlar Signal adres defterinizden alınır; gruplar açılışta otomatik olarak yüklenir
- **Mesaj tepkileri** -- Normal kipte `r` ile tepki verin; rozet görünümlü emoji seçici (`👍 2 ❤️ 1`)
- **Yanıtla / alıntıla** -- Odaklanılan mesajda `q` tuşuna basarak alıntılı bağlamla yanıt verin
- **Mesaj düzenleme** -- Kendi gönderdiğiniz mesajları düzenlemek için `e` tuşuna basın
- **Mesaj silme** -- Yerel olarak ya da (kendi mesajlarınız için) karşı tarafta da silmek için `d` tuşuna basın
- **Sohbet silme** -- Geçerli sohbeti yerel olarak kaldırmak için `/delete` komutunu kullanın (bekleyen mesaj isteklerini reddeder)
- **Mesaj arama** -- `/search <sorgu>` ile arayın, sonuçlar arasında `n`/`N` ile geçin
- **@bahsetmeler** -- Grup sohbetlerinde `@` yazarak üyelerden otomatik tamamlama ile bahsedin
- **Mesaj seçimi** -- Kaydırırken odaklanılan mesaj vurgulanır; mesajlar arasında `J`/`K` ile geçin
- **Okundu bilgileri** -- Giden mesajlarda durum simgeleri (Gönderiliyor → Gönderildi → İletildi → Okundu → Görüntülendi)
- **Kaybolan mesajlar** -- Signal'in kaybolan mesaj sürelerine uyar; sohbet bazında `/disappearing` ile ayarlanır
- **Grup yönetimi** -- `/group` ile grup oluşturun, üye ekleyip çıkarın, yeniden adlandırın, gruptan ayrılın
- **Mesaj istekleri** -- Bilinmeyen gönderenlerden gelen mesajları kabul edin veya silin
- **Engelle / engeli kaldır** -- Kişileri veya grupları `/block` ve `/unblock` ile engelleyin ya da engellerini kaldırın
- **Fare desteği** -- Kenar çubuğundaki sohbetlere tıklayın, mesajları kaydırın, imleci tıklayarak konumlandırın
- **Renk temaları** -- `/theme` veya `/settings` üzerinden seçilebilen temalar
- **Kurulum sihirbazı** -- QR kodu ile cihaz bağlamalı ilk çalıştırma kurulumu
- **Vim tuş atamaları** -- Tam imleç hareketiyle kipli düzenleme (Normal/Insert)
- **Komut otomatik tamamlama** -- Eğik çizgi komutları için Tab ile tamamlama açılır penceresi
- **Ayarlar katmanı** -- Bildirimleri, kenar çubuğunu ve satır içi görselleri uygulamanın içinden açıp kapatın
- **Duyarlı yerleşim** -- Dar terminallerde (<60 sütun) otomatik olarak gizlenen, boyutu ayarlanabilir kenar çubuğu
- **Gizli kip** -- `--incognito` bellek içi depolama kullanır; çıkıştan sonra hiçbir şey kalmaz
- **Demo kipi** -- Arayüzü signal-cli olmadan deneyin (`--demo`)
- **Güncelleme denetimi** -- `/update` ya da `/about` içinde `u`, daha yeni bir sürüm olup olmadığını ve yükseltme komutunu gösterir. Yalnızca tuşa bastığınızda GitHub'a tek bir istek gönderilir, başka hiçbir şey yapılmaz. Kurulum yönteminin algılanması tamamen yerel olarak yapılır

## Komutlar

| Komut | Kısaltma | Açıklama |
|---|---|---|
| `/join <name>` | `/j` | Kişi adı, numara veya grup adıyla bir sohbete geçer |
| `/part` | `/p` | Geçerli sohbetten çıkar |
| `/delete` | | Geçerli sohbeti siler (bekleyen mesaj isteklerini reddeder) |
| `/attach` | `/a` | Dosya eklemek için dosya tarayıcısını açar |
| `/search <query>` | `/s` | Geçerli (veya tüm) sohbetlerde mesaj arar |
| `/sidebar` | `/sb` | Kenar çubuğunu gösterir/gizler |
| `/bell [type]` | `/notify` | Bildirimleri açar/kapatır (`direct`, `group` veya ikisi birden) |
| `/mute [duration]` | | Geçerli sohbeti sessize alır/sesini açar (ör. `1h`, `8h`, `1d`, `1w`) |
| `/block` | | Geçerli kişiyi veya grubu engeller |
| `/unblock` | | Geçerli kişinin veya grubun engelini kaldırır |
| `/disappearing <dur>` | `/dm` | Kaybolan mesaj süresini ayarlar (`off`, `30s`, `5m`, `1h`, `1d`, `1w`) |
| `/group` | `/g` | Grup yönetimi menüsünü açar |
| `/theme` | `/t` | Tema seçiciyi açar |
| `/contacts` | `/c` | Senkronize edilmiş kişilere göz atar |
| `/settings` | | Ayarlar katmanını açar |
| `/lock` | | Oturumu kilitler |
| `/lock-reset` | | Kilit parolasını değiştirir (geçerli parola gerekir) |
| `/help` | `/h` | Yardım katmanını gösterir |
| `/quit` | `/q` | siggy'den çıkar |

Otomatik tamamlama penceresini açmak için `/` yazın. Tamamlamak için `Tab`, gezinmek için ok tuşlarını kullanın.

Yeni bir kişiye mesaj göndermek için: `/join +15551234567` (E.164 biçiminde).

**Kilit parolanızı mı unuttunuz?** siggy'den çıkın (ya da işlemi sonlandırın) ve `siggy --reset-lock` komutunu çalıştırın. Bu komut kayıtlı parola özetini siler ve kaldırdığı dosyanın yolunu yazdırır. Bir sonraki `/lock` komutu yeni bir parola belirlemenizi sağlar.

## Klavye Kısayolları

Uygulama, iki kipli vim tarzı düzenleme kullanır: **Insert** (varsayılan) ve **Normal**.

### Genel (her iki kipte)

| Tuş | İşlem |
|---|---|
| `Ctrl+C` | Taslak varsa: önce uyarır, sonra taslağı temizler, ardından çıkar. Yazma alanı boşsa doğrudan çıkar |
| `Tab` / `Shift+Tab` | Sonraki / önceki sohbet |
| `PgUp` / `PgDn` | Mesajları kaydırır (5 satır) |
| `Ctrl+Left` / `Ctrl+Right` | Kenar çubuğunu yeniden boyutlandırır |

### Normal kip

Normal kipe geçmek için `Esc` tuşuna basın.

| Tuş | İşlem |
|---|---|
| `j` / `k` | 1 satır aşağı / yukarı kaydırır |
| `J` / `K` | Önceki / sonraki mesaja atlar |
| `Ctrl+D` / `Ctrl+U` | Yarım sayfa aşağı / yukarı kaydırır |
| `g` / `G` | En üste / en alta kaydırır |
| `h` / `l` | İmleci sola / sağa taşır |
| `w` / `b` | Bir sözcük ileri / geri |
| `0` / `$` | Satır başı / satır sonu |
| `x` | İmlecin bulunduğu karakteri siler |
| `D` | İmleçten satır sonuna kadar siler |
| `y` / `Y` | Mesaj gövdesini / satırın tamamını kopyalar |
| `r` | Odaklanılan mesaja tepki verir |
| `q` | Odaklanılan mesajı yanıtlar / alıntılar |
| `e` | Kendi gönderdiğiniz mesajı düzenler |
| `d` | Mesajı siler (yerel veya karşı tarafta) |
| `n` / `N` | Sonraki / önceki arama sonucuna atlar |
| `i` | Insert kipine geçer |
| `a` | Insert kipine geçer (imleç 1 sağa) |
| `I` / `A` | Satır başında / sonunda Insert kipine geçer |
| `o` | Insert kipine geçer (giriş alanını temizler) |
| `/` | `/` önceden yazılmış olarak Insert kipine geçer |

### Insert kipi (varsayılan)

| Tuş | İşlem |
|---|---|
| `Esc` | Normal kipe geçer |
| `Enter` | Mesajı gönderir / komutu çalıştırır |
| `Shift+Enter` / `Alt+Enter` | Yeni satır ekler (çok satırlı mesajlar için) |
| `Backspace` / `Delete` | Karakter siler |
| `Up` / `Down` | Giriş geçmişini geri çağırır |
| `Left` / `Right` | İmleci taşır |
| `Home` / `End` | Satır başına / sonuna atlar |

## Mimari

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

[Tokio](https://tokio.rs/) eşzamansız çalışma zamanı üzerinde [Ratatui](https://ratatui.rs/) + [Crossterm](https://github.com/crossterm-rs/crossterm) ile geliştirilmiştir.

## Lisans

[AGPL-3.0](../LICENSE)

siggy, yerel Signal motoruna ([#635](https://github.com/johnsideserf/siggy/issues/635))
hazırlık amacıyla GPL-3.0 lisansından AGPL-3.0 lisansına geçmiştir. Bu motor,
Whisperfish projesinin [presage](https://github.com/whisperfish/presage) kütüphanesi ile
Signal'in resmi [libsignal](https://github.com/signalapp/libsignal) kütüphanesi üzerine
inşa edilmektedir; her ikisi de AGPL-3.0 lisanslıdır.

siggy bağımsız bir projedir; Signal Messenger LLC veya Signal Foundation ile
herhangi bir bağlantısı yoktur ve bu kuruluşlar tarafından onaylanmamıştır.
