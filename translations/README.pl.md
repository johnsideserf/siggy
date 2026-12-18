> This is the Polish translation of the siggy README.
> Last updated against English commit: 632002f
> The [English version](../README.md) is authoritative. If this translation has drifted, trust the English.
> This translation is maintainer-provided and awaiting native-speaker review. Corrections welcome - see issue #353.

<p align="center">
  <img src="https://raw.githubusercontent.com/johnsideserf/siggy/master/siggy-banner.png" alt="siggy" width="600">
</p>

<p align="center">
  <a href="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml"><img src="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/johnsideserf/siggy/releases/latest"><img src="https://img.shields.io/github/v/release/johnsideserf/siggy" alt="Wydanie"></a>
  <a href="../LICENSE"><img src="https://img.shields.io/github/license/johnsideserf/siggy" alt="Licencja: AGPL-3.0"></a>
  <a href="https://crates.io/crates/siggy"><img src="https://img.shields.io/crates/v/siggy" alt="crates.io"></a>
  <a href="https://johnsideserf.github.io/siggy/"><img src="https://img.shields.io/badge/docs-siggy-blue" alt="Dokumentacja"></a>
  <a href="https://ko-fi.com/johnsideserf"><img src="https://img.shields.io/badge/Ko--fi-Support%20siggy-ff5e5b?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://x.com/siggyapp"><img src="https://img.shields.io/badge/follow-@siggyapp-000000?logo=x&logoColor=white" alt="Obserwuj @siggyapp"></a>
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
  <b>Polski</b>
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
  <a href="../TRANSLATING.md">Pomóż w tłumaczeniu</a>
</p>

Terminalowy klient komunikatora Signal w klimacie IRC. Jako backend do obsługi wiadomości wykorzystuje [signal-cli](https://github.com/AsamK/signal-cli) przez JSON-RPC.

![Zrzut ekranu siggy](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## Instalacja

### Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### Gotowe pliki binarne

Najnowsze wydanie dla swojej platformy można pobrać ze strony [Releases](https://github.com/johnsideserf/siggy/releases).

**Linux / macOS** (jednym poleceniem):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows** (PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

Oba skrypty pobierają plik binarny najnowszego wydania i sprawdzają, czy zainstalowano signal-cli.

### Z crates.io

Wymaga Rust 1.90+.

```sh
cargo install siggy
```

### Kompilacja ze źródeł

Można też sklonować repozytorium i zbudować program lokalnie:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## Wymagania

- Zainstalowany [signal-cli](https://github.com/AsamK/signal-cli), dostępny w PATH (lub wskazany w opcji `signal_cli_path`)
- Konto Signal połączone jako urządzenie dodatkowe (zajmie się tym kreator konfiguracji)

## Użycie

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

Przy pierwszym uruchomieniu kreator konfiguracji pomoże odnaleźć signal-cli, wpisać numer telefonu i połączyć urządzenie za pomocą kodu QR.

## Konfiguracja

Konfiguracja jest wczytywana z pliku:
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

Wszystkie pola są opcjonalne. Domyślną wartością `signal_cli_path` jest `"signal-cli"` (wyszukiwany w PATH), a `download_dir` domyślnie wskazuje na `~/signal-downloads/`. W systemie Windows, jeśli `signal-cli.bat` nie znajduje się w PATH, należy podać pełną ścieżkę do tego pliku.

### Obrazy w treści czatu w tmux

Poza tmux siggy automatycznie wykrywa Kitty / iTerm2 / WezTerm / Ghostty i wyświetla załączniki jako natywne obrazy pikselowe. W tmux trzeba skonfigurować dwie rzeczy, ponieważ tmux ukrywa przed siggy zewnętrzny terminal:

1. Włączyć w tmux przekazywanie nieznanych sekwencji sterujących. Wymaga tmux 3.3+:

   ```
   set -g allow-passthrough on
   ```

   Starsze wersje tmux używają `set -g allow-passthrough all`.

2. Wskazać siggy, jakiego protokołu używa zewnętrzny terminal (automatyczne wykrywanie widzi tylko tmux):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

Jeśli zmienna `SIGGY_IMAGE_PROTOCOL` nie jest ustawiona, działa dotychczasowe automatyczne wykrywanie (poprawne poza tmux, a w tmux przechodzące na halfblock). Sixel przechodzi przez tmux 3.4+ natywnie i nie wymaga tej zmiennej środowiskowej.

Aby uzyskać większe podglądy w Sixel, należy pozostawić `image_mode = "native"` i zwiększyć limity
(w komórkach terminala) w `config.toml`:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## Motywy

Okno wyboru motywu otwiera się poleceniem `/theme` (alias `/t`) lub przez `/settings` > Theme.
Wystarczy umieścić własny plik motywu `*.toml` w katalogu motywów
(`~/.config/siggy/themes/` w systemach Linux/macOS, `%APPDATA%\siggy\themes\` w
systemie Windows), a pojawi się on na liście wyboru. Pełny, opatrzony komentarzami
punkt wyjścia zawiera plik
[`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml).

### Omarchy

W [Omarchy](https://omarchy.org) siggy od razu dopasowuje się do motywu pulpitu:
świeża instalacja przejmuje aktualnie używany motyw, a po zmianie motywu
poleceniem `omarchy theme set` siggy zmienia kolory w ciągu około 10 sekund, bez
ponownego uruchamiania. Aby zamiast tego przypiąć konkretny motyw, wystarczy wybrać dowolny inny w `/theme`.

Dlatego świeżo utworzony `config.toml` zawiera `theme = "Omarchy"`: ta wartość nie
oznacza stałego schematu kolorów, tylko „podążaj za motywem pulpitu”. Na komputerze
bez Omarchy to samo ustawienie po prostu wraca do wbudowanego motywu Default
siggy, więc i tam jest nieszkodliwe (choć niezbyt ciekawe).

Aby kolory zmieniały się natychmiast, a nie w ciągu 10 sekund, można opcjonalnie
zainstalować hook theme-set:

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

Jest to całkowicie opcjonalne: siggy nigdy samo nie zapisuje niczego w `~/.config/omarchy/`,
a sprawdzanie w tle co 10 sekund utrzymuje synchronizację również bez hooka.

Autorzy motywów mogą nadpisać kolory wyliczane przez siggy, dołączając plik `siggy.toml`
(we własnym formacie motywów siggy) obok `colors.toml` w katalogu motywu.

## Funkcje

- **Wiadomości** -- Wysyłanie i odbieranie wiadomości w rozmowach indywidualnych i grupowych
- **Załączniki** -- Podglądy obrazów wyświetlane w treści czatu jako grafika z półbloków; pozostałe załączniki pokazywane jako `[attachment: filename]`
- **Klikalne linki** -- Adresy URL i ścieżki plików są hiperłączami OSC 8 (klikalnymi w terminalach takich jak Windows Terminal, iTerm2 itp.)
- **Wskaźniki pisania** -- Pokazują, kto właśnie pisze, wraz z nazwą kontaktu
- **Synchronizacja wiadomości** -- Wiadomości wysłane z telefonu pojawiają się w TUI
- **Trwałe przechowywanie** -- Wiadomości zapisywane w SQLite w trybie WAL; rozmowy i znaczniki przeczytania są zachowywane po ponownym uruchomieniu
- **Nieprzeczytane wiadomości** -- Liczniki nieprzeczytanych na pasku bocznym i separator „nowe wiadomości” w czacie
- **Powiadomienia** -- Dzwonek terminala przy nowych wiadomościach (osobno dla rozmów indywidualnych i grupowych, z wyciszaniem poszczególnych czatów) oraz systemowe powiadomienia na pulpicie
- **Rozpoznawanie kontaktów** -- Nazwy z książki adresowej Signal; grupy wczytywane automatycznie przy starcie
- **Reakcje na wiadomości** -- Reagowanie klawiszem `r` w trybie Normal; wybór emoji i wyświetlanie reakcji jako plakietek (`👍 2 ❤️ 1`)
- **Odpowiedź / cytat** -- Klawisz `q` na zaznaczonej wiadomości pozwala odpowiedzieć z cytatem
- **Edycja wiadomości** -- Klawisz `e` pozwala edytować własne wysłane wiadomości
- **Usuwanie wiadomości** -- Klawisz `d` usuwa wiadomość lokalnie lub u wszystkich (w przypadku własnych wiadomości)
- **Usuwanie rozmów** -- Polecenie `/delete` usuwa bieżącą rozmowę lokalnie (odrzuca oczekujące prośby o kontakt)
- **Wyszukiwanie wiadomości** -- `/search <query>` oraz `n`/`N` do przechodzenia między wynikami
- **@wzmianki** -- Wpisanie `@` w czacie grupowym pozwala wspomnieć członka grupy z autouzupełnianiem
- **Zaznaczanie wiadomości** -- Podświetlenie zaznaczonej wiadomości podczas przewijania; `J`/`K` do przeskakiwania między wiadomościami
- **Potwierdzenia odczytu** -- Symbole stanu przy wiadomościach wychodzących (Wysyłanie → Wysłano → Dostarczono → Przeczytano → Wyświetlono)
- **Znikające wiadomości** -- Obsługa liczników czasu znikających wiadomości Signal; ustawiane osobno dla każdej rozmowy poleceniem `/disappearing`
- **Zarządzanie grupami** -- Tworzenie grup, dodawanie i usuwanie członków, zmiana nazwy i opuszczanie grupy przez `/group`
- **Prośby o kontakt** -- Akceptowanie lub usuwanie wiadomości od nieznanych nadawców
- **Blokowanie / odblokowywanie** -- Blokowanie kontaktów lub grup poleceniami `/block` i `/unblock`
- **Obsługa myszy** -- Klikanie rozmów na pasku bocznym, przewijanie wiadomości, ustawianie kursora kliknięciem
- **Motywy kolorystyczne** -- Wybór motywu przez `/theme` lub `/settings`
- **Kreator konfiguracji** -- Wprowadzenie przy pierwszym uruchomieniu z łączeniem urządzenia za pomocą kodu QR
- **Skróty klawiszowe Vim** -- Edycja modalna (Normal/Insert) z pełną obsługą ruchów kursora
- **Autouzupełnianie poleceń** -- Wyskakujące okienko z uzupełnianiem klawiszem Tab dla poleceń zaczynających się od ukośnika
- **Panel ustawień** -- Włączanie i wyłączanie powiadomień, paska bocznego i obrazów w treści czatu bez wychodzenia z aplikacji
- **Responsywny układ** -- Pasek boczny o regulowanej szerokości, automatycznie ukrywany w wąskich terminalach (<60 kolumn)
- **Tryb incognito** -- `--incognito` przechowuje dane tylko w pamięci; po zamknięciu nic nie zostaje
- **Tryb demo** -- Interfejs można wypróbować bez signal-cli (`--demo`)
- **Sprawdzanie aktualizacji** -- `/update` lub `u` w `/about` pokazuje, czy jest dostępne nowsze wydanie, oraz polecenie aktualizacji. Wysyła jedno zapytanie do GitHuba po naciśnięciu, nic poza tym. Sposób instalacji jest wykrywany wyłącznie lokalnie

## Polecenia

| Polecenie | Alias | Opis |
|---|---|---|
| `/join <name>` | `/j` | Przejście do rozmowy według nazwy kontaktu, numeru lub grupy |
| `/part` | `/p` | Opuszczenie bieżącej rozmowy |
| `/delete` | | Usunięcie bieżącej rozmowy (odrzuca oczekujące prośby o kontakt) |
| `/attach` | `/a` | Otwarcie przeglądarki plików, aby dołączyć plik |
| `/search <query>` | `/s` | Wyszukiwanie wiadomości w bieżącej (lub we wszystkich) rozmowach |
| `/sidebar` | `/sb` | Pokazanie / ukrycie paska bocznego |
| `/bell [type]` | `/notify` | Włączenie / wyłączenie powiadomień (`direct`, `group` lub obu) |
| `/mute [duration]` | | Wyciszenie / wyłączenie wyciszenia bieżącej rozmowy (np. `1h`, `8h`, `1d`, `1w`) |
| `/block` | | Zablokowanie bieżącego kontaktu lub grupy |
| `/unblock` | | Odblokowanie bieżącego kontaktu lub grupy |
| `/disappearing <dur>` | `/dm` | Ustawienie czasu znikania wiadomości (`off`, `30s`, `5m`, `1h`, `1d`, `1w`) |
| `/group` | `/g` | Otwarcie menu zarządzania grupą |
| `/theme` | `/t` | Otwarcie okna wyboru motywu |
| `/contacts` | `/c` | Przeglądanie zsynchronizowanych kontaktów |
| `/settings` | | Otwarcie panelu ustawień |
| `/lock` | | Zablokowanie sesji |
| `/lock-reset` | | Zmiana hasła blokady (wymaga podania bieżącego hasła) |
| `/help` | `/h` | Wyświetlenie pomocy |
| `/quit` | `/q` | Zamknięcie siggy |

Wpisanie `/` otwiera okienko autouzupełniania. `Tab` uzupełnia polecenie, a strzałki służą do nawigacji.

Aby napisać do nowego kontaktu: `/join +15551234567` (format E.164).

**Zapomniane hasło blokady?** Należy zamknąć siggy (lub zakończyć proces) i uruchomić `siggy --reset-lock`. Polecenie usuwa zapisany skrót hasła i wypisuje ścieżkę usuniętego pliku. Kolejne `/lock` pozwoli ustawić nowe hasło.

## Skróty klawiszowe

Aplikacja korzysta z edycji modalnej w stylu Vima z dwoma trybami: **Insert** (domyślny) i **Normal**.

### Globalne (oba tryby)

| Klawisz | Działanie |
|---|---|
| `Ctrl+C` | Przy niepustym szkicu: ostrzeżenie, potem wyczyszczenie, potem wyjście. Przy pustym polu wpisywania: wyjście |
| `Tab` / `Shift+Tab` | Następna / poprzednia rozmowa |
| `PgUp` / `PgDn` | Przewijanie wiadomości (5 wierszy) |
| `Ctrl+Left` / `Ctrl+Right` | Zmiana szerokości paska bocznego |

### Tryb Normal

`Esc` przełącza do trybu Normal.

| Klawisz | Działanie |
|---|---|
| `j` / `k` | Przewinięcie o 1 wiersz w dół / w górę |
| `J` / `K` | Przejście do poprzedniej / następnej wiadomości |
| `Ctrl+D` / `Ctrl+U` | Przewinięcie o pół strony w dół / w górę |
| `g` / `G` | Przewinięcie na początek / koniec |
| `h` / `l` | Przesunięcie kursora w lewo / w prawo |
| `w` / `b` | O słowo do przodu / do tyłu |
| `0` / `$` | Początek / koniec wiersza |
| `x` | Usunięcie znaku pod kursorem |
| `D` | Usunięcie tekstu od kursora do końca |
| `y` / `Y` | Skopiowanie treści wiadomości / całego wiersza |
| `r` | Reakcja na zaznaczoną wiadomość |
| `q` | Odpowiedź z cytatem na zaznaczoną wiadomość |
| `e` | Edycja własnej wysłanej wiadomości |
| `d` | Usunięcie wiadomości (lokalnie lub u wszystkich) |
| `n` / `N` | Przejście do następnego / poprzedniego wyniku wyszukiwania |
| `i` | Przejście do trybu Insert |
| `a` | Przejście do trybu Insert (kursor o 1 w prawo) |
| `I` / `A` | Przejście do trybu Insert na początku / końcu wiersza |
| `o` | Przejście do trybu Insert (z wyczyszczeniem bufora) |
| `/` | Przejście do trybu Insert z wpisanym już `/` |

### Tryb Insert (domyślny)

| Klawisz | Działanie |
|---|---|
| `Esc` | Przełączenie do trybu Normal |
| `Enter` | Wysłanie wiadomości / wykonanie polecenia |
| `Shift+Enter` / `Alt+Enter` | Wstawienie nowego wiersza (wiadomości wielowierszowe) |
| `Backspace` / `Delete` | Usuwanie znaków |
| `Up` / `Down` | Przywołanie historii wpisów |
| `Left` / `Right` | Przesuwanie kursora |
| `Home` / `End` | Przejście na początek / koniec wiersza |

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

Zbudowano przy użyciu [Ratatui](https://ratatui.rs/) + [Crossterm](https://github.com/crossterm-rs/crossterm) na asynchronicznym środowisku uruchomieniowym [Tokio](https://tokio.rs/).

## Licencja

[AGPL-3.0](../LICENSE)

Licencja siggy została zmieniona z GPL-3.0 na AGPL-3.0 w ramach przygotowań do natywnego
silnika Signal ([#635](https://github.com/johnsideserf/siggy/issues/635)),
który opiera się na bibliotece [presage](https://github.com/whisperfish/presage) projektu
Whisperfish oraz oficjalnej bibliotece Signal
[libsignal](https://github.com/signalapp/libsignal), obu na licencji AGPL-3.0.

siggy jest niezależnym projektem i nie jest powiązane z Signal Messenger LLC
ani z Signal Foundation, ani przez nie wspierane.
