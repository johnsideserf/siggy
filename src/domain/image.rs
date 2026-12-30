//! Image rendering, caching, and link-region tracking.
//!
//! Cross-cuts every supported terminal image protocol (`image_protocol`):
//! Kitty graphics (`kitty_*`), iTerm2 inline (`iterm2_crop_cache`),
//! Sixel (`sixel_*`), and a Unicode halfblock fallback. Caches resized
//! PNGs (`native_image_cache`), tracks frame-to-frame visibility for
//! redraw skipping (`prev_visible_images`), and routes background
//! decode work through `image_render_tx` / `image_render_rx`. Also
//! holds the `LinkRegion` list and `link_url_map` used by the
//! post-render OSC 8 hyperlink injector.

use std::collections::{HashMap, HashSet};

use std::sync::mpsc;

use ratatui::style::Color;
use ratatui::text::Line;

pub use crate::config::ImageMode;

use crate::image_render::{ImageProtocol, SixelEncodeSettings};

/// An image visible on screen, for native protocol overlay rendering.
#[derive(PartialEq, Eq)]
pub struct VisibleImage {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    /// Total image height in cells (before viewport clipping).
    pub full_height: u16,
    /// Cells cropped from the top when the image is partially scrolled out.
    pub crop_top: u16,
    pub path: String,
}

/// Result from a background image render task.
pub struct ImageRenderResult {
    pub conv_id: String,
    /// The message it was rendered for. Others can show the same file.
    pub timestamp_ms: i64,
    pub is_preview: bool,
    pub lines: Option<Vec<Line<'static>>>,
    /// The file, as the message refers to it.
    pub path: String,
    /// Pre-encoded PNG for native_image_cache: (path, base64, pixel_w, pixel_h)
    pub pre_native_png: Option<(String, String, u32, u32)>,
    /// Pre-encoded full Sixel for sixel_cache: (path, sixel_string)
    pub pre_sixel: Option<(String, String)>,
    /// Source pixel size of the decoded image, to fill `image_dims` if no
    /// header probe got there first (#767).
    pub dims: Option<(u32, u32)>,
    /// The render decoded a cached thumbnail rather than the original (#788).
    pub from_cache: bool,
    /// The thumbnail the render used or wrote, for the UI thread to index.
    pub thumb: Option<ThumbRecord>,
}

/// A thumbnail a render task used or wrote, for the UI thread to index in
/// `image_thumbs` (#788, see `crate::thumb_cache`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbRecord {
    pub key: String,
    /// The original as the message refers to it (not canonicalized), so
    /// eviction by a message's image path is an exact match.
    pub src_path: String,
    pub bytes: u64,
}

/// A finished thumbnail-cache background task, drained on the UI thread.
pub enum ThumbEvent {
    /// Startup sweep: index rows to drop (file missing, or original gone and
    /// its file already deleted), as seen at `snapshot_ms`.
    Swept {
        snapshot_ms: i64,
        stale: Vec<String>,
    },
    /// `/clearcache` removed this many bytes of files.
    Cleared { freed_bytes: u64 },
}

/// Thumbnail-cache state (#788); the logic lives in `crate::thumb_cache`.
pub struct ThumbCacheState {
    /// This account's cache directory. `None` disables the cache entirely:
    /// incognito, an in-memory DB (demo), and tests unless they set it.
    pub dir: Option<std::path::PathBuf>,
    /// `image_cache` from config.toml (the settings toggle).
    pub enabled: bool,
    /// `image_cache_max_mb`, in bytes.
    pub max_bytes: u64,
    /// Indexed size, refreshed when the settings overlay opens.
    pub size_bytes: Option<u64>,
    /// Results of background sweep / clear tasks.
    pub tx: mpsc::Sender<ThumbEvent>,
    pub rx: mpsc::Receiver<ThumbEvent>,
}

impl Default for ThumbCacheState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            dir: None,
            enabled: true,
            max_bytes: 200 * 1024 * 1024,
            size_bytes: None,
            tx,
            rx,
        }
    }
}

/// Result of a background header-only dimension probe (#767).
pub struct ImageDimsResult {
    pub conv_id: String,
    pub path: String,
    /// `None` when the header couldn't be read.
    pub dims: Option<(u32, u32)>,
}

/// A clickable link region detected in the rendered buffer.
pub struct LinkRegion {
    pub x: u16,
    pub y: u16,
    pub url: String,
    pub text: String,
    /// Display width in terminal columns (may differ from text.len() for Unicode).
    pub width: u16,
    /// Background color from the buffer cell, if non-default (e.g. highlight).
    pub bg: Option<Color>,
}

/// The images a Kitty terminal holds, with their size in cells, least recently
/// shown first. It keeps them while another chat is open, so that switching
/// back needs no new transmission (#768).
#[derive(Default)]
pub struct KittySent(Vec<(u32, u16, u16)>);

impl KittySent {
    /// Kitty has room for 320 MB of pixels per window, and drops images on its
    /// own beyond that. At the default size one takes 1 to 3 MB.
    const CAP: usize = 64;

    /// Whether the terminal has this image in this size. Marks it as shown.
    pub fn show(&mut self, id: u32, cols: u16, rows: u16) -> bool {
        let Some(index) = self.0.iter().position(|sent| *sent == (id, cols, rows)) else {
            return false;
        };
        let sent = self.0.remove(index);
        self.0.push(sent);
        true
    }

    /// Remember a transmission. Returns the images the terminal should free.
    pub fn insert(&mut self, id: u32, cols: u16, rows: u16) -> Vec<u32> {
        // The same id again replaces what the terminal has.
        self.0.retain(|sent| sent.0 != id);
        self.0.push((id, cols, rows));
        let excess = self.0.len().saturating_sub(Self::CAP);
        self.0.drain(..excess).map(|sent| sent.0).collect()
    }

    /// Transmit everything again when it is shown next.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// State for image rendering, caching, and link overlay tracking.
pub struct ImageState {
    /// Image display mode
    pub image_mode: ImageMode,
    /// Show link previews (title, description, thumbnail) for URLs
    pub show_link_previews: bool,
    /// Link regions detected in the last rendered frame
    pub link_regions: Vec<LinkRegion>,
    /// Maps display text to hidden URL for attachment links
    pub link_url_map: HashMap<String, String>,
    /// Detected terminal image protocol (Kitty, iTerm2, Sixel, or Halfblock)
    pub image_protocol: ImageProtocol,
    /// Whether siggy runs inside tmux
    pub in_tmux: bool,
    /// Cell pixel dimensions (width, height) for Sixel encoding
    pub cell_px: (u16, u16),
    /// Maximum attachment preview width in terminal cells
    pub image_max_width: u32,
    /// Maximum link preview thumbnail width in terminal cells
    pub preview_image_max_width: u32,
    /// Maximum preview height in terminal cell rows
    pub image_max_height: u32,
    /// Current chat pane image width cap in terminal cells
    pub render_width_cap: u32,
    /// Sixel palette and dithering options
    pub sixel_encode: SixelEncodeSettings,
    /// Images visible on screen for native protocol overlay (cleared each frame)
    pub visible_images: Vec<VisibleImage>,
    /// Previous scroll offset for Sixel stale pixel detection
    pub sixel_prev_scroll: usize,
    /// Previous frame's visible images, for skipping redundant image redraws
    pub prev_visible_images: Vec<VisibleImage>,
    /// Cache of pre-resized PNGs for native protocol
    pub native_image_cache: HashMap<String, (String, u32, u32)>,
    /// Next Kitty image ID to assign
    pub next_kitty_image_id: u32,
    /// Map from image path to Kitty image ID
    pub kitty_image_ids: HashMap<String, u32>,
    /// Images the terminal has
    pub kitty_sent: KittySent,
    /// Images to transmit this frame
    pub kitty_pending_transmits: Vec<(u32, String, u16, u16)>,
    /// Cache of cropped image base64 for iTerm2
    pub iterm2_crop_cache: HashMap<(String, u16, u16), String>,
    /// Cache of full Sixel-encoded images
    pub sixel_cache: HashMap<String, String>,
    /// Background image render channel (sender)
    pub image_render_tx: mpsc::Sender<ImageRenderResult>,
    /// Background image render channel (receiver)
    pub image_render_rx: mpsc::Receiver<ImageRenderResult>,
    /// In-flight background renders: (conv_id, path, is_preview)
    pub image_render_in_flight: HashSet<(String, String, bool)>,
    /// Cached inputs of the last viewport scan in `ensure_active_images`:
    /// (conv_id, scroll_offset, message_count, image_mode, show_link_previews).
    /// When unchanged and no render just completed, the per-tick scan is
    /// skipped to avoid idle CPU churn (#492).
    pub scan_signature: Option<(String, usize, usize, ImageMode, bool, u32)>,
    /// Background header-probe channel (sender), see [`ImageDimsResult`]
    pub image_dims_tx: mpsc::Sender<ImageDimsResult>,
    /// Background header-probe channel (receiver)
    pub image_dims_rx: mpsc::Receiver<ImageDimsResult>,
    /// Image paths whose dimensions are being probed, or whose probe failed
    /// (kept so an unreadable file isn't re-probed on every scan). A path
    /// leaves the set when its dims land on the message (#767).
    pub image_dims_probed: HashSet<String>,
    /// On-disk thumbnail cache (#788): dir, settings, background results.
    pub thumbs: ThumbCacheState,
}

impl ImageState {
    /// Create a new ImageState with the given render channels.
    pub fn new(
        image_render_tx: mpsc::Sender<ImageRenderResult>,
        image_render_rx: mpsc::Receiver<ImageRenderResult>,
    ) -> Self {
        use crate::image_render;
        let (image_dims_tx, image_dims_rx) = mpsc::channel();
        Self {
            image_mode: ImageMode::Halfblock,
            show_link_previews: true,
            link_regions: Vec::new(),
            link_url_map: HashMap::new(),
            image_protocol: image_render::detect_protocol(),
            in_tmux: image_render::in_tmux(),
            cell_px: image_render::detect_cell_pixel_size(),
            image_max_width: 40,
            preview_image_max_width: 30,
            image_max_height: 30,
            render_width_cap: 0,
            sixel_encode: SixelEncodeSettings::default(),
            visible_images: Vec::new(),
            sixel_prev_scroll: 0,
            prev_visible_images: Vec::new(),
            native_image_cache: HashMap::new(),
            next_kitty_image_id: 1,
            kitty_image_ids: HashMap::new(),
            kitty_sent: KittySent::default(),
            kitty_pending_transmits: Vec::new(),
            iterm2_crop_cache: HashMap::new(),
            sixel_cache: HashMap::new(),
            image_render_tx,
            image_render_rx,
            image_render_in_flight: HashSet::new(),
            scan_signature: None,
            image_dims_tx,
            image_dims_rx,
            image_dims_probed: HashSet::new(),
            thumbs: ThumbCacheState::default(),
        }
    }

    /// Width cap in cells the background render uses for an attachment
    /// (`is_preview = false`) or a link preview thumbnail: the configured max,
    /// narrowed to the chat pane (`render_width_cap`, 0 = not drawn yet). The
    /// chat pane sizes its placeholders with the same number (#767).
    pub fn effective_max_width(&self, is_preview: bool) -> u32 {
        let pane_width_cap = if self.render_width_cap > 0 {
            self.render_width_cap
        } else {
            self.image_max_width
        };
        let configured = if is_preview {
            self.preview_image_max_width
        } else {
            self.image_max_width
        };
        configured.min(pane_width_cap).max(1)
    }

    /// Bound the encode caches so they can't grow without limit (#492). Called
    /// once per frame. At these caps anything evicted is off-screen and
    /// regenerates lazily via the background render path, so a crude cap (rather
    /// than true LRU) is enough and avoids per-insert bookkeeping. Sixel strings
    /// are large (0.5-3MB each) so that cache gets a smaller entry budget.
    pub fn enforce_cache_caps(&mut self) {
        const NATIVE_CACHE_CAP: usize = 256;
        const ITERM2_CACHE_CAP: usize = 256;
        const SIXEL_CACHE_CAP: usize = 64;
        cap_map(&mut self.native_image_cache, NATIVE_CACHE_CAP);
        cap_map(&mut self.iterm2_crop_cache, ITERM2_CACHE_CAP);
        cap_map(&mut self.sixel_cache, SIXEL_CACHE_CAP);
    }
}

/// Drop arbitrary entries from `map` until it holds at most `cap`. A no-op when
/// already within budget. Eviction order is unspecified (HashMap iteration); at
/// the call sites' caps the working set is far smaller than `cap`, so only stale
/// off-screen entries are ever removed.
fn cap_map<K: Eq + std::hash::Hash + Clone, V>(map: &mut HashMap<K, V>, cap: usize) {
    if map.len() <= cap {
        return;
    }
    let excess = map.len() - cap;
    let victims: Vec<K> = map.keys().take(excess).cloned().collect();
    for k in victims {
        map.remove(&k);
    }
}

#[cfg(test)]
mod tests {
    use super::{KittySent, cap_map};
    use std::collections::HashMap;

    #[test]
    fn cap_map_is_noop_within_budget() {
        let mut m: HashMap<u32, u32> = (0..5).map(|i| (i, i)).collect();
        cap_map(&mut m, 10);
        assert_eq!(m.len(), 5);
    }

    #[test]
    fn cap_map_trims_to_cap() {
        let mut m: HashMap<u32, u32> = (0..100).map(|i| (i, i)).collect();
        cap_map(&mut m, 16);
        assert_eq!(m.len(), 16);
    }

    #[test]
    fn cap_map_exact_cap_unchanged() {
        let mut m: HashMap<u32, u32> = (0..8).map(|i| (i, i)).collect();
        cap_map(&mut m, 8);
        assert_eq!(m.len(), 8);
    }

    #[test]
    fn kitty_images_are_sent_once_per_size() {
        let mut sent = KittySent::default();
        assert!(!sent.show(1, 40, 20));
        assert!(sent.insert(1, 40, 20).is_empty());
        assert!(sent.show(1, 40, 20));
        assert!(!sent.show(1, 30, 15), "the pane got narrower");
        assert!(sent.insert(1, 30, 15).is_empty());
        assert!(!sent.show(1, 40, 20));
        sent.clear();
        assert!(!sent.show(1, 30, 15));
    }

    #[test]
    fn kitty_frees_the_image_not_shown_for_longest() {
        let mut sent = KittySent::default();
        for id in 1..=64 {
            assert!(sent.insert(id, 40, 20).is_empty());
        }
        assert!(sent.show(1, 40, 20));
        assert_eq!(sent.insert(65, 40, 20), [2]);
        assert!(sent.show(1, 40, 20) && !sent.show(2, 40, 20));
    }
}
