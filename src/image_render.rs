//! Terminal image rendering across protocols.
//!
//! Detects the host terminal's image protocol ([`ImageProtocol`]: Kitty,
//! iTerm2, Sixel, or Halfblock fallback) and provides encoders for each:
//! [`encode_native_png`] for Kitty/iTerm2, [`encode_sixel`] for Sixel, and
//! [`render_image`] for Unicode halfblock approximation.

use std::io::Cursor;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use image::{DynamicImage, GenericImageView, ImageReader, Limits};
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

/// Terminal image display protocol.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ImageProtocol {
    /// Kitty Graphics Protocol (Kitty, Ghostty)
    Kitty,
    /// iTerm2 Inline Images Protocol (iTerm2, WezTerm)
    Iterm2,
    /// Sixel (Windows Terminal, foot, mlterm, xterm)
    Sixel,
    /// Unicode halfblock fallback (universal)
    Halfblock,
}

/// Quality settings for Sixel encoding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SixelEncodeSettings {
    /// Maximum colors in the generated Sixel palette.
    pub max_colors: u16,
    /// Floyd-Steinberg error diffusion strength.
    pub diffusion: f32,
}

impl Default for SixelEncodeSettings {
    fn default() -> Self {
        Self {
            max_colors: 256,
            diffusion: 0.875,
        }
    }
}

/// Detect the best available image protocol by checking environment variables.
///
/// Honors an explicit `SIGGY_IMAGE_PROTOCOL` override
/// (`kitty` | `iterm2` | `sixel` | `halfblock`) which is most useful inside
/// tmux, where `TERM_PROGRAM` becomes `tmux` and `KITTY_WINDOW_ID` is not
/// propagated by default.
pub fn detect_protocol() -> ImageProtocol {
    if let Ok(p) = std::env::var("SIGGY_IMAGE_PROTOCOL") {
        match p.trim().to_ascii_lowercase().as_str() {
            "kitty" => return ImageProtocol::Kitty,
            "iterm2" | "iterm" => return ImageProtocol::Iterm2,
            "sixel" => return ImageProtocol::Sixel,
            "halfblock" | "none" => return ImageProtocol::Halfblock,
            _ => {}
        }
    }
    if std::env::var("KITTY_WINDOW_ID").is_ok() {
        return ImageProtocol::Kitty;
    }
    if let Ok(term) = std::env::var("TERM_PROGRAM") {
        match term.as_str() {
            "ghostty" => return ImageProtocol::Kitty,
            "iTerm.app" | "WezTerm" => return ImageProtocol::Iterm2,
            _ => {}
        }
    }
    if std::env::var("WT_SESSION").is_ok() {
        return ImageProtocol::Sixel;
    }
    ImageProtocol::Halfblock
}

/// Returns true if running inside a tmux session.
pub fn in_tmux() -> bool {
    std::env::var("TMUX").is_ok_and(|v| !v.is_empty())
}

/// Wrap a terminal escape sequence in tmux's DCS passthrough envelope.
///
/// tmux 3.3+ with `set -g allow-passthrough on` (or `all`) will unwrap this
/// and forward the inner bytes to the outer terminal. Every inner ESC
/// (0x1B) byte is doubled so tmux's parser does not terminate the DCS early.
pub fn wrap_for_tmux(seq: &str) -> String {
    let mut out = String::with_capacity(seq.len() + 16);
    out.push_str("\x1bPtmux;");
    for c in seq.chars() {
        if c == '\x1b' {
            out.push_str("\x1b\x1b");
        } else {
            out.push(c);
        }
    }
    out.push_str("\x1b\\");
    out
}

/// Largest input dimension we'll attempt to decode. Anything over this is
/// treated as a broken / hostile image and silently skipped. See issue #408.
const MAX_INPUT_DIM: u32 = 8192;

/// Upper bound on background image renders in flight at once (#767).
///
/// One per available core, clamped to 2..=6: at least two so a slow image
/// can't stall the queue, at most six because each task holds a fully decoded
/// image (~36 MB for a 12 MP photo). Measured on 16 cores with 12 such photos:
/// 6 and 8 finish in the same time, 8 adds ~90 MB of peak memory. Computed once.
pub fn max_render_concurrency() -> usize {
    static CAP: OnceLock<usize> = OnceLock::new();
    *CAP.get_or_init(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 6)
    })
}

/// Decode an image file, guessing the format from its contents, refusing any
/// image wider or taller than `MAX_INPUT_DIM`.
///
/// The size cap is defensive: a pathological link-preview og:image (e.g. a
/// 30000×30000 promotional poster) can pin a `spawn_blocking` thread for
/// minutes inside the resize step. See issue #408. Decode once and pass the
/// result to [`render_halfblock_from_image`] / [`encode_native_png_from_image`]
/// rather than decoding per output (#767).
pub fn decode_image_limited(path: &Path) -> Option<DynamicImage> {
    let start = Instant::now();
    crate::debug_log::logf(format_args!("decode_image start: path={}", path.display()));

    let mut reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_INPUT_DIM);
    limits.max_image_height = Some(MAX_INPUT_DIM);
    reader.limits(limits);
    // Decode through the decoder (not `reader.decode()`) so the EXIF
    // orientation can be read and applied: phone photos are often stored
    // sideways with a rotation tag (#792). The limits still apply, and
    // MAX_INPUT_DIM is the same on both axes, so rotating can't exceed it.
    use image::ImageDecoder;
    let decoded = reader.into_decoder().and_then(|mut decoder| {
        let orientation = decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut img = DynamicImage::from_decoder(decoder)?;
        img.apply_orientation(orientation);
        Ok(img)
    });
    let img = match decoded {
        Ok(img) => img,
        Err(e) => {
            crate::debug_log::logf(format_args!(
                "render_image decode failed: path={} err={e} elapsed_ms={}",
                path.display(),
                start.elapsed().as_millis()
            ));
            return None;
        }
    };

    let elapsed_ms = start.elapsed().as_millis();
    let (w, h) = img.dimensions();
    crate::debug_log::logf(format_args!(
        "decode_image done: path={} elapsed_ms={elapsed_ms} src={w}x{h}",
        path.display()
    ));
    if elapsed_ms > SLOW_DECODE_WARN_MS {
        // Always-on warning regardless of --debug: a pathologically slow
        // decode is the symptom of a hostile or broken file, and the user
        // needs the path + size to triage even without opting into the
        // full debug log. See issue #444.
        crate::debug_log::warnf(format_args!(
            "slow image decode: path={} elapsed_ms={elapsed_ms} src={w}x{h}",
            path.display()
        ));
    }
    Some(img)
}

/// Pre-resize an image and encode as PNG for native terminal protocol rendering.
///
/// Returns `(base64_data, pixel_width, pixel_height)` sized to look good at the
/// given cell dimensions. Assumes ~8px per cell width and ~16px per cell height.
/// Returns `None` if the file can't be decoded or exceeds `MAX_INPUT_DIM`.
pub fn encode_native_png(
    path: &Path,
    cell_width: u32,
    cell_height: u32,
) -> Option<(String, u32, u32)> {
    let img = decode_image_limited(path)?;
    encode_native_png_from_image(&img, cell_width, cell_height)
}

/// [`encode_native_png`] for an already-decoded image.
pub fn encode_native_png_from_image(
    img: &DynamicImage,
    cell_width: u32,
    cell_height: u32,
) -> Option<(String, u32, u32)> {
    encode_native_png_sized(img, img.dimensions(), cell_width, cell_height)
}

/// [`encode_native_png_from_image`] with the output size computed from
/// `src_dims` rather than `img`'s own size. A cached thumbnail (#788) is a
/// rounded downscale of the original, so sizing from the original's dims
/// keeps the output exactly as large as rendering the original would.
pub fn encode_native_png_sized(
    img: &DynamicImage,
    src_dims: (u32, u32),
    cell_width: u32,
    cell_height: u32,
) -> Option<(String, u32, u32)> {
    let (orig_w, orig_h) = src_dims;
    if orig_w == 0 || orig_h == 0 || img.width() == 0 || img.height() == 0 {
        return None;
    }

    // Target pixel dimensions based on typical cell size
    let target_w = cell_width * 8;
    let target_h = cell_height * 16;

    let scale = f64::min(
        target_w as f64 / orig_w as f64,
        target_h as f64 / orig_h as f64,
    )
    .min(1.0);

    let new_w = ((orig_w as f64 * scale).round() as u32).max(1);
    let new_h = ((orig_h as f64 * scale).round() as u32).max(1);

    let resized = img.resize_exact(new_w, new_h, image::imageops::FilterType::Triangle);

    let mut buf = Cursor::new(Vec::new());
    resized.write_to(&mut buf, image::ImageFormat::Png).ok()?;

    use base64::Engine;
    Some((
        base64::engine::general_purpose::STANDARD.encode(buf.into_inner()),
        new_w,
        new_h,
    ))
}

/// Detect the pixel dimensions of a single terminal cell.
///
/// Tries `crossterm::terminal::window_size()` (pixel dimensions ÷ cell grid).
/// Falls back to a platform-specific default: 10×20 for Windows Terminal
/// (typical Cascadia Code at default DPI), 8×16 elsewhere.
pub fn detect_cell_pixel_size() -> (u16, u16) {
    if let Ok(ws) = crossterm::terminal::window_size()
        && ws.width > 0
        && ws.height > 0
        && ws.columns > 0
        && ws.rows > 0
    {
        return (ws.width / ws.columns, ws.height / ws.rows);
    }
    if std::env::var("WT_SESSION").is_ok() {
        (10, 20) // Windows Terminal with Cascadia Code at typical DPI
    } else {
        (8, 16)
    }
}

/// Encode a pre-sized image as a Sixel DCS string (CPU-bound).
///
/// Decodes the base64 PNG, resizes down to the target cell area if needed, and
/// Sixel-encodes. Designed to run on a blocking thread via `spawn_blocking`.
/// The input PNG is already capped to the inline preview dimensions; do not
/// upscale it here or a bad cell-pixel override can make the Sixel overlay
/// much larger than the text-cell placeholder.
pub fn encode_sixel(
    b64_png: &str,
    width_cells: u16,
    height_cells: u16,
    cell_px: (u16, u16),
    settings: SixelEncodeSettings,
) -> Option<String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64_png)
        .ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }

    let target_w = (width_cells as u32 * cell_px.0 as u32).max(1);
    let target_h = (height_cells as u32 * cell_px.1 as u32).max(1);

    let scale = f64::min(target_w as f64 / w as f64, target_h as f64 / h as f64).min(1.0);
    let new_w = ((w as f64 * scale).round() as u32).max(1);
    let new_h = ((h as f64 * scale).round() as u32).max(1);

    let resized = img.resize_exact(new_w, new_h, image::imageops::FilterType::Triangle);
    let rgba = resized.to_rgba8().into_raw();
    let opts = icy_sixel::EncodeOptions {
        max_colors: settings.max_colors.clamp(2, 256),
        diffusion: settings.diffusion.clamp(0.0, 1.0),
        quantize_method: icy_sixel::QuantizeMethod::Wu,
    };

    icy_sixel::sixel_encode(&rgba, new_w as usize, new_h as usize, &opts).ok()
}

/// Slice a cached full-size Sixel DCS string to extract only the visible bands.
///
/// This is an instant string operation - no image decoding or re-encoding.
/// Each Sixel band represents 6 pixel rows.  We compute which bands correspond
/// to the visible cell range and reconstruct the DCS with just those bands.
///
/// Returns `None` if the Sixel string cannot be parsed or the crop is empty.
pub fn slice_sixel_bands(
    full_sixel: &str,
    cell_px_h: u16,
    _full_height_cells: u16,
    crop_top_cells: u16,
    visible_height_cells: u16,
) -> Option<String> {
    // Find DCS body boundaries: ESC P [params] q [body] ESC \
    let body_start = full_sixel.find('q')? + 1;
    let body_end = full_sixel.rfind("\x1b\\")?;
    if body_start >= body_end {
        return None;
    }

    let dcs_header = &full_sixel[..body_start]; // includes "q"
    let body = &full_sixel[body_start..body_end];

    // Separate preamble (raster attrs + color definitions) from pixel data.
    let preamble_end = find_preamble_end(body);
    let preamble = &body[..preamble_end];
    let pixel_data = &body[preamble_end..];

    // Split pixel data into bands (separated by '-', the Graphics New Line).
    // Filter empty elements: icy_sixel adds a trailing '-' after the last
    // band, which creates a spurious empty element in the split.
    let bands: Vec<&str> = pixel_data.split('-').filter(|b| !b.is_empty()).collect();
    let total_bands = bands.len();
    if total_bands == 0 {
        return None;
    }

    // Calculate which bands correspond to the visible region.
    // Use FLOOR division for take_bands to prevent overflow into adjacent
    // cells. icy_sixel rounds up to a multiple of 6 pixel rows, so the
    // cached Sixel often has 1 extra band. Clipping it prevents artifacts.
    let skip_px = crop_top_cells as usize * cell_px_h as usize;
    let vis_px = visible_height_cells as usize * cell_px_h as usize;

    let skip_bands = skip_px / 6;
    let take_bands = vis_px / 6; // floor - never overflow cell area

    let start = skip_bands.min(total_bands);
    let end = (start + take_bands).min(total_bands);

    if start >= end {
        return None;
    }

    // Reconstruct the DCS, stripping raster attributes. The raster declares
    // image dimensions ("Pan;Pad;Ph;Pv) which WT uses for cursor positioning.
    // After slicing, these dimensions are wrong and can corrupt WT's state.
    // Raster attributes are optional per the Sixel spec - terminals determine
    // dimensions from the actual pixel data instead.
    let mut result = String::with_capacity(full_sixel.len());
    result.push_str(dcs_header);

    // Skip raster attributes, keep only color definitions
    if let Some(raster_content) = preamble.strip_prefix('"') {
        let raster_len = raster_content
            .find(|c: char| !c.is_ascii_digit() && c != ';')
            .unwrap_or(raster_content.len());
        // Everything after the raster digits is color definitions
        result.push_str(&raster_content[raster_len..]);
    } else {
        result.push_str(preamble);
    }

    for (i, band) in bands[start..end].iter().enumerate() {
        if i > 0 {
            result.push('-');
        }
        result.push_str(band);
    }
    result.push_str("\x1b\\");

    Some(result)
}

/// Find where the preamble (raster attributes + color definitions) ends
/// and actual pixel data begins in a Sixel body.
///
/// Raster attributes: `"Pan;Pad;Ph;Pv`
/// Color definitions: `#Pc;Pu;Px;Py;Pz` (semicolon after color number)
/// Color selection (pixel data): `#Pc` followed by pixel data chars (no semicolon)
fn find_preamble_end(body: &str) -> usize {
    let bytes = body.as_bytes();
    let mut i = 0;

    // Skip optional raster attributes: "digits;digits;...
    if i < bytes.len() && bytes[i] == b'"' {
        i += 1;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b';') {
            i += 1;
        }
    }

    // Skip color definitions: #Pc;Pu;Px;Py;Pz (has ; after color number)
    while i < bytes.len() && bytes[i] == b'#' {
        let mark = i;
        i += 1;
        // Read color number (Pc)
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b';' {
            // Color definition - skip through it
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b';') {
                i += 1;
            }
        } else {
            // Color selection (part of pixel data) - revert
            return mark;
        }
    }

    i
}

/// Crop and re-encode a cached full-size PNG for partial display.
///
/// Given the base64-encoded full image and its pixel height, returns a new
/// base64 PNG cropped to the visible vertical slice. Used by iTerm2 which
/// has no native source-crop parameter.
pub fn crop_png_vertical(
    b64_full: &str,
    px_h: u32,
    full_height_cells: u16,
    crop_top_cells: u16,
    visible_height_cells: u16,
) -> Option<String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64_full)
        .ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let (w, _) = img.dimensions();

    let y_px = if full_height_cells > 0 {
        crop_top_cells as u32 * px_h / full_height_cells as u32
    } else {
        0
    };
    let h_px = if full_height_cells > 0 {
        (visible_height_cells as u32 * px_h / full_height_cells as u32).max(1)
    } else {
        px_h
    };
    let h_px = h_px.min(px_h.saturating_sub(y_px));

    let cropped = img.crop_imm(0, y_px, w, h_px);

    let mut buf = Cursor::new(Vec::new());
    cropped.write_to(&mut buf, image::ImageFormat::Png).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(buf.into_inner()))
}

/// 256 combining diacritics for encoding row/column values 0-255 per the Kitty spec.
/// Source: https://sw.kovidgoyal.net/kitty/_downloads/f0a0de9ec8d9ff4456206db8e0814937/rowcolumn-diacritics.txt
const DIACRITICS: [char; 256] = [
    '\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}', '\u{0312}', // 0-4
    '\u{033D}', '\u{033E}', '\u{033F}', '\u{0346}', '\u{034A}', // 5-9
    '\u{034B}', '\u{034C}', '\u{0350}', '\u{0351}', '\u{0352}', // 10-14
    '\u{0357}', '\u{035B}', '\u{0363}', '\u{0364}', '\u{0365}', // 15-19
    '\u{0366}', '\u{0367}', '\u{0368}', '\u{0369}', '\u{036A}', // 20-24
    '\u{036B}', '\u{036C}', '\u{036D}', '\u{036E}', '\u{036F}', // 25-29
    '\u{0483}', '\u{0484}', '\u{0485}', '\u{0486}', '\u{0487}', // 30-34
    '\u{0592}', '\u{0593}', '\u{0594}', '\u{0595}', '\u{0597}', // 35-39
    '\u{0598}', '\u{0599}', '\u{059C}', '\u{059D}', '\u{059E}', // 40-44
    '\u{059F}', '\u{05A0}', '\u{05A1}', '\u{05A8}', '\u{05A9}', // 45-49
    '\u{05AB}', '\u{05AC}', '\u{05AF}', '\u{05C4}', '\u{0610}', // 50-54
    '\u{0611}', '\u{0612}', '\u{0613}', '\u{0614}', '\u{0615}', // 55-59
    '\u{0616}', '\u{0617}', '\u{0657}', '\u{0658}', '\u{0659}', // 60-64
    '\u{065A}', '\u{065B}', '\u{065D}', '\u{065E}', '\u{06D6}', // 65-69
    '\u{06D7}', '\u{06D8}', '\u{06D9}', '\u{06DA}', '\u{06DB}', // 70-74
    '\u{06DC}', '\u{06DF}', '\u{06E0}', '\u{06E1}', '\u{06E2}', // 75-79
    '\u{06E4}', '\u{06E7}', '\u{06E8}', '\u{06EB}', '\u{06EC}', // 80-84
    '\u{0730}', '\u{0732}', '\u{0733}', '\u{0735}', '\u{0736}', // 85-89
    '\u{073A}', '\u{073D}', '\u{073F}', '\u{0740}', '\u{0741}', // 90-94
    '\u{0743}', '\u{0745}', '\u{0747}', '\u{0749}', '\u{074A}', // 95-99
    '\u{07EB}', '\u{07EC}', '\u{07ED}', '\u{07EE}', '\u{07EF}', // 100-104
    '\u{07F0}', '\u{07F1}', '\u{07F3}', '\u{0816}', '\u{0817}', // 105-109
    '\u{0818}', '\u{0819}', '\u{081B}', '\u{081C}', '\u{081D}', // 110-114
    '\u{081E}', '\u{081F}', '\u{0820}', '\u{0821}', '\u{0822}', // 115-119
    '\u{0823}', '\u{0825}', '\u{0826}', '\u{0827}', '\u{0829}', // 120-124
    '\u{082A}', '\u{082B}', '\u{082C}', '\u{082D}', '\u{0951}', // 125-129
    '\u{0953}', '\u{0954}', '\u{0F82}', '\u{0F83}', '\u{0F86}', // 130-134
    '\u{0F87}', '\u{135D}', '\u{135E}', '\u{135F}', '\u{17DD}', // 135-139
    '\u{193A}', '\u{1A17}', '\u{1A75}', '\u{1A76}', '\u{1A77}', // 140-144
    '\u{1A78}', '\u{1A79}', '\u{1A7A}', '\u{1A7B}', '\u{1A7C}', // 145-149
    '\u{1B6B}', '\u{1B6D}', '\u{1B6E}', '\u{1B6F}', '\u{1B70}', // 150-154
    '\u{1B71}', '\u{1B72}', '\u{1B73}', '\u{1CD0}', '\u{1CD1}', // 155-159
    '\u{1CD2}', '\u{1CDA}', '\u{1CDB}', '\u{1CE0}', '\u{1DC0}', // 160-164
    '\u{1DC1}', '\u{1DC3}', '\u{1DC4}', '\u{1DC5}', '\u{1DC6}', // 165-169
    '\u{1DC7}', '\u{1DC8}', '\u{1DC9}', '\u{1DCB}', '\u{1DCC}', // 170-174
    '\u{1DD1}', '\u{1DD2}', '\u{1DD3}', '\u{1DD4}', '\u{1DD5}', // 175-179
    '\u{1DD6}', '\u{1DD7}', '\u{1DD8}', '\u{1DD9}', '\u{1DDA}', // 180-184
    '\u{1DDB}', '\u{1DDC}', '\u{1DDD}', '\u{1DDE}', '\u{1DDF}', // 185-189
    '\u{1DE0}', '\u{1DE1}', '\u{1DE2}', '\u{1DE3}', '\u{1DE4}', // 190-194
    '\u{1DE5}', '\u{1DE6}', '\u{1DFE}', '\u{20D0}', '\u{20D1}', // 195-199
    '\u{20D4}', '\u{20D5}', '\u{20D6}', '\u{20D7}', '\u{20DB}', // 200-204
    '\u{20DC}', '\u{20E1}', '\u{20E7}', '\u{20E9}', '\u{20F0}', // 205-209
    '\u{2CEF}', '\u{2CF0}', '\u{2CF1}', '\u{2DE0}', '\u{2DE1}', // 210-214
    '\u{2DE2}', '\u{2DE3}', '\u{2DE4}', '\u{2DE5}', '\u{2DE6}', // 215-219
    '\u{2DE7}', '\u{2DE8}', '\u{2DE9}', '\u{2DEA}', '\u{2DEB}', // 220-224
    '\u{2DEC}', '\u{2DED}', '\u{2DEE}', '\u{2DEF}', '\u{2DF0}', // 225-229
    '\u{2DF1}', '\u{2DF2}', '\u{2DF3}', '\u{2DF4}', '\u{2DF5}', // 230-234
    '\u{2DF6}', '\u{2DF7}', '\u{2DF8}', '\u{2DF9}', '\u{2DFA}', // 235-239
    '\u{2DFB}', '\u{2DFC}', '\u{2DFD}', '\u{2DFE}', '\u{2DFF}', // 240-244
    '\u{A66F}', '\u{A67C}', '\u{A67D}', '\u{A6F0}', '\u{A6F1}', // 245-249
    '\u{A8E0}', '\u{A8E1}', '\u{A8E2}', '\u{A8E3}', '\u{A8E4}', // 250-254
    '\u{A8E5}', // 255
];

/// Return the placeholder symbol for a specific (row, col) image cell.
/// Each cell is U+10EEEE + row diacritic + column diacritic.
pub fn placeholder_symbol(row: usize, col: usize) -> String {
    let row_d = DIACRITICS[row.min(255)];
    let col_d = DIACRITICS[col.min(255)];
    format!("\u{10EEEE}{row_d}{col_d}")
}

/// Return the foreground color encoding a Kitty image ID as RGB.
pub fn kitty_id_color(image_id: u32) -> Color {
    let r = ((image_id >> 16) & 0xFF) as u8;
    let g = ((image_id >> 8) & 0xFF) as u8;
    let b = (image_id & 0xFF) as u8;
    Color::Rgb(r, g, b)
}

/// Render an image file as halfblock-character lines for display in a terminal
/// using explicit terminal-cell dimensions.
///
/// Each terminal cell represents two vertical pixels using the upper-half-block
/// character (▀) with the top pixel as foreground and bottom pixel as background.
///
/// Returns `None` if the image cannot be loaded or decoded, or if the source
/// image exceeds `MAX_INPUT_DIM` on either axis (see [`decode_image_limited`]).
///
/// Test-only since #767: the app decodes once with [`decode_image_limited`]
/// and calls [`render_halfblock_from_image`] directly.
#[cfg(test)]
pub fn render_image_with_limits(
    path: &Path,
    max_width: u32,
    max_height_cells: u32,
) -> Option<Vec<Line<'static>>> {
    crate::debug_log::logf(format_args!(
        "render_image start: path={} max_width={max_width} max_height_cells={max_height_cells}",
        path.display()
    ));
    let img = decode_image_limited(path)?;
    render_halfblock_from_image(&img, max_width, max_height_cells)
}

/// [`render_image_with_limits`] for an already-decoded image: resize to fit
/// `max_width` columns × `max_height_cells` rows (never upscaling) and build
/// the halfblock lines.
///
/// Test-only since #788: the app renders through [`render_halfblock_sized`].
#[cfg(test)]
pub fn render_halfblock_from_image(
    img: &DynamicImage,
    max_width: u32,
    max_height_cells: u32,
) -> Option<Vec<Line<'static>>> {
    render_halfblock_sized(img, img.dimensions(), max_width, max_height_cells)
}

/// [`render_halfblock_from_image`] with the cell size computed from
/// `src_dims` rather than `img`'s own size, so rendering a cached thumbnail
/// (#788) takes exactly the cells the original would, the same cells
/// [`halfblock_cell_size`] reserves for its placeholder.
pub fn render_halfblock_sized(
    img: &DynamicImage,
    src_dims: (u32, u32),
    max_width: u32,
    max_height_cells: u32,
) -> Option<Vec<Line<'static>>> {
    let start = Instant::now();
    if img.width() == 0 || img.height() == 0 {
        return None;
    }
    let (orig_w, orig_h) = src_dims;
    let (new_w, new_h) = halfblock_pixel_size(orig_w, orig_h, max_width, max_height_cells)?;

    let resized = img.resize_exact(new_w, new_h, image::imageops::FilterType::Triangle);
    let rgba = resized.to_rgba8();

    // Diagnostics for the "black square" render reports (#443). A favicon that is
    // a dark/opaque shape on a transparent field renders every transparent cell
    // as Reset/Reset (terminal default), so on a dark terminal the whole tile
    // reads as a featureless dark square. Record how transparent the resized
    // image actually is so a user repro (run with --debug) is diagnosable.
    let total_px = rgba.pixels().len().max(1);
    let transparent_px = rgba.pixels().filter(|p| p[3] < 128).count();
    // No path here (the image is already decoded); decode_image_limited logged
    // it with the same src dims, which is how these lines correlate.
    crate::debug_log::logf(format_args!(
        "render_image alpha: src={orig_w}x{orig_h} transparent_px={transparent_px}/{total_px} ({}%)",
        transparent_px * 100 / total_px
    ));

    let lines = halfblock_lines(&rgba);

    let elapsed_ms = start.elapsed().as_millis();
    crate::debug_log::logf(format_args!(
        "render_image done: elapsed_ms={elapsed_ms} src={orig_w}x{orig_h} out={new_w}x{new_h}"
    ));
    if elapsed_ms > SLOW_DECODE_WARN_MS {
        // Always-on (#444): the resize of a near-cap image is the other slow
        // step. The path is in the preceding decode_image log line.
        crate::debug_log::warnf(format_args!(
            "slow image resize: elapsed_ms={elapsed_ms} src={orig_w}x{orig_h} out={new_w}x{new_h}"
        ));
    }
    Some(lines)
}

/// Pixel size [`render_halfblock_from_image`] resizes a `src_w`×`src_h` image
/// to: fit `max_width` columns by `max_height_cells` rows (two pixel rows per
/// cell), aspect ratio preserved, never upscaled. `None` for a zero-sized source.
fn halfblock_pixel_size(
    src_w: u32,
    src_h: u32,
    max_width: u32,
    max_height_cells: u32,
) -> Option<(u32, u32)> {
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let cap_width = max_width.max(1);
    let cap_height = max_height_cells.max(1).saturating_mul(2);

    let scale = f64::min(
        cap_width as f64 / src_w as f64,
        cap_height as f64 / src_h as f64,
    )
    .min(1.0); // never upscale

    let new_w = ((src_w as f64 * scale).round() as u32).max(1);
    let new_h = ((src_h as f64 * scale).round() as u32).max(1);
    Some((new_w, new_h))
}

/// Terminal cells `(cols, rows)` that the halfblock render of a `src_w`×`src_h`
/// image takes, excluding the 2-column indent each line carries (#767).
///
/// Shares [`halfblock_pixel_size`] with [`render_halfblock_from_image`], so a
/// placeholder sized from this can't drift from the real render. `None` when
/// the image will never render: zero-sized, or over the `MAX_INPUT_DIM` cap
/// that [`decode_image_limited`] enforces.
pub fn halfblock_cell_size(
    src_w: u32,
    src_h: u32,
    max_width: u32,
    max_height_cells: u32,
) -> Option<(u32, u32)> {
    if src_w > MAX_INPUT_DIM || src_h > MAX_INPUT_DIM {
        return None;
    }
    let (w, h) = halfblock_pixel_size(src_w, src_h, max_width, max_height_cells)?;
    Some((w, h.div_ceil(2)))
}

/// Read only an image file's header and return its pixel dimensions, without
/// decoding the pixels (#767). Blocking file I/O: call it off the UI thread.
pub fn probe_image_dims(path: &Path) -> Option<(u32, u32)> {
    use image::ImageDecoder;
    use image::metadata::Orientation;
    let mut decoder = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    // Report the displayed size: a 90/270-degree EXIF rotation swaps the
    // axes, exactly as `decode_image_limited` applies it (#792).
    let swapped = matches!(
        decoder.orientation().unwrap_or(Orientation::NoTransforms),
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    Some(if swapped { (h, w) } else { (w, h) })
}

/// Threshold (ms) above which decode / resize emit an always-on warning,
/// independent of the --debug flag. 5s is roughly the point at which the
/// user notices a stall and starts wondering what is hung.
const SLOW_DECODE_WARN_MS: u128 = 5_000;

/// Convert an already-resized RGBA image into halfblock (`▀`) lines: each cell
/// row packs two pixel rows, the top pixel as the glyph foreground and the
/// bottom pixel as the background. Pixels with alpha < 128 become
/// [`Color::Reset`] so transparent regions blend with the terminal background
/// rather than painting black. Pure (no I/O) so the pixel-to-cell mapping can be
/// unit-tested directly. See issue #443.
fn halfblock_lines(rgba: &image::RgbaImage) -> Vec<Line<'static>> {
    let (w, h) = rgba.dimensions();
    // Process pixel rows in pairs (top/bottom per cell row)
    let row_pairs = h.div_ceil(2);

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(row_pairs as usize);

    for row in 0..row_pairs {
        let y_top = row * 2;
        let y_bot = y_top + 1;

        let mut spans: Vec<Span<'static>> = Vec::with_capacity(w as usize + 1);
        // 2-space indent for visual separation
        spans.push(Span::raw("  "));

        for x in 0..w {
            let top_pixel = rgba.get_pixel(x, y_top);
            let fg = if top_pixel[3] < 128 {
                Color::Reset
            } else {
                Color::Rgb(top_pixel[0], top_pixel[1], top_pixel[2])
            };

            let bg = if y_bot < h {
                let bot_pixel = rgba.get_pixel(x, y_bot);
                if bot_pixel[3] < 128 {
                    Color::Reset
                } else {
                    Color::Rgb(bot_pixel[0], bot_pixel[1], bot_pixel[2])
                }
            } else {
                Color::Reset
            };

            spans.push(Span::styled("▀", Style::default().fg(fg).bg(bg)));
        }

        lines.push(Line::from(spans));
    }

    lines
}

/// The bytes of a `w`x`h` JPEG (left half red, right half blue) carrying an
/// EXIF APP1 segment with the given Orientation tag (#792). Shared with the
/// thumbnail cache tests (#788).
#[cfg(test)]
pub(crate) fn test_jpeg_with_orientation(w: u32, h: u32, orientation: u16) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, _| {
        if x < w / 2 {
            image::Rgb([255, 0, 0])
        } else {
            image::Rgb([0, 0, 255])
        }
    });
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
        .encode_image(&img)
        .unwrap();
    // Big-endian TIFF header + IFD0 with a single Orientation (0x0112) SHORT entry.
    let mut tiff = b"MM\x00\x2a\x00\x00\x00\x08".to_vec();
    tiff.extend_from_slice(&1u16.to_be_bytes());
    tiff.extend_from_slice(&0x0112u16.to_be_bytes());
    tiff.extend_from_slice(&3u16.to_be_bytes());
    tiff.extend_from_slice(&1u32.to_be_bytes());
    tiff.extend_from_slice(&orientation.to_be_bytes());
    tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let mut app1 = b"Exif\x00\x00".to_vec();
    app1.extend_from_slice(&tiff);
    let mut out = jpeg[..2].to_vec(); // SOI
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&app1);
    out.extend_from_slice(&jpeg[2..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Collect the (fg, bg) of every halfblock glyph cell, skipping the leading
    /// indent span, across all rows.
    fn glyph_cells(lines: &[Line<'static>]) -> Vec<(Color, Color)> {
        let mut cells = Vec::new();
        for line in lines {
            for span in line.spans.iter().filter(|s| s.content == "▀") {
                cells.push((
                    span.style.fg.unwrap_or(Color::Reset),
                    span.style.bg.unwrap_or(Color::Reset),
                ));
            }
        }
        cells
    }

    #[test]
    fn halfblock_transparent_image_is_all_reset() {
        // A fully transparent tile (e.g. the empty field around a small favicon)
        // renders every cell as Reset/Reset. On a dark terminal this reads as a
        // featureless dark square - the #443 "black square" mechanism. Pin it so
        // any change to the alpha handling is a deliberate, reviewed decision.
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 0]));
        let cells = glyph_cells(&halfblock_lines(&img));
        assert_eq!(cells.len(), 4 * 2); // 4 wide x (4/2) cell-rows
        assert!(
            cells
                .iter()
                .all(|&(fg, bg)| fg == Color::Reset && bg == Color::Reset)
        );
    }

    #[test]
    fn halfblock_opaque_image_uses_rgb() {
        // An opaque red tile maps to Rgb cells (top pixel -> fg, bottom -> bg).
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([200, 10, 20, 255]));
        let cells = glyph_cells(&halfblock_lines(&img));
        assert_eq!(cells.len(), 2); // 2 wide x 1 cell-row
        assert!(
            cells
                .iter()
                .all(|&(fg, bg)| fg == Color::Rgb(200, 10, 20) && bg == Color::Rgb(200, 10, 20))
        );
    }

    #[test]
    fn halfblock_odd_height_last_row_bg_reset() {
        // Odd pixel height: the final cell row has no bottom pixel, so bg=Reset.
        let img = image::RgbaImage::from_pixel(1, 3, image::Rgba([5, 6, 7, 255]));
        let lines = halfblock_lines(&img);
        assert_eq!(lines.len(), 2); // ceil(3/2)
        let last = glyph_cells(&[lines[1].clone()]);
        assert_eq!(last, vec![(Color::Rgb(5, 6, 7), Color::Reset)]);
    }

    /// Build a synthetic Sixel DCS string with the given number of bands.
    /// Each band is a simple pixel row for testing.
    fn make_sixel(num_bands: usize) -> String {
        // DCS header + raster attrs + 2 color definitions + bands + ST
        let mut s = String::from("\x1bPq\"1;1;10;");
        s.push_str(&(num_bands * 6).to_string()); // vertical pixel count
        s.push_str("#0;2;100;0;0#1;2;0;100;0"); // two color definitions
        for i in 0..num_bands {
            if i > 0 {
                s.push('-');
            }
            // Each band: select color 0, write some pixel data
            s.push_str("#0???");
        }
        s.push_str("\x1b\\");
        s
    }

    #[test]
    fn slice_no_crop_exact_bands() {
        // cell_px_h=6, 10 cells = 60px = 10 bands. Sixel has exactly 10 bands.
        // Raster is stripped but all 10 bands are preserved.
        let sixel = make_sixel(10);
        let result = slice_sixel_bands(&sixel, 6, 10, 0, 10).unwrap();
        let body_start = result.find('q').unwrap() + 1;
        let body_end = result.rfind("\x1b\\").unwrap();
        let body = &result[body_start..body_end];
        let preamble_end = find_preamble_end(body);
        let pixel_data = &body[preamble_end..];
        assert_eq!(pixel_data.split('-').count(), 10);
        // Raster attributes are stripped
        assert!(!result.contains("\"1;1;"));
        // Color definitions preserved
        assert!(result.contains("#0;2;100;0;0"));
    }

    #[test]
    fn slice_crop_top() {
        // 10 bands, cell_px_h=6, so 1 band per cell.
        // Crop top 3 cells = skip 3 bands, take remaining 7.
        let sixel = make_sixel(10);
        let result = slice_sixel_bands(&sixel, 6, 10, 3, 7).unwrap();
        // Should have 7 bands
        let body_start = result.find('q').unwrap() + 1;
        let body_end = result.rfind("\x1b\\").unwrap();
        let body = &result[body_start..body_end];
        let preamble_end = find_preamble_end(body);
        let pixel_data = &body[preamble_end..];
        let band_count = pixel_data.split('-').count();
        assert_eq!(band_count, 7);
    }

    #[test]
    fn slice_crop_bottom() {
        // 10 bands, take only 4 from top.
        let sixel = make_sixel(10);
        let result = slice_sixel_bands(&sixel, 6, 10, 0, 4).unwrap();
        let body_start = result.find('q').unwrap() + 1;
        let body_end = result.rfind("\x1b\\").unwrap();
        let body = &result[body_start..body_end];
        let preamble_end = find_preamble_end(body);
        let pixel_data = &body[preamble_end..];
        let band_count = pixel_data.split('-').count();
        assert_eq!(band_count, 4);
    }

    #[test]
    fn slice_middle() {
        // 20 bands, cell_px_h=6 (1 band per cell). Skip 5, take 8.
        let sixel = make_sixel(20);
        let result = slice_sixel_bands(&sixel, 6, 20, 5, 8).unwrap();
        let body_start = result.find('q').unwrap() + 1;
        let body_end = result.rfind("\x1b\\").unwrap();
        let body = &result[body_start..body_end];
        let preamble_end = find_preamble_end(body);
        let pixel_data = &body[preamble_end..];
        let band_count = pixel_data.split('-').count();
        assert_eq!(band_count, 8);
    }

    #[test]
    fn slice_preserves_color_defs() {
        let sixel = make_sixel(5);
        let result = slice_sixel_bands(&sixel, 6, 5, 2, 3).unwrap();
        // Color definitions should be preserved
        assert!(result.contains("#0;2;100;0;0"));
        assert!(result.contains("#1;2;0;100;0"));
    }

    #[test]
    fn slice_empty_crop_returns_none() {
        let sixel = make_sixel(5);
        // Skip all bands
        let result = slice_sixel_bands(&sixel, 6, 5, 5, 0);
        assert!(result.is_none());
    }

    #[test]
    fn find_preamble_end_basic() {
        let body = "\"1;1;10;60#0;2;100;0;0#1;2;0;100;0#0???-#0???";
        let end = find_preamble_end(body);
        // Should stop at the #0 that's a color selection (no ; after digits)
        assert_eq!(&body[end..end + 2], "#0");
        // And the char after the digits should be '?' (pixel data)
        assert_eq!(body.as_bytes()[end + 2], b'?');
    }

    #[test]
    fn slice_with_larger_cell_px() {
        // cell_px_h=20, full_height=5 cells = 100px = 17 bands (ceil(100/6))
        // crop_top=2 cells = 40px = skip 6 bands (40/6=6.67, floor=6)
        // visible=3 cells = 60px = take 10 bands (floor(60/6)=10)
        let sixel = make_sixel(17);
        let result = slice_sixel_bands(&sixel, 20, 5, 2, 3).unwrap();
        let body_start = result.find('q').unwrap() + 1;
        let body_end = result.rfind("\x1b\\").unwrap();
        let body = &result[body_start..body_end];
        let preamble_end = find_preamble_end(body);
        let pixel_data = &body[preamble_end..];
        let band_count = pixel_data.split('-').count();
        assert_eq!(band_count, 10);
    }

    #[test]
    fn slice_clips_overflow_band() {
        // Simulate icy_sixel adding an extra band: 18 cells * 20px = 360px
        // = 60 bands needed, but Sixel has 61 bands (366px).
        // Floor division should clip to 60 bands, not 61.
        let sixel = make_sixel(61); // 61 bands like real icy_sixel output
        let result = slice_sixel_bands(&sixel, 20, 18, 0, 18).unwrap();
        let body_start = result.find('q').unwrap() + 1;
        let body_end = result.rfind("\x1b\\").unwrap();
        let body = &result[body_start..body_end];
        let preamble_end = find_preamble_end(body);
        let pixel_data = &body[preamble_end..];
        let band_count = pixel_data.split('-').count();
        // 18 cells * 20px = 360px. floor(360/6) = 60 bands, NOT 61.
        assert_eq!(band_count, 60);
    }

    #[test]
    fn slice_clips_full_image_overflow() {
        // Full image (no crop) should still clip the extra band.
        // 30 cells * 20px = 600px = 100 bands, but Sixel has 101.
        let sixel = make_sixel(101);
        let result = slice_sixel_bands(&sixel, 20, 30, 0, 30).unwrap();
        let body_start = result.find('q').unwrap() + 1;
        let body_end = result.rfind("\x1b\\").unwrap();
        let body = &result[body_start..body_end];
        let preamble_end = find_preamble_end(body);
        let pixel_data = &body[preamble_end..];
        let band_count = pixel_data.split('-').count();
        assert_eq!(band_count, 100);
    }

    #[test]
    fn wrap_for_tmux_kitty_graphics() {
        // A representative Kitty graphics escape: \x1b_G<params>;<payload>\x1b\\
        let inner = "\x1b_Gf=100,a=t,i=1;abcd\x1b\\";
        let wrapped = wrap_for_tmux(inner);
        // Every inner ESC is doubled, whole thing wrapped in DCS passthrough.
        assert_eq!(
            wrapped,
            "\x1bPtmux;\x1b\x1b_Gf=100,a=t,i=1;abcd\x1b\x1b\\\x1b\\"
        );
    }

    #[test]
    fn wrap_for_tmux_iterm2_osc_with_bel() {
        // iTerm2 inline image escape: \x1b]1337;...\x07 (BEL-terminated OSC).
        // Only the leading ESC needs doubling; BEL passes through unchanged.
        let inner = "\x1b]1337;File=inline=1:abc\x07";
        let wrapped = wrap_for_tmux(inner);
        assert_eq!(
            wrapped,
            "\x1bPtmux;\x1b\x1b]1337;File=inline=1:abc\x07\x1b\\"
        );
    }

    #[test]
    fn wrap_for_tmux_passes_non_escape_bytes_through() {
        let wrapped = wrap_for_tmux("plain ascii");
        assert_eq!(wrapped, "\x1bPtmux;plain ascii\x1b\\");
    }

    /// Encode a solid-color PNG of the given pixel size to an in-memory buffer.
    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([120, 40, 200, 255]));
        let mut bytes: Vec<u8> = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        bytes
    }

    /// Write a solid-color PNG to a `.png` temp file (kept alive by the caller).
    fn write_test_png(w: u32, h: u32) -> tempfile::NamedTempFile {
        use std::io::Write;
        let mut f = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
        f.write_all(&png_bytes(w, h)).unwrap();
        f.flush().unwrap();
        f
    }

    fn sixel_band_count(sixel: &str) -> usize {
        let body_start = sixel.find('q').unwrap() + 1;
        let body_end = sixel.rfind("\x1b\\").unwrap();
        let body = &sixel[body_start..body_end];
        let preamble_end = find_preamble_end(body);
        body[preamble_end..]
            .split('-')
            .filter(|b| !b.is_empty())
            .count()
    }

    #[test]
    fn render_image_with_limits_respects_height_cap() {
        // Tall image; with max_height_cells = 8 the output is at most 8 rows
        // (each halfblock row encodes 2 pixel rows).
        let f = write_test_png(20, 600);
        let lines = render_image_with_limits(f.path(), 40, 8).expect("render");
        assert!(!lines.is_empty());
        assert!(lines.len() <= 8, "expected <= 8 rows, got {}", lines.len());
    }

    #[test]
    fn render_image_with_limits_respects_width_cap() {
        // Wide image; each line carries a 2-space indent, so width <= cap + 2.
        let f = write_test_png(600, 20);
        let lines = render_image_with_limits(f.path(), 10, 30).expect("render");
        for line in &lines {
            assert!(
                line.width() <= 10 + 2,
                "line width {} exceeds cap+indent",
                line.width()
            );
        }
    }

    #[test]
    fn decode_image_limited_rejects_image_over_max_dim() {
        // #767: one axis over MAX_INPUT_DIM is a hostile/broken image.
        let f = write_test_png(MAX_INPUT_DIM + 1, 1);
        assert!(decode_image_limited(f.path()).is_none());
        let ok = write_test_png(MAX_INPUT_DIM, 1);
        assert!(decode_image_limited(ok.path()).is_some());
    }

    #[test]
    fn encode_native_png_rejects_image_over_max_dim() {
        // #767: the native PNG path used to call image::open with no size
        // limit, bypassing the #408 cap.
        let f = write_test_png(1, MAX_INPUT_DIM + 1);
        assert!(encode_native_png(f.path(), 40, 20).is_none());
    }

    /// A non-uniform image so resize/filter differences would show up.
    fn gradient_png(w: u32, h: u32) -> tempfile::NamedTempFile {
        use std::io::Write;
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
        });
        let mut bytes: Vec<u8> = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let mut f = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
        f.write_all(&bytes).unwrap();
        f.flush().unwrap();
        f
    }

    #[test]
    fn from_image_paths_match_path_wrappers() {
        // #767: decoding once and rendering both outputs from the same
        // DynamicImage must produce exactly what the per-path functions did.
        let f = gradient_png(300, 200);
        let img = decode_image_limited(f.path()).expect("decode");

        let via_path = render_image_with_limits(f.path(), 40, 12).expect("render path");
        let via_img = render_halfblock_from_image(&img, 40, 12).expect("render img");
        assert_eq!(via_path, via_img);

        let png_path = encode_native_png(f.path(), 40, 12).expect("png path");
        let png_img = encode_native_png_from_image(&img, 40, 12).expect("png img");
        assert_eq!(png_path, png_img);
    }

    #[test]
    fn halfblock_cell_size_matches_actual_render() {
        // #767: the placeholder is sized from halfblock_cell_size, so it must
        // predict the real render exactly or the layout still jumps.
        let sources: &[(u32, u32)] = &[
            (1, 1),
            (2, 1),
            (1, 2),
            (3, 7),
            (8, 8),
            (39, 61),
            (40, 60),
            (41, 59),
            (100, 100),
            (640, 480),
            (480, 640),
            (1920, 1080),
            (3000, 2000),
            (8000, 3),
            (3, 8000),
            (8192, 1),
            (1, 8192),
            (1000, 1),
            (1, 1000),
            (333, 777),
        ];
        let caps: &[(u32, u32)] = &[
            (0, 0),
            (1, 1),
            (2, 1),
            (7, 3),
            (10, 30),
            (30, 30),
            (40, 30),
            (40, 8),
            (80, 50),
            (200, 100),
        ];
        for &(w, h) in sources {
            let img = DynamicImage::ImageRgba8(image::RgbaImage::new(w, h));
            for &(max_w, max_h) in caps {
                let (cols, rows) = halfblock_cell_size(w, h, max_w, max_h)
                    .unwrap_or_else(|| panic!("no size for {w}x{h} cap {max_w}x{max_h}"));
                let lines = render_halfblock_from_image(&img, max_w, max_h).expect("render");
                let ctx = format!("src {w}x{h} cap {max_w}x{max_h}");
                assert_eq!(lines.len() as u32, rows, "rows: {ctx}");
                for line in &lines {
                    assert_eq!(line.width().saturating_sub(2) as u32, cols, "cols: {ctx}");
                }
                assert!(cols <= max_w.max(1), "over width cap: {ctx}");
                assert!(rows <= max_h.max(1), "over height cap: {ctx}");
                // Never upscaled: an image under the cap keeps its pixel size.
                assert!(cols <= w && rows <= h.div_ceil(2), "upscaled: {ctx}");
            }
        }
    }

    #[test]
    fn halfblock_cell_size_none_when_image_will_not_render() {
        // #767: no placeholder for an image decode_image_limited will reject,
        // or one with no pixels.
        assert!(halfblock_cell_size(MAX_INPUT_DIM + 1, 10, 40, 30).is_none());
        assert!(halfblock_cell_size(10, MAX_INPUT_DIM + 1, 40, 30).is_none());
        assert!(halfblock_cell_size(0, 10, 40, 30).is_none());
        assert!(halfblock_cell_size(10, 0, 40, 30).is_none());
        assert!(halfblock_cell_size(MAX_INPUT_DIM, MAX_INPUT_DIM, 40, 30).is_some());
    }

    /// A JPEG of `w`x`h` (left half red, right half blue) carrying an EXIF
    /// APP1 segment with the given Orientation tag (#792).
    fn write_test_jpeg_with_orientation(
        w: u32,
        h: u32,
        orientation: u16,
    ) -> tempfile::NamedTempFile {
        use std::io::Write;
        let out = super::test_jpeg_with_orientation(w, h, orientation);
        let mut f = tempfile::Builder::new().suffix(".jpg").tempfile().unwrap();
        f.write_all(&out).unwrap();
        f.flush().unwrap();
        f
    }

    #[test]
    fn decode_applies_exif_orientation() {
        // #792: a 40x20 landscape JPEG tagged Orientation=6 (rotate 90 CW)
        // must come out as 20x40 portrait, with the red (left) half on top.
        let f = write_test_jpeg_with_orientation(40, 20, 6);
        let img = decode_image_limited(f.path()).expect("decode");
        assert_eq!(img.dimensions(), (20, 40));
        let top = img.get_pixel(10, 5);
        let bottom = img.get_pixel(10, 35);
        assert!(
            top[0] > 200 && top[2] < 60,
            "top should be red, got {top:?}"
        );
        assert!(
            bottom[2] > 200 && bottom[0] < 60,
            "bottom should be blue, got {bottom:?}"
        );
    }

    #[test]
    fn decode_without_rotation_tag_keeps_dimensions() {
        // Guard: Orientation=1 (normal) and untagged images are unchanged.
        let f = write_test_jpeg_with_orientation(40, 20, 1);
        assert_eq!(
            decode_image_limited(f.path()).unwrap().dimensions(),
            (40, 20)
        );
        let p = write_test_png(40, 20);
        assert_eq!(
            decode_image_limited(p.path()).unwrap().dimensions(),
            (40, 20)
        );
    }

    #[test]
    fn probe_dims_match_oriented_decode() {
        // #792: the placeholder (#790) is sized from probe_image_dims, so it
        // must report the displayed (rotated) size, or the layout still jumps.
        for o in 1..=8u16 {
            let f = write_test_jpeg_with_orientation(40, 20, o);
            let decoded = decode_image_limited(f.path()).unwrap().dimensions();
            assert_eq!(probe_image_dims(f.path()), Some(decoded), "orientation {o}");
        }
    }

    #[test]
    fn halfblock_render_of_rotated_photo_is_portrait() {
        // #792 end to end through the path the app uses.
        let f = write_test_jpeg_with_orientation(400, 200, 6);
        let lines = render_image_with_limits(f.path(), 80, 40).expect("render");
        let cols = lines[0].width().saturating_sub(2);
        assert!(
            lines.len() * 2 > cols,
            "portrait expected: {} rows x {cols} cols",
            lines.len()
        );
    }

    #[test]
    fn probe_image_dims_reads_header() {
        let f = write_test_png(37, 11);
        assert_eq!(probe_image_dims(f.path()), Some((37, 11)));
        assert_eq!(
            probe_image_dims(Path::new("/nonexistent/siggy-767.png")),
            None
        );
    }

    #[test]
    fn max_render_concurrency_is_clamped() {
        let n = max_render_concurrency();
        assert!((2..=6).contains(&n), "cap {n} out of 2..=6");
    }

    #[test]
    fn encode_sixel_does_not_upscale_small_image() {
        use base64::Engine;
        // 6px tall source, huge cell target. The no-upscale clamp must keep the
        // encode near the source size (1 band) rather than blowing it up to the
        // 400px target (~67 bands).
        let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes(6, 6));
        let sixel =
            encode_sixel(&b64, 40, 40, (10, 10), SixelEncodeSettings::default()).expect("encode");
        assert!(
            sixel_band_count(&sixel) < 10,
            "small image was upscaled: {} bands",
            sixel_band_count(&sixel)
        );
    }

    #[test]
    fn encode_sixel_clamps_settings_out_of_range() {
        use base64::Engine;
        // Out-of-range palette/diffusion must not panic and still produce output.
        let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes(12, 12));
        let settings = SixelEncodeSettings {
            max_colors: 9999,
            diffusion: 5.0,
        };
        let sixel = encode_sixel(&b64, 6, 6, (8, 8), settings);
        assert!(sixel.is_some());
    }
}
