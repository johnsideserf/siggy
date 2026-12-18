> This is the Czech translation of the siggy README.
> Last updated against English commit: 632002f
> The [English version](../README.md) is authoritative. If this translation has drifted, trust the English.
> This translation is maintainer-provided and awaiting native-speaker review. Corrections welcome - see issue #353.

<p align="center">
  <img src="https://raw.githubusercontent.com/johnsideserf/siggy/master/siggy-banner.png" alt="siggy" width="600">
</p>

<p align="center">
  <a href="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml"><img src="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/johnsideserf/siggy/releases/latest"><img src="https://img.shields.io/github/v/release/johnsideserf/siggy" alt="Vydání"></a>
  <a href="../LICENSE"><img src="https://img.shields.io/github/license/johnsideserf/siggy" alt="Licence: AGPL-3.0"></a>
  <a href="https://crates.io/crates/siggy"><img src="https://img.shields.io/crates/v/siggy" alt="crates.io"></a>
  <a href="https://johnsideserf.github.io/siggy/"><img src="https://img.shields.io/badge/docs-siggy-blue" alt="Dokumentace"></a>
  <a href="https://ko-fi.com/johnsideserf"><img src="https://img.shields.io/badge/Ko--fi-Support%20siggy-ff5e5b?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://x.com/siggyapp"><img src="https://img.shields.io/badge/follow-@siggyapp-000000?logo=x&logoColor=white" alt="Sledujte @siggyapp"></a>
</p>

<p align="center">
  <a href="../README.md">English</a>
  &nbsp;|&nbsp;
  <a href="README.id.md">Bahasa Indonesia</a>
  &nbsp;|&nbsp;
  <b>Čeština</b>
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
  <a href="README.zh-TW.md">繁體中文</a>
  &nbsp;|&nbsp;
  <a href="../TRANSLATING.md">Přispějte překladem</a>
</p>

Terminálový klient pro Signal v duchu IRC. Jako backend pro zasílání zpráv využívá [signal-cli](https://github.com/AsamK/signal-cli) přes JSON-RPC.

![Snímek obrazovky siggy](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## Instalace

### Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### Předkompilované binárky

Nejnovější vydání pro vaši platformu je ke stažení na stránce [Releases](https://github.com/johnsideserf/siggy/releases).

**Linux / macOS** (jednořádkový příkaz):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows** (PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

Oba skripty stáhnou binárku nejnovějšího vydání a ověří, zda je k dispozici signal-cli.

### Z crates.io

Vyžaduje Rust 1.90+.

```sh
cargo install siggy
```

### Sestavení ze zdrojového kódu

Případně lze repozitář naklonovat a sestavit lokálně:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## Požadavky

- Nainstalovaný [signal-cli](https://github.com/AsamK/signal-cli) dostupný v PATH (nebo nastavený pomocí `signal_cli_path`)
- Účet Signal propojený jako sekundární zařízení (o to se postará průvodce nastavením)

## Použití

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

Při prvním spuštění vás průvodce nastavením provede vyhledáním signal-cli, zadáním telefonního čísla a propojením zařízení pomocí QR kódu.

## Konfigurace

Konfigurace se načítá z:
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

Všechna pole jsou volitelná. `signal_cli_path` má výchozí hodnotu `"signal-cli"` (hledá se v PATH) a `download_dir` ve výchozím stavu ukazuje na `~/signal-downloads/`. Pokud ve Windows není `signal-cli.bat` v PATH, je třeba zadat k němu úplnou cestu.

### Vložené obrázky v tmuxu

Mimo tmux siggy automaticky rozpozná Kitty / iTerm2 / WezTerm / Ghostty a vykresluje přílohy jako nativní pixelové obrázky. V tmuxu je potřeba nastavit dvě věci, protože tmux před siggy skrývá vnější terminál:

1. Nastavit tmux tak, aby přeposílal neznámé escape sekvence. Vyžaduje tmux 3.3+:

   ```
   set -g allow-passthrough on
   ```

   Starší verze tmuxu používají `set -g allow-passthrough all`.

2. Sdělit siggy, jaký protokol vnější terminál používá (automatická detekce vidí jen tmux):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

Pokud `SIGGY_IMAGE_PROTOCOL` není nastavena, použije se stávající automatická detekce (mimo tmux funguje správně, v tmuxu se vrátí k halfblock). Sixel prochází tmuxem 3.4+ nativně a proměnnou prostředí nepotřebuje.

Pro větší náhledy přes Sixel ponechte `image_mode = "native"` a zvyšte limity
v buňkách terminálu v `config.toml`:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## Motivy

Výběr motivu se otevírá příkazem `/theme` (alias `/t`) nebo přes `/settings` > Theme.
Vlastní soubor motivu `*.toml` stačí vložit do adresáře s motivy
(`~/.config/siggy/themes/` v Linuxu/macOS, `%APPDATA%\siggy\themes\` ve
Windows) a objeví se ve výběru. Jako výchozí bod s podrobnými komentáři
poslouží [`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml).

### Omarchy

V [Omarchy](https://omarchy.org) siggy hned po instalaci přebírá motiv
pracovního prostředí -- nová instalace použije právě aktivní motiv a po
přepnutí motivu příkazem `omarchy theme set` se siggy přebarví zhruba do
10 sekund, bez restartu. Pokud chcete motiv zafixovat, stačí vybrat jakýkoli
jiný v `/theme`.

Proto nově vytvořený `config.toml` obsahuje `theme = "Omarchy"`: neoznačuje
pevné barevné schéma, ale znamená „řiď se motivem pracovního prostředí“. Na
počítači bez Omarchy se totéž nastavení jednoduše vrátí k vestavěnému motivu
Default, takže hodnota nic nepokazí (i když tam ani nic zajímavého nedělá).

Pokud chcete přebarvení okamžitě místo do 10 sekund, lze volitelně
nainstalovat hook theme-set:

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

Je to zcela volitelné -- siggy sám do `~/.config/omarchy/` nikdy nezapisuje
a desetisekundové dotazování na pozadí udržuje vše synchronizované i bez něj.

Autoři motivů mohou odvozené barvy siggy přepsat tak, že do adresáře motivu
vedle `colors.toml` přiloží soubor `siggy.toml` (ve vlastním formátu motivů siggy).

## Funkce

- **Zasílání zpráv** -- Odesílání a příjem zpráv v soukromých i skupinových konverzacích
- **Přílohy** -- Náhledy obrázků se vykreslují přímo v chatu jako halfblock grafika; ostatní přílohy se zobrazují jako `[attachment: filename]`
- **Klikací odkazy** -- URL adresy a cesty k souborům jsou hypertextové odkazy OSC 8 (klikací v terminálech jako Windows Terminal, iTerm2 apod.)
- **Indikátory psaní** -- Ukazují, kdo právě píše, včetně překladu na jméno kontaktu
- **Synchronizace zpráv** -- Zprávy odeslané z telefonu se objeví i v TUI
- **Trvalé ukládání** -- Zprávy se ukládají do SQLite v režimu WAL; konverzace a značky přečtení přežijí restart
- **Sledování nepřečtených** -- Počty nepřečtených zpráv v postranním panelu a oddělovač „nové zprávy“ v chatu
- **Oznámení** -- Zvonek terminálu při nových zprávách (nastavitelný zvlášť pro soukromé a skupinové konverzace, ztlumení jednotlivých chatů) a systémová oznámení na ploše
- **Rozpoznávání kontaktů** -- Jména z adresáře v Signalu; skupiny se načtou automaticky při spuštění
- **Reakce na zprávy** -- Reakce klávesou `r` v režimu Normal; výběr emoji se zobrazením odznaků (`👍 2 ❤️ 1`)
- **Odpověď / citace** -- Klávesou `q` na vybrané zprávě odpovíte s citovaným kontextem
- **Úprava zpráv** -- Klávesou `e` lze upravit vlastní odeslané zprávy
- **Mazání zpráv** -- Klávesou `d` lze zprávu smazat lokálně nebo u všech (u vlastních zpráv)
- **Mazání konverzací** -- Příkaz `/delete` lokálně odstraní aktuální konverzaci (čekající žádosti o zprávu odmítne)
- **Vyhledávání ve zprávách** -- `/search <query>`, mezi výsledky se přeskakuje pomocí `n`/`N`
- **@zmínky** -- Napsáním `@` ve skupinovém chatu lze zmínit členy s automatickým doplňováním
- **Výběr zprávy** -- Zvýraznění vybrané zprávy při posouvání; `J`/`K` přeskakuje mezi zprávami
- **Potvrzení o přečtení** -- Stavové symboly u odchozích zpráv (Odesílá se → Odesláno → Doručeno → Přečteno → Zobrazeno)
- **Mizející zprávy** -- Respektuje časovače mizejících zpráv Signalu; pro každou konverzaci nastavitelné přes `/disappearing`
- **Správa skupin** -- Vytváření skupin, přidávání a odebírání členů, přejmenování a opuštění přes `/group`
- **Žádosti o zprávu** -- Přijetí nebo smazání zpráv od neznámých odesílatelů
- **Blokování / odblokování** -- Blokování kontaktů nebo skupin pomocí `/block` a `/unblock`
- **Podpora myši** -- Kliknutí na konverzace v postranním panelu, posouvání zpráv, umístění kurzoru kliknutím
- **Barevné motivy** -- Volitelné motivy přes `/theme` nebo `/settings`
- **Průvodce nastavením** -- Úvodní nastavení při prvním spuštění s propojením zařízení přes QR kód
- **Klávesové zkratky ve stylu Vim** -- Modální editace (Normal/Insert) s plnohodnotným pohybem kurzoru
- **Doplňování příkazů** -- Vyskakovací nabídka s doplňováním lomítkových příkazů klávesou Tab
- **Překryvné okno nastavení** -- Přepínání oznámení, postranního panelu a vložených obrázků přímo v aplikaci
- **Responzivní rozvržení** -- Postranní panel s nastavitelnou šířkou, který se v úzkých terminálech (<60 sloupců) automaticky skryje
- **Anonymní režim** -- `--incognito` ukládá data jen do paměti; po ukončení nic nezůstane
- **Demo režim** -- Vyzkoušení rozhraní bez signal-cli (`--demo`)
- **Kontrola aktualizací** -- `/update` nebo `u` v `/about` ukáže, zda existuje novější vydání, a příkaz k aktualizaci. Po stisknutí odejde jediný požadavek na GitHub, nic dalšího. Způsob instalace se zjišťuje pouze lokálně

## Příkazy

| Příkaz | Alias | Popis |
|---|---|---|
| `/join <name>` | `/j` | Přepnutí do konverzace podle jména kontaktu, čísla nebo skupiny |
| `/part` | `/p` | Opuštění aktuální konverzace |
| `/delete` | | Smazání aktuální konverzace (čekající žádosti o zprávu odmítne) |
| `/attach` | `/a` | Otevření prohlížeče souborů pro připojení přílohy |
| `/search <query>` | `/s` | Vyhledávání zpráv v aktuální (nebo ve všech) konverzacích |
| `/sidebar` | `/sb` | Zobrazení / skrytí postranního panelu |
| `/bell [type]` | `/notify` | Zapnutí / vypnutí oznámení (`direct`, `group` nebo obojí) |
| `/mute [duration]` | | Ztlumení / zrušení ztlumení aktuální konverzace (např. `1h`, `8h`, `1d`, `1w`) |
| `/block` | | Zablokování aktuálního kontaktu nebo skupiny |
| `/unblock` | | Odblokování aktuálního kontaktu nebo skupiny |
| `/disappearing <dur>` | `/dm` | Nastavení časovače mizejících zpráv (`off`, `30s`, `5m`, `1h`, `1d`, `1w`) |
| `/group` | `/g` | Otevření nabídky správy skupiny |
| `/theme` | `/t` | Otevření výběru motivu |
| `/contacts` | `/c` | Procházení synchronizovaných kontaktů |
| `/settings` | | Otevření překryvného okna nastavení |
| `/lock` | | Uzamčení relace |
| `/lock-reset` | | Změna přístupové fráze zámku (vyžaduje současnou frázi) |
| `/help` | `/h` | Zobrazení nápovědy |
| `/quit` | `/q` | Ukončení siggy |

Napsáním `/` se otevře nabídka automatického doplňování. Klávesou `Tab` se doplňuje, šipkami se pohybuje v nabídce.

Zpráva novému kontaktu: `/join +15551234567` (ve formátu E.164).

**Zapomněli jste přístupovou frázi zámku?** Ukončete siggy (nebo proces násilně ukončete) a spusťte `siggy --reset-lock`. Příkaz smaže uložený hash přístupové fráze a vypíše cestu, kterou odstranil. Při dalším `/lock` se nastaví nová přístupová fráze.

## Klávesové zkratky

Aplikace používá modální editaci ve stylu Vim se dvěma režimy: **Insert** (výchozí) a **Normal**.

### Globální (oba režimy)

| Klávesa | Akce |
|---|---|
| `Ctrl+C` | S rozepsanou zprávou: varování, pak vymazání, pak ukončení. S prázdným polem pro psaní ukončí aplikaci |
| `Tab` / `Shift+Tab` | Další / předchozí konverzace |
| `PgUp` / `PgDn` | Posun zpráv (o 5 řádků) |
| `Ctrl+Left` / `Ctrl+Right` | Změna šířky postranního panelu |

### Režim Normal

Do režimu Normal se přechází klávesou `Esc`.

| Klávesa | Akce |
|---|---|
| `j` / `k` | Posun o 1 řádek dolů / nahoru |
| `J` / `K` | Skok na předchozí / další zprávu |
| `Ctrl+D` / `Ctrl+U` | Posun o půl stránky dolů / nahoru |
| `g` / `G` | Posun na začátek / konec |
| `h` / `l` | Pohyb kurzoru doleva / doprava |
| `w` / `b` | O slovo vpřed / zpět |
| `0` / `$` | Začátek / konec řádku |
| `x` | Smazání znaku pod kurzorem |
| `D` | Smazání od kurzoru do konce |
| `y` / `Y` | Kopírování textu zprávy / celého řádku |
| `r` | Reakce na vybranou zprávu |
| `q` | Odpověď na vybranou zprávu / její citace |
| `e` | Úprava vlastní odeslané zprávy |
| `d` | Smazání zprávy (lokálně nebo u všech) |
| `n` / `N` | Skok na další / předchozí výsledek hledání |
| `i` | Přechod do režimu Insert |
| `a` | Přechod do režimu Insert (kurzor o 1 doprava) |
| `I` / `A` | Přechod do režimu Insert na začátku / konci řádku |
| `o` | Přechod do režimu Insert (vymaže vstup) |
| `/` | Přechod do režimu Insert s předvyplněným `/` |

### Režim Insert (výchozí)

| Klávesa | Akce |
|---|---|
| `Esc` | Přepnutí do režimu Normal |
| `Enter` | Odeslání zprávy / provedení příkazu |
| `Shift+Enter` / `Alt+Enter` | Vložení nového řádku (pro víceřádkové zprávy) |
| `Backspace` / `Delete` | Mazání znaků |
| `Up` / `Down` | Procházení historie vstupu |
| `Left` / `Right` | Pohyb kurzoru |
| `Home` / `End` | Skok na začátek / konec řádku |

## Architektura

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

Postaveno na [Ratatui](https://ratatui.rs/) + [Crossterm](https://github.com/crossterm-rs/crossterm) nad asynchronním runtimem [Tokio](https://tokio.rs/).

## Licence

[AGPL-3.0](../LICENSE)

siggy přešel z licence GPL-3.0 na AGPL-3.0 v rámci příprav na nativní
engine pro Signal ([#635](https://github.com/johnsideserf/siggy/issues/635)),
který staví na knihovně [presage](https://github.com/whisperfish/presage) od
projektu Whisperfish a na oficiální knihovně Signalu
[libsignal](https://github.com/signalapp/libsignal), obou pod licencí AGPL-3.0.

siggy je nezávislý projekt a není nijak spojen se společností
Signal Messenger LLC ani s nadací Signal Foundation, ani jimi není podporován.
