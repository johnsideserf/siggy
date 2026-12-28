//! On-disk image thumbnail cache (#788).
//!
//! Decoding a phone photo costs 30-90 ms, and without a cache every visible
//! image is decoded again on each start. For each (original image, render
//! caps) this keeps a PNG of the EXIF-oriented original, downscaled to the
//! largest size any render of it needs: `fit(src, cap_w * 8, cap_h * 16)`
//! (the native protocols use 8x16 px per cell, halfblock fewer). The render
//! task decodes that small PNG instead of the original.
//!
//! Layout: one directory per account, `<cache_dir>/siggy/thumbs/<scope>/`,
//! where `<scope>` is a short hash of the account's DB path (never the phone
//! number). Files are `<key>.png`, where `key` hashes the original's
//! canonical path, size, mtime and the caps, so editing the original yields
//! a new key and the old file becomes an orphan the startup sweep removes.
//! Directories are 0700 and files 0600 on Unix, created on first write.
//!
//! Who decides what: the file system is the truth for hits (the render task
//! checks `<key>.png` exists); the per-account DB table `image_thumbs` is the
//! LRU order and size total, and maps originals to their thumbnails so they
//! can be evicted with the message. Only the UI thread touches the DB; all
//! file work runs in `spawn_blocking`, and results come back over
//! [`ThumbCacheState::rx`], drained by `App::ensure_active_images`.
//!
//! Never read or written in incognito or when `image_cache = false`.
//! Eviction (message expired, deleted, conversation deleted) runs whenever
//! the account has a cache dir, even with the cache turned off, because it
//! only ever deletes our own copies.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use image::{DynamicImage, GenericImageView};

use crate::app::App;
use crate::attachment_path::ReceivedDirs;
use crate::db::ThumbRow;
pub use crate::domain::{ThumbEvent, ThumbRecord};
use crate::image_render;

/// Bumped whenever the thumbnail content changes for the same inputs (filter,
/// size rule, format), so old files stop matching and age out.
pub const FORMAT_VERSION: u32 = 1;

/// Eviction trims the cache to this share of the cap, so it doesn't run
/// again on the very next write.
const EVICT_TARGET_PERCENT: u128 = 90;

const MIB: u64 = 1024 * 1024;

/// `image_cache_max_mb` as bytes.
pub fn mb_to_bytes(mb: u64) -> u64 {
    mb.saturating_mul(MIB)
}

/// "12.3 MB" for a byte count.
pub fn format_mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / MIB as f64)
}

/// What a render task decoded.
pub struct Decoded {
    /// The image to render from: the thumbnail when the cache is in use,
    /// otherwise the full original.
    pub img: DynamicImage,
    /// Pixel size of the (oriented) original. Renders size their output
    /// from this, so a thumbnail takes exactly the cells the original would.
    pub src_dims: (u32, u32),
    /// True when `img` came from an existing thumbnail file.
    pub from_cache: bool,
    pub record: Option<ThumbRecord>,
}

// --- keys and paths ---

/// 128-bit FNV-1a. Not cryptographic: the key only has to be stable and
/// collision-free in practice across one account's images, and this keeps
/// the cache free of a new dependency.
fn fnv1a128(parts: &[&[u8]]) -> u128 {
    const OFFSET: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013B;
    let mut h = OFFSET;
    for part in parts {
        // Length-prefix each part so ("ab","c") and ("a","bc") differ.
        for b in (part.len() as u64).to_le_bytes().iter().chain(part.iter()) {
            h ^= *b as u128;
            h = h.wrapping_mul(PRIME);
        }
    }
    h
}

/// The cache directory of the account whose DB lives at `db_path`, under
/// `cache_root` (normally `dirs::cache_dir()`).
pub fn account_dir(cache_root: &Path, db_path: &Path) -> PathBuf {
    let scope = fnv1a128(&[db_path.as_os_str().as_encoded_bytes()]);
    let scope = format!("{scope:032x}");
    cache_root.join("siggy").join("thumbs").join(&scope[..16])
}

/// [`account_dir`] under the platform cache dir (`~/.cache` on Linux).
/// Pure path arithmetic: nothing is created until the first write.
pub fn default_dir(db_path: &Path) -> Option<PathBuf> {
    Some(account_dir(&dirs::cache_dir()?, db_path))
}

/// Cache key of `src` rendered under `cap_w` x `cap_h` cells. Stats and
/// canonicalizes the file, so call it off the UI thread. `None` when the
/// original can't be read.
pub fn thumb_key(src: &Path, cap_w: u32, cap_h: u32) -> Option<String> {
    let canon = std::fs::canonicalize(src).ok()?;
    let meta = std::fs::metadata(&canon).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let h = fnv1a128(&[
        b"siggy-thumb",
        &FORMAT_VERSION.to_le_bytes(),
        canon.as_os_str().as_encoded_bytes(),
        &meta.len().to_le_bytes(),
        &mtime_ns.to_le_bytes(),
        &cap_w.to_le_bytes(),
        &cap_h.to_le_bytes(),
    ]);
    Some(format!("{h:032x}"))
}

/// Path of the thumbnail file for `key`.
pub fn thumb_file(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.png"))
}

/// Pixel size of the thumbnail of a `src_w` x `src_h` original:
/// `fit(src, cap_w * 8, cap_h * 16)`, aspect kept, never upscaled.
pub fn thumb_dims(src_w: u32, src_h: u32, cap_w: u32, cap_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (src_w, src_h);
    }
    let max_w = cap_w.max(1).saturating_mul(8);
    let max_h = cap_h.max(1).saturating_mul(16);
    let scale = f64::min(max_w as f64 / src_w as f64, max_h as f64 / src_h as f64).min(1.0);
    let w = ((src_w as f64 * scale).round() as u32).max(1);
    let h = ((src_h as f64 * scale).round() as u32).max(1);
    (w, h)
}

/// Downscale an oriented original to its thumbnail (Triangle filter, the
/// same filter the renders use).
pub fn make_thumb(img: DynamicImage, cap_w: u32, cap_h: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    let (tw, th) = thumb_dims(w, h, cap_w, cap_h);
    if (tw, th) == (w, h) {
        return img;
    }
    img.resize_exact(tw, th, image::imageops::FilterType::Triangle)
}

// --- the render task side (blocking thread) ---

/// Decode `path` for rendering under `cap_w` x `cap_h` cells, through the
/// cache in `cache_dir` when given (it is `None` in incognito or when the
/// cache is off: then the original is decoded and nothing is written).
///
/// Hit: decode `<key>.png`. Miss: decode the original once, downscale it to
/// the thumbnail, write that, and render from it. Blocking file I/O.
pub fn decode_for_render(
    path: &str,
    cache_dir: Option<&Path>,
    cap_w: u32,
    cap_h: u32,
) -> Option<Decoded> {
    let src = Path::new(path);
    let plain = || {
        image_render::decode_image_limited(src).map(|img| Decoded {
            src_dims: img.dimensions(),
            img,
            from_cache: false,
            record: None,
        })
    };
    let Some(dir) = cache_dir else {
        return plain();
    };
    let Some(key) = thumb_key(src, cap_w, cap_h) else {
        return plain();
    };
    let file = thumb_file(dir, &key);
    if file.is_file() {
        // An unreadable thumbnail (evicted in between, or corrupt) falls
        // through to the original and is rewritten.
        if let Some(img) = image_render::decode_image_limited(&file) {
            let src_dims = image_render::probe_image_dims(src).unwrap_or(img.dimensions());
            let bytes = std::fs::metadata(&file).map_or(0, |m| m.len());
            return Some(Decoded {
                img,
                src_dims,
                from_cache: true,
                record: Some(ThumbRecord {
                    key,
                    src_path: path.to_string(),
                    bytes,
                }),
            });
        }
    }
    let full = image_render::decode_image_limited(src)?;
    let src_dims = full.dimensions();
    let img = make_thumb(full, cap_w, cap_h);
    let record = write_thumb(dir, &key, &img).map(|bytes| ThumbRecord {
        key,
        src_path: path.to_string(),
        bytes,
    });
    Some(Decoded {
        img,
        src_dims,
        from_cache: false,
        record,
    })
}

/// Create the cache dir (0700 on Unix) if needed.
fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Write `img` as `<dir>/<key>.png` (0600 on Unix), atomically: a
/// temporary file renamed into place, so a concurrent reader never sees a
/// partial PNG. Returns the file size, or `None` if anything failed.
pub fn write_thumb(dir: &Path, key: &str, img: &DynamicImage) -> Option<u64> {
    use std::io::Write;
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    let result = (|| -> std::io::Result<()> {
        ensure_dir(dir)?;
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let tmp = dir.join(format!("{key}.{}-{nonce}.tmp", std::process::id()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let written = (|| {
            let mut f = opts.open(&tmp)?;
            f.write_all(&png)?;
            std::fs::rename(&tmp, thumb_file(dir, key))
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written
    })();
    match result {
        Ok(()) => Some(png.len() as u64),
        Err(e) => {
            crate::debug_log::logf(format_args!("thumb cache: write {key}: {e}"));
            None
        }
    }
}

/// Delete the thumbnail files of `keys`; returns the bytes freed.
pub fn remove_files(dir: &Path, keys: &[String]) -> u64 {
    let mut freed = 0;
    for key in keys {
        let file = thumb_file(dir, key);
        let len = std::fs::metadata(&file).map_or(0, |m| m.len());
        if std::fs::remove_file(&file).is_ok() {
            freed += len;
        }
    }
    freed
}

/// Is `name` a file this module writes (`<key>.png` or a temp file)?
fn is_cache_file_name(name: &str) -> bool {
    name.ends_with(".png") || name.ends_with(".tmp")
}

/// The startup sweep's file work. Given the index `rows` as `(key,
/// src_path)` at `snapshot`, returns the keys whose rows must go:
/// (a) the file is missing, or (c) the original no longer exists (its file
/// is deleted here). An original that is neither on this computer nor in
/// one of the `received` directories counts as gone and is not looked up.
/// Also (b) deletes files in `dir` that no row names, unless they changed
/// after `snapshot` (a render may have just written one and not indexed it
/// yet).
pub(crate) fn sweep_files(
    dir: &Path,
    rows: &[(String, String)],
    snapshot: SystemTime,
    received: &ReceivedDirs,
) -> Vec<String> {
    let mut stale = Vec::new();
    let mut live: HashSet<String> = HashSet::new();
    for (key, src) in rows {
        let file = thumb_file(dir, key);
        if !file.is_file() {
            stale.push(key.clone());
        } else if !(received.may_use(src, true) && Path::new(src).exists()) {
            let _ = std::fs::remove_file(&file);
            stale.push(key.clone());
        } else {
            live.insert(format!("{key}.png"));
        }
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return stale;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if live.contains(&name) || !is_cache_file_name(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let old = meta.modified().is_ok_and(|m| m <= snapshot);
        if meta.is_file() && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    stale
}

/// Delete every cache file in `dir`; returns the bytes freed.
pub fn clear_dir(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut freed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_cache_file_name(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() && std::fs::remove_file(entry.path()).is_ok() {
            freed += meta.len();
        }
    }
    freed
}

/// LRU victims: with `rows` least recently used first, the keys to drop so
/// the total gets to at most 90% of `max_bytes`. Empty while within the cap.
pub fn lru_victims(rows: &[ThumbRow], max_bytes: u64) -> Vec<String> {
    let total: u64 = rows.iter().map(|r| r.bytes).sum();
    if total <= max_bytes {
        return Vec::new();
    }
    let target = (max_bytes as u128 * EVICT_TARGET_PERCENT / 100) as u64;
    let mut remaining = total;
    let mut victims = Vec::new();
    for row in rows {
        if remaining <= target {
            break;
        }
        remaining = remaining.saturating_sub(row.bytes);
        victims.push(row.key.clone());
    }
    victims
}

/// Every image path an in-memory message shows: its attachment image and
/// its link-preview image.
pub fn message_image_paths(m: &crate::app::DisplayMessage, out: &mut Vec<String>) {
    out.extend(m.image_path.iter().cloned());
    out.extend(m.preview_image_path.iter().cloned());
    out.extend(m.preview.as_ref().and_then(|p| p.image_path.clone()));
}

/// Run file work off the UI thread. Inside a Tokio runtime (always, in the
/// app) it goes to the blocking pool; synchronous unit tests without a
/// runtime (e.g. the #787 expiry tests) run it inline.
fn run_blocking(f: impl FnOnce() + Send + 'static) {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::spawn_blocking(f);
    } else {
        f();
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// --- the UI thread side ---

impl App {
    /// The cache dir a render may read and write, or `None` when the cache
    /// must not be touched: incognito, turned off, or no account dir.
    pub(crate) fn thumb_cache_dir(&self) -> Option<PathBuf> {
        let t = &self.image.thumbs;
        if self.incognito || !t.enabled {
            return None;
        }
        t.dir.clone()
    }

    /// Index thumbnails that render tasks used or wrote, then apply the cap.
    pub(crate) fn record_thumbs(&mut self, records: Vec<ThumbRecord>) {
        if records.is_empty() || self.thumb_cache_dir().is_none() {
            return;
        }
        let now = now_ms();
        for r in &records {
            if let Err(e) = self.db.thumb_touch(&r.key, &r.src_path, r.bytes, now) {
                crate::debug_log::logf(format_args!("thumb_touch: {e}"));
            }
        }
        self.enforce_thumb_cap();
    }

    /// Drop thumbnails a render produced for a message that is gone by the
    /// time the result arrived (rows now, files in the background).
    pub(crate) fn discard_thumbs(&mut self, records: Vec<ThumbRecord>) {
        let Some(dir) = self.image.thumbs.dir.clone() else {
            return;
        };
        if records.is_empty() {
            return;
        }
        let keys: Vec<String> = records.into_iter().map(|r| r.key).collect();
        if let Err(e) = self.db.thumb_delete(&keys) {
            crate::debug_log::logf(format_args!("thumb_delete: {e}"));
        }
        run_blocking(move || {
            remove_files(&dir, &keys);
        });
    }

    /// Over the size cap: drop the least recently used rows until the total
    /// is under 90% of it, and delete their files in the background.
    pub(crate) fn enforce_thumb_cap(&mut self) {
        let Some(dir) = self.image.thumbs.dir.clone() else {
            return;
        };
        let max = self.image.thumbs.max_bytes;
        if self.db.thumb_total_bytes().is_ok_and(|total| total <= max) {
            return;
        }
        let rows = match self.db.thumb_rows_lru() {
            Ok(rows) => rows,
            Err(e) => {
                crate::debug_log::logf(format_args!("thumb_rows_lru: {e}"));
                return;
            }
        };
        let victims = lru_victims(&rows, max);
        if victims.is_empty() {
            return;
        }
        if let Err(e) = self.db.thumb_delete(&victims) {
            crate::debug_log::logf(format_args!("thumb_delete: {e}"));
            return;
        }
        run_blocking(move || {
            remove_files(&dir, &victims);
        });
    }

    /// Evict every thumbnail of the originals in `paths` (rows now, files in
    /// the background). Called when the messages showing them expire or are
    /// deleted. Runs even with the cache turned off: it only deletes our
    /// own copies.
    pub(crate) fn evict_thumbs_for(&mut self, paths: &[String]) {
        let Some(dir) = self.image.thumbs.dir.clone() else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        // Match the path as stored and in the slash form attachment cleanup
        // compares with (#787).
        let mut forms: Vec<String> = Vec::with_capacity(paths.len() * 2);
        for p in paths {
            if p.is_empty() {
                continue;
            }
            forms.push(p.clone());
            let slash = p.replace('\\', "/");
            if slash != *p {
                forms.push(slash);
            }
        }
        forms.sort();
        forms.dedup();
        let keys = match self.db.thumb_take_by_src(&forms) {
            Ok(keys) => keys,
            Err(e) => {
                crate::debug_log::logf(format_args!("thumb_take_by_src: {e}"));
                return;
            }
        };
        if !keys.is_empty() {
            run_blocking(move || {
                remove_files(&dir, &keys);
            });
        }
    }

    /// [`Self::evict_thumbs_for`] every image a set of message rows refers
    /// to, given as `(body, link_preview)`.
    pub(crate) fn evict_thumbs_for_rows(&mut self, rows: &[(String, Option<String>)]) {
        if self.image.thumbs.dir.is_none() {
            return;
        }
        let mut paths = Vec::new();
        for (body, link_preview) in rows {
            crate::attachment_cleanup::row_file_paths(body, link_preview.as_deref(), &mut paths);
        }
        self.evict_thumbs_for(&paths);
    }

    /// Startup sweep, once after `load_from_db`: drop index rows whose file
    /// is gone, stray files with no row, and thumbnails whose original no
    /// longer exists, then apply the cap. File work in the background; the
    /// verdicts come back as [`ThumbEvent::Swept`].
    pub(crate) fn start_thumb_sweep(&mut self) {
        let Some(dir) = self.image.thumbs.dir.clone() else {
            return;
        };
        if self.incognito {
            return;
        }
        let rows: Vec<(String, String)> = match self.db.thumb_rows_lru() {
            Ok(rows) => rows.into_iter().map(|r| (r.key, r.src_path)).collect(),
            Err(e) => {
                crate::debug_log::logf(format_args!("thumb sweep: {e}"));
                return;
            }
        };
        let snapshot_ms = now_ms();
        let snapshot = SystemTime::now();
        let tx = self.image.thumbs.tx.clone();
        let received = ReceivedDirs::new(&self.media.download_dir);
        run_blocking(move || {
            let stale = sweep_files(&dir, &rows, snapshot, &received);
            let _ = tx.send(ThumbEvent::Swept { snapshot_ms, stale });
        });
    }

    /// `/clearcache`: drop this account's index rows now and delete its
    /// files in the background; the status line reports the freed size
    /// when that finishes.
    pub(crate) fn clear_thumb_cache(&mut self) {
        let Some(dir) = self.image.thumbs.dir.clone() else {
            self.status_message = "No image cache in this session".to_string();
            return;
        };
        if let Err(e) = self.db.thumb_clear() {
            crate::debug_log::logf(format_args!("thumb_clear: {e}"));
        }
        self.image.thumbs.size_bytes = Some(0);
        self.status_message = "Clearing image cache...".to_string();
        let tx = self.image.thumbs.tx.clone();
        run_blocking(move || {
            let freed_bytes = clear_dir(&dir);
            let _ = tx.send(ThumbEvent::Cleared { freed_bytes });
        });
    }

    /// Re-read the indexed size for the settings overlay label.
    pub(crate) fn refresh_thumb_cache_size(&mut self) {
        self.image.thumbs.size_bytes = if self.image.thumbs.dir.is_some() {
            self.db.thumb_total_bytes().ok()
        } else {
            None
        };
    }

    /// Apply finished background sweep / clear results. Returns true if
    /// anything visible changed.
    pub(crate) fn drain_thumb_events(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.image.thumbs.rx.try_recv() {
            match event {
                ThumbEvent::Swept { snapshot_ms, stale } => {
                    if let Err(e) = self.db.thumb_delete_unused_since(&stale, snapshot_ms) {
                        crate::debug_log::logf(format_args!("thumb sweep delete: {e}"));
                    }
                    self.enforce_thumb_cap();
                }
                ThumbEvent::Cleared { freed_bytes } => {
                    self.status_message =
                        format!("Image cache cleared ({} freed)", format_mb(freed_bytes));
                    changed = true;
                }
            }
        }
        changed
    }
}

#[cfg(test)]
#[path = "thumb_cache_tests.rs"]
mod tests;
