> This is the Indonesian translation of the siggy README.
> Last updated against English commit: 632002f
> The [English version](../README.md) is authoritative. If this translation has drifted, trust the English.
> This translation is maintainer-provided and awaiting native-speaker review. Corrections welcome - see issue #353.

<p align="center">
  <img src="https://raw.githubusercontent.com/johnsideserf/siggy/master/siggy-banner.png" alt="siggy" width="600">
</p>

<p align="center">
  <a href="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml"><img src="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/johnsideserf/siggy/releases/latest"><img src="https://img.shields.io/github/v/release/johnsideserf/siggy" alt="Rilis"></a>
  <a href="../LICENSE"><img src="https://img.shields.io/github/license/johnsideserf/siggy" alt="Lisensi: AGPL-3.0"></a>
  <a href="https://crates.io/crates/siggy"><img src="https://img.shields.io/crates/v/siggy" alt="crates.io"></a>
  <a href="https://johnsideserf.github.io/siggy/"><img src="https://img.shields.io/badge/docs-siggy-blue" alt="Dokumentasi"></a>
  <a href="https://ko-fi.com/johnsideserf"><img src="https://img.shields.io/badge/Ko--fi-Support%20siggy-ff5e5b?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://x.com/siggyapp"><img src="https://img.shields.io/badge/follow-@siggyapp-000000?logo=x&logoColor=white" alt="Ikuti @siggyapp"></a>
</p>

<p align="center">
  <a href="../README.md">English</a>
  &nbsp;|&nbsp;
  <b>Bahasa Indonesia</b>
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
  <a href="README.ko.md">한국어</a>
  &nbsp;|&nbsp;
  <a href="README.zh-CN.md">简体中文</a>
  &nbsp;|&nbsp;
  <a href="README.zh-TW.md">繁體中文</a>
  &nbsp;|&nbsp;
  <a href="../TRANSLATING.md">Sumbangkan terjemahan</a>
</p>

Klien Signal messenger berbasis terminal dengan nuansa IRC. Memanfaatkan [signal-cli](https://github.com/AsamK/signal-cli) melalui JSON-RPC sebagai backend pesan.

![Tangkapan layar siggy](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## Instalasi

### Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### Binary siap pakai

Unduh rilis terbaru untuk platform Anda dari halaman [Releases](https://github.com/johnsideserf/siggy/releases).

**Linux / macOS** (satu baris perintah):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows** (PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

Kedua skrip ini mengunduh binary rilis terbaru dan memeriksa keberadaan signal-cli.

### Dari crates.io

Membutuhkan Rust 1.90+.

```sh
cargo install siggy
```

### Build dari kode sumber

Atau clone repositori dan lakukan build secara lokal:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## Prasyarat

- [signal-cli](https://github.com/AsamK/signal-cli) sudah terpasang dan dapat diakses melalui PATH (atau dikonfigurasi lewat `signal_cli_path`)
- Akun Signal yang ditautkan sebagai perangkat sekunder (wizard penyiapan akan menanganinya)

## Penggunaan

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

Saat pertama kali dijalankan, wizard penyiapan akan memandu Anda menemukan signal-cli, memasukkan nomor telepon, dan menautkan perangkat Anda melalui kode QR.

## Konfigurasi

Konfigurasi dimuat dari:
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

Semua kolom bersifat opsional. Nilai bawaan `signal_cli_path` adalah `"signal-cli"` (dicari melalui PATH), dan nilai bawaan `download_dir` adalah `~/signal-downloads/`. Di Windows, gunakan path lengkap ke `signal-cli.bat` jika berkas tersebut tidak ada di PATH Anda.

### Gambar inline di dalam tmux

Di luar tmux, siggy otomatis mendeteksi Kitty / iTerm2 / WezTerm / Ghostty dan menampilkan lampiran sebagai gambar piksel native. Di dalam tmux, ada dua hal yang perlu disiapkan karena tmux menyembunyikan terminal luar dari siggy:

1. Atur tmux agar meneruskan escape sequence yang tidak dikenalnya. Membutuhkan tmux 3.3+:

   ```
   set -g allow-passthrough on
   ```

   Versi tmux yang lebih lama menggunakan `set -g allow-passthrough all`.

2. Beri tahu siggy protokol mana yang digunakan terminal luar (deteksi otomatis hanya melihat tmux):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

Jika `SIGGY_IMAGE_PROTOCOL` tidak diatur, deteksi otomatis yang sudah ada akan berjalan (tepat di luar tmux, dan beralih ke halfblock di dalamnya). Sixel diteruskan secara native oleh tmux 3.4+ dan tidak memerlukan variabel lingkungan tersebut.

Untuk pratinjau Sixel yang lebih besar, biarkan `image_mode = "native"` dan naikkan batas
sel terminal di `config.toml`:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## Tema

Buka pemilih tema dengan `/theme` (alias `/t`) atau dari `/settings` > Theme.
Letakkan berkas tema kustom `*.toml` ke direktori tema Anda
(`~/.config/siggy/themes/` di Linux/macOS, `%APPDATA%\siggy\themes\` di
Windows) dan tema tersebut akan muncul di pemilih; lihat
[`themes/custom-theme-template.toml`](../themes/custom-theme-template.toml) sebagai
titik awal yang dilengkapi komentar lengkap.

### Omarchy

Di [Omarchy](https://omarchy.org), siggy langsung mengikuti tema desktop Anda
tanpa pengaturan tambahan -- instalasi baru akan memakai tema apa pun yang sedang Anda gunakan, dan mengganti
tema dengan `omarchy theme set` akan mewarnai ulang siggy dalam sekitar 10 detik tanpa
perlu restart. Pilih tema lain dari `/theme` jika Anda ingin menetapkannya secara permanen.

Inilah sebabnya `config.toml` yang baru berisi `theme = "Omarchy"`: nilai ini tidak
merujuk ke skema warna tertentu, melainkan berarti "ikuti tema desktop". Di komputer
yang tidak memasang Omarchy, pengaturan yang sama cukup kembali ke tema Default
bawaan siggy, jadi nilai ini juga tidak berbahaya di sana (meski tidak terlalu menarik).

Agar pewarnaan ulang terjadi seketika alih-alih dalam 10 detik, Anda dapat memasang
hook theme-set (opsional):

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

Langkah ini sepenuhnya opsional -- siggy sendiri tidak pernah menulis ke `~/.config/omarchy/`,
dan polling latar belakang setiap 10 detik tetap menjaga semuanya tersinkron tanpa hook tersebut.

Pembuat tema dapat menimpa warna turunan siggy dengan menyertakan berkas `siggy.toml`
(dalam format tema milik siggy sendiri) di samping `colors.toml` di direktori tema.

## Fitur

- **Perpesanan** -- Kirim dan terima pesan pribadi maupun pesan grup
- **Lampiran** -- Pratinjau gambar ditampilkan inline sebagai grafik halfblock; lampiran selain gambar ditampilkan sebagai `[attachment: filename]`
- **Tautan yang dapat diklik** -- URL dan path berkas berupa hyperlink OSC 8 (dapat diklik di terminal seperti Windows Terminal, iTerm2, dll.)
- **Indikator mengetik** -- Menampilkan siapa yang sedang mengetik, lengkap dengan nama kontaknya
- **Sinkronisasi pesan** -- Pesan yang dikirim dari ponsel Anda muncul di TUI
- **Penyimpanan permanen** -- Pesan disimpan di SQLite dengan mode WAL; percakapan dan penanda baca tetap ada setelah aplikasi dimulai ulang
- **Pelacakan belum dibaca** -- Jumlah pesan belum dibaca di sidebar, dengan pemisah "pesan baru" di obrolan
- **Notifikasi** -- Bunyi bel terminal saat ada pesan baru (dapat diatur terpisah untuk pesan pribadi/grup, dan bisa dibisukan per obrolan) serta notifikasi desktop tingkat sistem operasi
- **Resolusi kontak** -- Nama diambil dari buku alamat Signal Anda; daftar grup terisi otomatis saat aplikasi dijalankan
- **Reaksi pesan** -- Beri reaksi dengan `r` di mode Normal; pemilih emoji dengan tampilan badge (`👍 2 ❤️ 1`)
- **Balas / kutip** -- Tekan `q` pada pesan yang sedang difokuskan untuk membalas dengan kutipan konteksnya
- **Edit pesan** -- Tekan `e` untuk mengedit pesan yang sudah Anda kirim
- **Hapus pesan** -- Tekan `d` untuk menghapus secara lokal atau jarak jauh (untuk pesan Anda sendiri)
- **Hapus percakapan** -- Gunakan `/delete` untuk menghapus percakapan saat ini secara lokal (sekaligus menolak permintaan pesan yang tertunda)
- **Pencarian pesan** -- `/search <query>` dengan `n`/`N` untuk berpindah antarhasil
- **@mention** -- Ketik `@` di obrolan grup untuk menyebut anggota dengan pelengkapan otomatis
- **Pemilihan pesan** -- Pesan yang difokuskan disorot saat menggulir; `J`/`K` untuk berpindah antarpesan
- **Tanda terima baca** -- Simbol status pada pesan keluar (Mengirim → Terkirim → Diterima → Dibaca → Dilihat)
- **Pesan sementara** -- Mematuhi timer pesan sementara Signal; atur per percakapan dengan `/disappearing`
- **Manajemen grup** -- Buat grup, tambah/hapus anggota, ganti nama, dan keluar dari grup melalui `/group`
- **Permintaan pesan** -- Terima atau hapus pesan dari pengirim yang tidak dikenal
- **Blokir / buka blokir** -- Blokir kontak atau grup dengan `/block` dan `/unblock`
- **Dukungan mouse** -- Klik percakapan di sidebar, gulir pesan, klik untuk memosisikan kursor
- **Tema warna** -- Tema dapat dipilih melalui `/theme` atau `/settings`
- **Wizard penyiapan** -- Panduan saat pertama kali dijalankan, dengan penautan perangkat melalui kode QR
- **Keybinding Vim** -- Pengeditan modal (Normal/Insert) dengan pergerakan kursor lengkap
- **Pelengkapan otomatis perintah** -- Popup pelengkapan dengan Tab untuk perintah garis miring (slash command)
- **Overlay pengaturan** -- Aktifkan/nonaktifkan notifikasi, sidebar, dan gambar inline langsung dari dalam aplikasi
- **Tata letak responsif** -- Sidebar yang dapat diubah ukurannya dan otomatis tersembunyi di terminal yang sempit (<60 kolom)
- **Mode penyamaran** -- `--incognito` menggunakan penyimpanan di memori; tidak ada yang tersimpan setelah keluar
- **Mode demo** -- Coba antarmukanya tanpa signal-cli (`--demo`)
- **Pemeriksaan pembaruan** -- `/update` atau `u` di `/about` menunjukkan apakah ada rilis yang lebih baru beserta perintah untuk memperbaruinya. Hanya satu permintaan ke GitHub saat Anda menekannya, tidak lebih. Deteksi cara instalasi dilakukan sepenuhnya secara lokal

## Perintah

| Perintah | Alias | Deskripsi |
|---|---|---|
| `/join <name>` | `/j` | Beralih ke percakapan berdasarkan nama kontak, nomor, atau grup |
| `/part` | `/p` | Keluar dari percakapan saat ini |
| `/delete` | | Hapus percakapan saat ini (sekaligus menolak permintaan pesan yang tertunda) |
| `/attach` | `/a` | Buka penjelajah berkas untuk melampirkan berkas |
| `/search <query>` | `/s` | Cari pesan di percakapan saat ini (atau semua percakapan) |
| `/sidebar` | `/sb` | Tampilkan/sembunyikan sidebar |
| `/bell [type]` | `/notify` | Aktifkan/nonaktifkan notifikasi (`direct`, `group`, atau keduanya) |
| `/mute [duration]` | | Bisukan/aktifkan kembali suara percakapan saat ini (mis. `1h`, `8h`, `1d`, `1w`) |
| `/block` | | Blokir kontak atau grup saat ini |
| `/unblock` | | Buka blokir kontak atau grup saat ini |
| `/disappearing <dur>` | `/dm` | Atur timer pesan sementara (`off`, `30s`, `5m`, `1h`, `1d`, `1w`) |
| `/group` | `/g` | Buka menu manajemen grup |
| `/theme` | `/t` | Buka pemilih tema |
| `/contacts` | `/c` | Jelajahi kontak yang tersinkron |
| `/settings` | | Buka overlay pengaturan |
| `/lock` | | Kunci sesi |
| `/lock-reset` | | Ganti frasa sandi kunci (memerlukan frasa sandi saat ini) |
| `/help` | `/h` | Tampilkan overlay bantuan |
| `/quit` | `/q` | Keluar dari siggy |

Ketik `/` untuk membuka popup pelengkapan otomatis. Gunakan `Tab` untuk melengkapi dan tombol panah untuk bernavigasi.

Untuk mengirim pesan ke kontak baru: `/join +15551234567` (format E.164).

**Lupa frasa sandi kunci?** Keluar dari siggy (atau hentikan prosesnya) lalu jalankan `siggy --reset-lock`. Perintah ini menghapus hash frasa sandi yang tersimpan dan menampilkan path yang dihapusnya. Perintah `/lock` berikutnya akan menetapkan frasa sandi baru.

## Pintasan Keyboard

Aplikasi ini menggunakan pengeditan modal ala vim dengan dua mode: **Insert** (bawaan) dan **Normal**.

### Global (kedua mode)

| Tombol | Aksi |
|---|---|
| `Ctrl+C` | Jika ada draf: beri peringatan, lalu kosongkan, lalu keluar. Jika kolom pesan kosong, langsung keluar |
| `Tab` / `Shift+Tab` | Percakapan berikutnya / sebelumnya |
| `PgUp` / `PgDn` | Gulir pesan (5 baris) |
| `Ctrl+Left` / `Ctrl+Right` | Ubah ukuran sidebar |

### Mode Normal

Tekan `Esc` untuk masuk ke mode Normal.

| Tombol | Aksi |
|---|---|
| `j` / `k` | Gulir ke bawah / atas 1 baris |
| `J` / `K` | Lompat ke pesan sebelumnya / berikutnya |
| `Ctrl+D` / `Ctrl+U` | Gulir ke bawah / atas setengah halaman |
| `g` / `G` | Gulir ke paling atas / paling bawah |
| `h` / `l` | Gerakkan kursor ke kiri / kanan |
| `w` / `b` | Maju / mundur satu kata |
| `0` / `$` | Awal / akhir baris |
| `x` | Hapus karakter di posisi kursor |
| `D` | Hapus dari kursor sampai akhir |
| `y` / `Y` | Salin isi pesan / seluruh baris |
| `r` | Beri reaksi pada pesan yang difokuskan |
| `q` | Balas / kutip pesan yang difokuskan |
| `e` | Edit pesan terkirim milik sendiri |
| `d` | Hapus pesan (lokal atau jarak jauh) |
| `n` / `N` | Lompat ke hasil pencarian berikutnya / sebelumnya |
| `i` | Masuk ke mode Insert |
| `a` | Masuk ke mode Insert (kursor bergeser 1 ke kanan) |
| `I` / `A` | Masuk ke mode Insert di awal / akhir baris |
| `o` | Masuk ke mode Insert (kosongkan buffer) |
| `/` | Masuk ke mode Insert dengan `/` sudah terketik |

### Mode Insert (bawaan)

| Tombol | Aksi |
|---|---|
| `Esc` | Beralih ke mode Normal |
| `Enter` | Kirim pesan / jalankan perintah |
| `Shift+Enter` / `Alt+Enter` | Sisipkan baris baru (untuk pesan multibaris) |
| `Backspace` / `Delete` | Hapus karakter |
| `Up` / `Down` | Panggil kembali riwayat input |
| `Left` / `Right` | Gerakkan kursor |
| `Home` / `End` | Lompat ke awal / akhir baris |

## Arsitektur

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

Dibangun dengan [Ratatui](https://ratatui.rs/) + [Crossterm](https://github.com/crossterm-rs/crossterm) di atas runtime async [Tokio](https://tokio.rs/).

## Lisensi

[AGPL-3.0](../LICENSE)

siggy berganti lisensi dari GPL-3.0 ke AGPL-3.0 sebagai persiapan untuk mesin
Signal native ([#635](https://github.com/johnsideserf/siggy/issues/635)),
yang dibangun di atas [presage](https://github.com/whisperfish/presage) dari
proyek Whisperfish dan [libsignal](https://github.com/signalapp/libsignal)
resmi milik Signal, keduanya berlisensi AGPL-3.0.

siggy adalah proyek independen dan tidak berafiliasi dengan maupun didukung oleh
Signal Messenger LLC atau Signal Foundation.
