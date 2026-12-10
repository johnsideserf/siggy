<div class="siggy-hero">
  <img class="siggy-hero-logo" src="siggy-logo.png" alt="siggy">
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
