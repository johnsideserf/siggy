<div class="siggy-hero">
  <img class="siggy-hero-logo siggy-logo-light" src="siggy-logo-light.png" alt="siggy">
  <img class="siggy-hero-logo siggy-logo-dark" src="siggy-logo.png" alt="siggy">
  <p class="tagline">A terminal-based Signal messenger client with an IRC aesthetic.</p>
  <p class="lede">siggy wraps <a href="https://github.com/AsamK/signal-cli">signal-cli</a> via
  JSON-RPC, giving you a full-featured messaging interface that runs entirely in your terminal.
  Built with <a href="https://ratatui.rs/">Ratatui</a>,
  <a href="https://github.com/crossterm-rs/crossterm">Crossterm</a> and
  <a href="https://tokio.rs/">Tokio</a>.</p>
  <div class="install"><span class="p">$</span><span>cargo install siggy</span></div>
  <div class="actions">
    <a class="primary" href="user-guide/installation.html">Get started</a>
    <a class="secondary" href="#try-it-without-signal">Try the demo</a>
    <a class="secondary" href="https://github.com/johnsideserf/siggy">GitHub</a>
  </div>
  <!-- README translations, same list and order as the switcher in README.md.
       The docs themselves are English-only (see TRANSLATING.md). -->
  <p class="langs"><span class="langs-label">README in your language:</span>
    <a lang="id" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.id.md">Bahasa Indonesia</a>
    <a lang="cs" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.cs.md">Čeština</a>
    <a lang="da" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.da.md">Dansk</a>
    <a lang="de" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.de.md">Deutsch</a>
    <a lang="es" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.es.md">Español</a>
    <a lang="fr" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.fr.md">Français</a>
    <a lang="it" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.it.md">Italiano</a>
    <a lang="nl" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.nl.md">Nederlands</a>
    <a lang="pl" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.pl.md">Polski</a>
    <a lang="pt-BR" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.pt-BR.md">Português</a>
    <a lang="fi" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.fi.md">Suomi</a>
    <a lang="sv" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.sv.md">Svenska</a>
    <a lang="vi" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.vi.md">Tiếng Việt</a>
    <a lang="tr" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.tr.md">Türkçe</a>
    <a lang="ru" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.ru.md">Русский</a>
    <a lang="uk" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.uk.md">Українська</a>
    <a lang="ar" dir="rtl" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.ar.md">العربية</a>
    <a lang="fa" dir="rtl" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.fa.md">فارسی</a>
    <a lang="hi" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.hi.md">हिन्दी</a>
    <a lang="ja" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.ja.md">日本語</a>
    <a lang="ko" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.ko.md">한국어</a>
    <a lang="zh-CN" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.zh-CN.md">简体中文</a>
    <a lang="zh-TW" href="https://github.com/johnsideserf/siggy/blob/master/translations/README.zh-TW.md">繁體中文</a>
    <span class="langs-note">These docs are in English.</span>
  </p>
</div>

<div class="siggy-shot">
  <div class="bar">siggy — #Rust Devs</div>
  <img src="screenshot.png" alt="siggy showing a group chat with a pinned message, reactions, a link preview and a poll">
</div>

## Why siggy?

- **Lightweight** -- no Electron, no web browser, just your terminal
- **Vim keybindings** -- modal editing with Normal and Insert modes
- **Persistent** -- SQLite-backed message history that survives restarts
- **Private** -- incognito mode for ephemeral sessions with zero disk traces
- **Extensible** -- TOML configuration, slash commands, and a clean module architecture

## Quick start

**From crates.io:**

```sh
cargo install siggy
```

**Linux / macOS:**

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

**Then launch:**

```sh
siggy
```

The setup wizard will guide you through linking your Signal account on first launch.

## Try it without Signal

```sh
siggy --demo
```

Demo mode populates the UI with dummy conversations and messages so you can explore
the interface without a Signal account or signal-cli installed.

## License

[AGPL-3.0](https://github.com/johnsideserf/siggy/blob/master/LICENSE)