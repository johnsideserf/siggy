//! Generic helpers used by other parsers: attachments, link previews,
//! mentions, text styles, expiration formatting, MIME mapping.

use crate::signal::types::*;

/// The first of `keys` in `obj` that holds a non-empty string. signal-cli
/// writes an identifier it doesn't know as `null` rather than leaving the
/// key out, so `get(a).or_else(|| get(b))` stops at the null and never
/// reads `b` (#913).
pub(super) fn first_str<'a>(obj: &'a serde_json::Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .filter_map(|key| obj.get(key).and_then(|v| v.as_str()))
        .find(|s| !s.is_empty())
}

/// signal-cli's data directories, most likely first: `signal-cli` in
/// `XDG_DATA_HOME`, in the platform's data dir, and in the POSIX-style
/// `~/.local/share`, which it also uses on macOS and MSYS/WSL.
pub(crate) fn signal_cli_dirs() -> Vec<std::path::PathBuf> {
    let xdg = std::env::var_os("XDG_DATA_HOME").filter(|x| !x.is_empty());
    let bases = [
        xdg.map(std::path::PathBuf::from),
        dirs::data_dir(),
        dirs::home_dir().map(|home| home.join(".local").join("share")),
    ];
    let mut found: Vec<std::path::PathBuf> = Vec::new();
    for dir in bases.into_iter().flatten().map(|b| b.join("signal-cli")) {
        if !found.contains(&dir) {
            found.push(dir);
        }
    }
    found
}

/// Path of a sticker inside signal-cli's data dir, or `None` when the pack id
/// is not plain lowercase hex. Pack ids come off the wire, so the hex check
/// doubles as a path-traversal guard (#610).
pub(super) fn sticker_relative_path(pack_id: &str, sticker_id: i64) -> Option<std::path::PathBuf> {
    if pack_id.is_empty()
        || sticker_id < 0
        || !pack_id
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return None;
    }
    Some(
        std::path::PathBuf::from("stickers")
            .join(pack_id)
            .join(sticker_id.to_string()),
    )
}

/// Absolute path of a locally cached sticker file, or `None` when it is not
/// on disk. signal-cli caches sticker packs as WebP files under
/// `stickers/<packId>/<stickerId>` in one of [`signal_cli_dirs`].
pub(crate) fn sticker_local_path(sticker: &Sticker) -> Option<String> {
    let relative = sticker_relative_path(&sticker.pack_id, sticker.id)?;
    signal_cli_dirs()
        .into_iter()
        .map(|base| base.join(&relative))
        .find(|path| path.is_file())
        .map(|path| path.to_string_lossy().into_owned())
}

/// Last 8 chars of an attachment id, used to make generated or clashing
/// file names unique.
fn short_id(id: &str) -> &str {
    match id.char_indices().rev().nth(7) {
        Some((i, _)) => &id[i..],
        None => id,
    }
}

/// Strip path separators and traversal sequences from a file name so it
/// can't write outside the download directory.
fn sanitize_file_name(name: &str) -> String {
    name.replace(['/', '\\'], "_").replace("..", "_")
}

/// `download_dir.join(name)` if it resolves inside `download_dir`
/// (defense-in-depth against traversal and symlinks pointing out).
/// Returns the plain, non-canonical join, so callers keep the path the
/// user configured. Shared with the native backend (#643 U14).
pub(crate) fn contained_dest(
    download_dir: &std::path::Path,
    name: &str,
) -> Option<std::path::PathBuf> {
    let dest = download_dir.join(name);
    let canon_dir = download_dir
        .canonicalize()
        .unwrap_or_else(|_| download_dir.to_path_buf());
    let canon_dest = dest.canonicalize().unwrap_or_else(|_| canon_dir.join(name));
    canon_dest.starts_with(&canon_dir).then_some(dest)
}

/// Where an attachment's bytes come from: signal-cli's copy on disk, or a
/// temporary file the native backend downloaded into (#643 U14, #1058).
#[derive(Clone, Copy)]
enum Source<'a> {
    File(&'a std::path::Path),
    /// In the download directory, and moved instead of copied: whenever siggy
    /// stops, what has the final name is complete.
    #[allow(dead_code)] // constructed only by native-only `place_download`
    Temp(&'a std::path::Path),
}

impl Source<'_> {
    fn path(&self) -> &std::path::Path {
        let (Source::File(path) | Source::Temp(path)) = self;
        path
    }

    /// Open the bytes as a reader, with their length.
    fn open(&self) -> std::io::Result<(std::fs::File, u64)> {
        let f = std::fs::File::open(self.path())?;
        let len = f.metadata()?.len();
        Ok((f, len))
    }

    /// What to show when nothing could be saved: signal-cli's own copy,
    /// or nothing for a download.
    fn fallback(&self) -> Option<String> {
        match *self {
            Source::File(path) => Some(path.to_string_lossy().into_owned()),
            Source::Temp(_) => None,
        }
    }
}

/// Whether `a` and the file `b` have the same bytes. Compares lengths
/// first, then streams both in chunks, so large attachments are never
/// read whole.
fn same_content(a: Source<'_>, b: &std::path::Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (mut fa, len_a) = a.open()?;
    let mut fb = std::fs::File::open(b)?;
    if len_a != fb.metadata()?.len() {
        return Ok(false);
    }
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = fa.read(&mut ba)?;
        if n == 0 {
            // Equal lengths, so `b` must be at its end too.
            return Ok(fb.read(&mut bb[..1])? == 0);
        }
        fb.read_exact(&mut bb[..n])?;
        if ba[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

/// Outcome of trying to put `src` at one candidate path.
enum Placement {
    /// We created the file and copied `src` into it.
    Created,
    /// A file with the same bytes is already there.
    Same,
    /// Something else holds the name: try the next candidate.
    Taken,
    /// Creating or writing failed: fall back to `src`.
    Failed,
}

/// Put `src` at `dest` without ever touching a file that's already there.
/// `create_new` makes the existence check and the create one atomic step,
/// so a file appearing between a check and the copy can't be overwritten.
fn place_at(src: Source<'_>, dest: &std::path::Path) -> Placement {
    let taken = || match same_content(src, dest) {
        Ok(true) => Placement::Same,
        // Different bytes, or unreadable: not ours to reuse.
        _ => Placement::Taken,
    };
    if let Source::Temp(temp) = src {
        return match move_to_new(temp, dest) {
            Ok(()) => Placement::Created,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => taken(),
            Err(_) => Placement::Failed,
        };
    }
    let mut out = match create_new(dest) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return taken(),
        Err(_) => return Placement::Failed,
    };
    let copied = src
        .open()
        .and_then(|(mut input, _)| std::io::copy(&mut input, &mut out));
    drop(out);
    match copied {
        Ok(_) => Placement::Created,
        Err(_) => {
            let _ = std::fs::remove_file(dest);
            Placement::Failed
        }
    }
}

/// A new file at `path`, for the user's eyes only. Fails if there is one.
pub(crate) fn create_new(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// Move `temp` to `dest` in the same directory, unless there is a file. A
/// plain rename would replace that, so this gives the file a second name and
/// takes the first away.
fn move_to_new(temp: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    match std::fs::hard_link(temp, dest) {
        Ok(()) => {
            let _ = std::fs::remove_file(temp);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => claim_and_rename(temp, dest),
    }
}

/// [`move_to_new`] for file systems without hard links, such as exFAT: an
/// empty file takes the name, and the rename replaces only that one.
fn claim_and_rename(temp: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    drop(create_new(dest)?);
    std::fs::rename(temp, dest).inspect_err(|_| {
        let _ = std::fs::remove_file(dest);
    })
}

/// Most suffixed names (`-2`, `-3`, ...) tried after `<stem>-<shortid>`
/// before giving up and pointing at signal-cli's own copy.
const MAX_NAME_SUFFIX: u32 = 100;

pub(crate) fn parse_attachment(
    value: &serde_json::Value,
    download_dir: &std::path::Path,
) -> Option<Attachment> {
    let id = value.get("id").and_then(|v| v.as_str())?.to_string();
    let content_type = value
        .get("contentType")
        .and_then(|v| v.as_str())
        .unwrap_or("application/octet-stream")
        .to_string();
    let filename = value.get("filename").and_then(|v| v.as_str());

    // Sanitize the effective name (may be generated if filename is missing)
    let effective_name = sanitize_attachment_name(filename, &id, &content_type);

    let dest = contained_dest(download_dir, &effective_name)?;

    // Find source: "file" field from JSON, or signal-cli's attachment storage
    let src = value
        .get("file")
        .and_then(|v| v.as_str())
        .map(std::path::PathBuf::from)
        .or_else(|| find_signal_cli_attachment(&id, &content_type))
        .filter(|p| p.exists());
    let readable_src = src.as_deref().filter(|p| {
        std::fs::File::open(p)
            .and_then(|f| f.metadata())
            .is_ok_and(|m| m.is_file())
    });

    let (final_name, local_path, created_by_siggy) = if let Some(readable) = readable_src {
        let _ = std::fs::create_dir_all(download_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(download_dir, std::fs::Permissions::from_mode(0o700));
        }
        place_attachment(
            Source::File(readable),
            &effective_name,
            short_id(&id),
            download_dir,
        )
    } else {
        // No usable source (missing, a directory, or unreadable): with
        // nothing to compare against we can't tell whether an existing
        // `dest` is this attachment, so keep the pre-#793 behaviour: reuse
        // it (not created by siggy), else point at the source if it exists
        // (the old copy-failure path), else no file.
        let local = if dest.exists() {
            Some(dest.to_string_lossy().into_owned())
        } else {
            src.map(|p| p.to_string_lossy().into_owned())
        };
        (effective_name, local, false)
    };

    Some(Attachment {
        id,
        content_type,
        filename: Some(final_name),
        local_path,
        created_by_siggy,
        missing: None,
    })
}

/// Save `src` into `download_dir` under `name`, or, if a file with other
/// bytes already holds that name (#793), under `<stem>-<shortid>.<ext>`,
/// then `<stem>-<shortid>-2.<ext>`, ... A file with the same bytes is
/// reused. Returns `(name shown, local_path, created_by_siggy)`, where
/// `created_by_siggy` is true only when this call wrote the file (#787).
fn place_attachment(
    src: Source<'_>,
    name: &str,
    short_id: &str,
    download_dir: &std::path::Path,
) -> (String, Option<String>, bool) {
    let (stem, ext) = match name.rfind('.') {
        // A leading dot (".bashrc") is part of the name, not an extension.
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let candidates = std::iter::once(name.to_string())
        .chain(std::iter::once(format!("{stem}-{short_id}{ext}")))
        .chain((2..=MAX_NAME_SUFFIX).map(|n| format!("{stem}-{short_id}-{n}{ext}")));
    let fallback = || src.fallback();
    for candidate in candidates {
        let candidate = sanitize_file_name(&candidate);
        let Some(dest) = contained_dest(download_dir, &candidate) else {
            continue;
        };
        let local = Some(dest.to_string_lossy().into_owned());
        match place_at(src, &dest) {
            Placement::Created => return (candidate, local, true),
            Placement::Same => return (candidate, local, false),
            Placement::Taken => {}
            Placement::Failed => return (name.to_string(), fallback(), false),
        }
    }
    crate::debug_log::logf(format_args!(
        "attachment {name}: no free name after {MAX_NAME_SUFFIX} suffixes, not saved"
    ));
    (name.to_string(), fallback(), false)
}

/// Create the download directory for a file of the native backend's.
#[allow(dead_code)]
pub(crate) fn create_download_dir(download_dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(download_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(download_dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Give the complete download `temp`, a file in `download_dir`, its name by
/// the same rules as signal-cli attachments (#643 U14): `name` must come from
/// [`sanitize_attachment_name`]; a different file already holding the name
/// is never touched or reused (#793), it gets a suffixed name instead, and
/// a file with the same bytes is reused. Returns `(name shown, local_path,
/// created_by_siggy)`; `local_path` is `None` when nothing could be saved.
/// `temp` is gone afterwards.
// Only the native backend's files come this way. The fuzz lib target compiles
// this file too.
#[allow(dead_code)]
pub(crate) fn place_download(
    temp: &std::path::Path,
    name: &str,
    id: &str,
    download_dir: &std::path::Path,
) -> (String, Option<String>, bool) {
    let placed = place_attachment(Source::Temp(temp), name, short_id(id), download_dir);
    let _ = std::fs::remove_file(temp);
    placed
}

/// Parse link previews from a dataMessage / sentMessage object.
pub(super) fn parse_link_previews(
    data: &serde_json::Value,
    download_dir: &std::path::Path,
) -> Vec<LinkPreview> {
    // signal-cli uses "previews" (plural) in some versions, "preview" in others
    let arr = data
        .get("previews")
        .or_else(|| data.get("preview"))
        .and_then(|v| v.as_array());
    let Some(arr) = arr else { return Vec::new() };
    arr.iter()
        .filter_map(|p| {
            let url = p.get("url").and_then(|v| v.as_str())?.to_string();
            let title = p
                .get("title")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let description = p
                .get("description")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let image = p
                .get("image")
                .and_then(|img| parse_attachment(img, download_dir));
            let image_created_by_siggy = image.as_ref().is_some_and(|a| a.created_by_siggy);
            let image_path = image.and_then(|att| att.local_path);
            Some(LinkPreview {
                url,
                title,
                description,
                image_path,
                image_created_by_siggy,
            })
        })
        .collect()
}

/// Whether `id` can be (the start of) a file name, on any platform.
/// signal-cli's attachment ids are the names of its files.
fn is_file_name(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('.') && !id.contains(['/', '\\', ':'])
}

/// Look for an attachment file in signal-cli's data directory by attachment ID.
/// signal-cli stores attachments as `attachments/{id}.{ext}` in one of
/// [`signal_cli_dirs`].
fn find_signal_cli_attachment(id: &str, content_type: &str) -> Option<std::path::PathBuf> {
    if !is_file_name(id) {
        return None;
    }
    let ext = mime_to_ext(content_type);

    for attachments_dir in signal_cli_dirs().iter().map(|d| d.join("attachments")) {
        // Try with MIME-derived extension first
        let with_ext = attachments_dir.join(format!("{id}.{ext}"));
        if with_ext.exists() {
            return Some(with_ext);
        }

        // Scan directory for files matching the attachment ID
        if let Ok(entries) = std::fs::read_dir(&attachments_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with(id) {
                    return Some(entry.path());
                }
            }
        }
    }

    None
}

/// Map common MIME types to file extensions
pub(crate) fn mime_to_ext(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/heic" => "heic",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "audio/mpeg" => "mp3",
        "audio/ogg" => "ogg",
        "audio/aac" => "aac",
        "audio/mp4" => "m4a",
        "audio/wav" => "wav",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        _ => "bin",
    }
}

/// Map file extensions to MIME types. Case-insensitive. Covers outgoing uploads.
/// Used by the native backend for encoding attachment metadata.
#[allow(dead_code)]
pub(crate) fn ext_to_mime(path: &std::path::Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    let mime = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "aac" => "audio/aac",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    };

    mime.to_string()
}

/// Sanitize an attachment filename to prevent path traversal attacks.
/// Generates a name from attachment ID + MIME type if filename is None.
/// Strips doubled extensions, path separators, and traversal sequences.
pub(crate) fn sanitize_attachment_name(
    filename: Option<&str>,
    id: &str,
    content_type: &str,
) -> String {
    // Generate a filename if signal-cli didn't provide one
    let mut effective_name = filename.map(str::to_string).unwrap_or_else(|| {
        // signal-cli's ids can end in an extension already, as `vn1.m4a` does.
        let is_ext = |ext: &str| {
            (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric())
        };
        let (stem, ext) = match id.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && is_ext(ext) => (stem, ext),
            _ => (id, mime_to_ext(content_type)),
        };
        // Use last 8 chars of attachment ID for uniqueness
        format!("{}.{ext}", short_id(stem))
    });

    // Strip doubled extension (e.g. "photo.jpg.jpg" → "photo.jpg")
    if let Some(dot_pos) = effective_name.rfind('.') {
        let ext = &effective_name[dot_pos..]; // e.g. ".jpg"
        let base = &effective_name[..dot_pos];
        if base.ends_with(ext) {
            effective_name = base.to_string();
        }
    }

    // Sanitize filename: strip path separators and traversal sequences
    // to prevent writes outside the download directory.
    effective_name = sanitize_file_name(&effective_name);
    if effective_name.is_empty() {
        effective_name = format!("{}.bin", short_id(id));
    }

    effective_name
}

/// Format an expiration timer value as a human-readable string.
/// `pub(crate)`: the native receive mapper (#642 U11) emits the same
/// system-message copy so timer changes render identically per engine.
pub(crate) fn format_expiration(seconds: i64) -> String {
    if seconds == 0 {
        return "Disappearing messages disabled".to_string();
    }
    let (n, unit) = if seconds < 60 {
        (seconds, "second")
    } else if seconds < 3600 {
        (seconds / 60, "minute")
    } else if seconds < 86400 {
        (seconds / 3600, "hour")
    } else if seconds < 604800 {
        (seconds / 86400, "day")
    } else {
        (seconds / 604800, "week")
    };
    let plural = if n == 1 { "" } else { "s" };
    format!("Disappearing messages set to {n} {unit}{plural}")
}

/// Parse mentions from a data/sync message.
/// signal-cli uses "mentions" array with "uuid" field; fall back to legacy "bodyRanges" with "mentionUuid".
pub(super) fn parse_mentions(data: &serde_json::Value) -> Vec<Mention> {
    let arr = data
        .get("mentions")
        .and_then(|v| v.as_array())
        .or_else(|| data.get("bodyRanges").and_then(|v| v.as_array()));

    arr.map(|items| {
        items
            .iter()
            .filter_map(|r| {
                let start = r.get("start").and_then(|v| v.as_u64())? as usize;
                let length = r.get("length").and_then(|v| v.as_u64())? as usize;
                let uuid = first_str(r, &["uuid", "mentionUuid"])?.to_string();
                Some(Mention {
                    start,
                    length,
                    uuid,
                })
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Parse text styles from a data message's textStyles array (or bodyRanges style entries).
pub(super) fn parse_text_styles(data: &serde_json::Value) -> Vec<TextStyle> {
    // Try textStyles array first, then fall back to bodyRanges entries with "style" field
    let arr = data
        .get("textStyles")
        .and_then(|v| v.as_array())
        .or_else(|| data.get("bodyRanges").and_then(|v| v.as_array()));

    arr.map(|items| {
        items
            .iter()
            .filter_map(|r| {
                let start = r.get("start").and_then(|v| v.as_u64())? as usize;
                let length = r.get("length").and_then(|v| v.as_u64())? as usize;
                let style_str = r.get("style").and_then(|v| v.as_str())?;
                let style = match style_str {
                    "BOLD" => StyleType::Bold,
                    "ITALIC" => StyleType::Italic,
                    "STRIKETHROUGH" => StyleType::Strikethrough,
                    "MONOSPACE" => StyleType::Monospace,
                    "SPOILER" => StyleType::Spoiler,
                    _ => return None,
                };
                Some(TextStyle {
                    start,
                    length,
                    style,
                })
            })
            .collect()
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_str_skips_null_non_string_and_empty() {
        let obj = serde_json::json!({ "null": null, "number": 5, "empty": "", "a": "A", "b": "B" });
        let all = ["missing", "null", "number", "empty", "b", "a"];
        assert_eq!(first_str(&obj, &all), Some("B"));
        assert_eq!(first_str(&obj, &all[..4]), None);
    }

    /// Where there are no hard links. The name can be taken there too.
    #[test]
    fn a_claimed_name_is_never_someone_elses() {
        let dir = tempfile::tempdir().unwrap();
        let (temp, dest) = (dir.path().join("temp"), dir.path().join("a.jpg"));
        std::fs::write(&temp, b"new").unwrap();
        std::fs::write(&dest, b"the user's").unwrap();
        let e = claim_and_rename(&temp, &dest).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&dest).unwrap(), b"the user's");

        std::fs::remove_file(&dest).unwrap();
        claim_and_rename(&temp, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
        assert!(!temp.exists());
        // Nothing to move: the name is free again.
        std::fs::remove_file(&dest).unwrap();
        assert!(claim_and_rename(&temp, &dest).is_err());
        assert!(!dest.exists());
    }

    #[test]
    fn sticker_relative_path_builds_hex_paths_only() {
        assert_eq!(
            sticker_relative_path("3044281a51307306e5442f2e9070953a", 5),
            Some(std::path::PathBuf::from(
                "stickers/3044281a51307306e5442f2e9070953a/5"
            ))
        );
        // Wire-controlled pack ids must not escape the stickers directory.
        assert_eq!(sticker_relative_path("../../../etc", 0), None);
        assert_eq!(sticker_relative_path("abc/def", 0), None);
        assert_eq!(sticker_relative_path("ABCDEF", 0), None); // uppercase
        assert_eq!(sticker_relative_path("", 0), None);
        assert_eq!(sticker_relative_path("abcdef", -1), None);
    }

    #[test]
    fn attachment_ids_are_file_names() {
        for id in ["fictional-id.png", "5000000000000000001", "a_b-C..d"] {
            assert!(is_file_name(id), "{id}");
        }
        for id in ["", "..", ".x", "/a", "a/b", r"a\b", r"\\a\b", "C:a", "C:"] {
            assert!(!is_file_name(id), "{id}");
            assert_eq!(find_signal_cli_attachment(id, "image/png"), None);
        }
    }

    // #787 provenance: `created_by_siggy` is true only for a fresh copy.
    // (This file is also compiled into the lib target, which has no
    // `test_support`; each TempDir guard is dropped at the end of its test.)

    fn att_json(src: &std::path::Path, filename: &str) -> serde_json::Value {
        serde_json::json!({
            "id": "abcdefgh12345678",
            "contentType": "application/pdf",
            "filename": filename,
            "file": src.to_string_lossy(),
        })
    }

    #[test]
    fn parse_attachment_fresh_copy_is_created_by_siggy() {
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("blob");
        std::fs::write(&src, b"pdf").unwrap();

        let att = parse_attachment(&att_json(&src, "doc.pdf"), dl.path()).unwrap();

        let dest = dl.path().join("doc.pdf");
        assert!(att.created_by_siggy);
        assert_eq!(att.local_path.as_deref(), Some(&*dest.to_string_lossy()));
        assert!(dest.is_file());
    }

    /// #793: an existing file of the same name but other bytes is never
    /// touched or reused; the incoming one gets its own suffixed file.
    #[test]
    fn parse_attachment_name_clash_with_user_file_gets_own_file() {
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("blob");
        std::fs::write(&src, b"attacker").unwrap();
        let existing = dl.path().join("secret.pdf");
        std::fs::write(&existing, b"user's own").unwrap();

        let att = parse_attachment(&att_json(&src, "secret.pdf"), dl.path()).unwrap();

        let own = dl.path().join("secret-12345678.pdf");
        assert!(att.created_by_siggy, "siggy wrote the suffixed file");
        assert_eq!(att.local_path.as_deref(), Some(&*own.to_string_lossy()));
        assert_eq!(att.filename.as_deref(), Some("secret-12345678.pdf"));
        assert_eq!(std::fs::read(&own).unwrap(), b"attacker");
        assert_eq!(std::fs::read(&existing).unwrap(), b"user's own");
    }

    /// Guard: an existing file with identical bytes is reused, and since
    /// siggy did not write it this time, it is not ours to delete.
    #[test]
    fn parse_attachment_reusing_identical_existing_dest_is_not_created_by_siggy() {
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("blob");
        std::fs::write(&src, b"same bytes").unwrap();
        let existing = dl.path().join("secret.pdf");
        std::fs::write(&existing, b"same bytes").unwrap();

        let att = parse_attachment(&att_json(&src, "secret.pdf"), dl.path()).unwrap();

        assert!(!att.created_by_siggy, "reused file is not ours to delete");
        assert_eq!(
            att.local_path.as_deref(),
            Some(&*existing.to_string_lossy())
        );
        assert_eq!(att.filename.as_deref(), Some("secret.pdf"));
        assert_eq!(std::fs::read_dir(dl.path()).unwrap().count(), 1);
    }

    /// #793: two different attachments with the same filename land in two
    /// files, each holding its own bytes.
    #[test]
    fn parse_attachment_same_name_different_bytes_gives_two_files() {
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src_a = src_dir.path().join("a");
        let src_b = src_dir.path().join("b");
        std::fs::write(&src_a, b"first photo").unwrap();
        std::fs::write(&src_b, b"second photo").unwrap();
        let json = |src: &std::path::Path, id: &str| {
            serde_json::json!({
                "id": id, "contentType": "image/jpeg",
                "filename": "photo.jpg", "file": src.to_string_lossy(),
            })
        };

        let a = parse_attachment(&json(&src_a, "aaaaaaaa11111111"), dl.path()).unwrap();
        let b = parse_attachment(&json(&src_b, "bbbbbbbb22222222"), dl.path()).unwrap();

        let path_a = dl.path().join("photo.jpg");
        let path_b = dl.path().join("photo-22222222.jpg");
        assert_eq!(a.local_path.as_deref(), Some(&*path_a.to_string_lossy()));
        assert_eq!(b.local_path.as_deref(), Some(&*path_b.to_string_lossy()));
        assert_eq!(b.filename.as_deref(), Some("photo-22222222.jpg"));
        assert!(a.created_by_siggy && b.created_by_siggy);
        assert_eq!(std::fs::read(&path_a).unwrap(), b"first photo");
        assert_eq!(std::fs::read(&path_b).unwrap(), b"second photo");
    }

    /// Guard: replaying the same attachment reuses the file it made.
    #[test]
    fn parse_attachment_replay_reuses_same_file() {
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("blob");
        std::fs::write(&src, b"pdf bytes").unwrap();

        let first = parse_attachment(&att_json(&src, "doc.pdf"), dl.path()).unwrap();
        let again = parse_attachment(&att_json(&src, "doc.pdf"), dl.path()).unwrap();

        assert_eq!(first.local_path, again.local_path);
        assert!(first.created_by_siggy);
        assert!(!again.created_by_siggy);
        assert_eq!(std::fs::read_dir(dl.path()).unwrap().count(), 1);
    }

    /// #793: the suffix chain moves on past every taken name.
    #[test]
    fn parse_attachment_suffix_chain_skips_taken_names() {
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("blob");
        std::fs::write(&src, b"incoming").unwrap();
        std::fs::write(dl.path().join("x.pdf"), b"one").unwrap();
        std::fs::write(dl.path().join("x-12345678.pdf"), b"two").unwrap();

        let att = parse_attachment(&att_json(&src, "x.pdf"), dl.path()).unwrap();

        let want = dl.path().join("x-12345678-2.pdf");
        assert_eq!(att.local_path.as_deref(), Some(&*want.to_string_lossy()));
        assert_eq!(att.filename.as_deref(), Some("x-12345678-2.pdf"));
        assert!(att.created_by_siggy);
        assert_eq!(std::fs::read(&want).unwrap(), b"incoming");
        assert_eq!(std::fs::read(dl.path().join("x.pdf")).unwrap(), b"one");
        assert_eq!(
            std::fs::read(dl.path().join("x-12345678.pdf")).unwrap(),
            b"two"
        );
    }

    /// When every candidate name is taken by other bytes, the attachment
    /// points at signal-cli's own copy and nothing new is written.
    #[test]
    fn parse_attachment_suffix_cap_falls_back_to_source() {
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("blob");
        std::fs::write(&src, b"incoming").unwrap();
        std::fs::write(dl.path().join("x.pdf"), b"taken").unwrap();
        std::fs::write(dl.path().join("x-12345678.pdf"), b"taken").unwrap();
        for n in 2..=MAX_NAME_SUFFIX {
            std::fs::write(dl.path().join(format!("x-12345678-{n}.pdf")), b"taken").unwrap();
        }
        let before = std::fs::read_dir(dl.path()).unwrap().count();

        let att = parse_attachment(&att_json(&src, "x.pdf"), dl.path()).unwrap();

        assert_eq!(att.local_path.as_deref(), Some(&*src.to_string_lossy()));
        assert!(!att.created_by_siggy, "signal-cli's copy is not ours");
        assert_eq!(std::fs::read_dir(dl.path()).unwrap().count(), before);
    }

    /// #793: a name without an extension gets the suffix appended.
    #[test]
    fn parse_attachment_no_extension_clash_appends_suffix() {
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("blob");
        std::fs::write(&src, b"incoming").unwrap();
        std::fs::write(dl.path().join("README"), b"user's").unwrap();

        let att = parse_attachment(&att_json(&src, "README"), dl.path()).unwrap();

        let want = dl.path().join("README-12345678");
        assert_eq!(att.local_path.as_deref(), Some(&*want.to_string_lossy()));
        assert!(att.created_by_siggy);
        assert_eq!(std::fs::read(&want).unwrap(), b"incoming");
    }

    /// Guard: with no source to compare against, an existing dest is
    /// reused as before (unchanged behaviour).
    #[test]
    fn parse_attachment_missing_source_reuses_existing_dest() {
        let dl = tempfile::tempdir().unwrap();
        let existing = dl.path().join("x.pdf");
        std::fs::write(&existing, b"already here").unwrap();
        let missing = dl.path().join("nope").join("missing");

        let att = parse_attachment(&att_json(&missing, "x.pdf"), dl.path()).unwrap();

        assert!(!att.created_by_siggy);
        assert_eq!(
            att.local_path.as_deref(),
            Some(&*existing.to_string_lossy())
        );
        assert_eq!(std::fs::read(&existing).unwrap(), b"already here");
    }

    /// A file siggy writes is private to the user.
    #[cfg(unix)]
    #[test]
    fn parse_attachment_new_file_is_mode_0600() {
        use std::os::unix::fs::PermissionsExt;
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("blob");
        std::fs::write(&src, b"pdf").unwrap();
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o644)).unwrap();

        let att = parse_attachment(&att_json(&src, "doc.pdf"), dl.path()).unwrap();

        let mode = std::fs::metadata(att.local_path.unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn parse_attachment_copy_failure_is_not_created_by_siggy() {
        let dl = tempfile::tempdir().unwrap();
        // A directory as the source: it exists, but fs::copy refuses it,
        // so local_path falls back to the source.
        let src_dir = tempfile::tempdir().unwrap();

        let att = parse_attachment(&att_json(src_dir.path(), "dir.pdf"), dl.path()).unwrap();

        assert!(!att.created_by_siggy);
        assert_eq!(
            att.local_path.as_deref(),
            Some(&*src_dir.path().to_string_lossy())
        );
    }

    #[test]
    fn parse_attachment_without_file_is_not_created_by_siggy() {
        let dl = tempfile::tempdir().unwrap();
        let missing = dl.path().join("nope").join("missing");

        let att = parse_attachment(&att_json(&missing, "x.pdf"), dl.path()).unwrap();

        assert!(!att.created_by_siggy);
    }

    #[test]
    fn link_preview_image_carries_the_copy_flag() {
        let src_dir = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let src = src_dir.path().join("thumb");
        std::fs::write(&src, b"jpg").unwrap();
        let data = serde_json::json!({
            "previews": [{"url": "https://e.x", "image": {
                "id": "img1", "contentType": "image/jpeg",
                "filename": "thumb.jpg", "file": src.to_string_lossy(),
            }}]
        });

        let first = parse_link_previews(&data, dl.path());
        let again = parse_link_previews(&data, dl.path());

        assert!(first[0].image_created_by_siggy);
        assert!(!again[0].image_created_by_siggy, "second parse reuses it");
    }

    #[test]
    fn traversal_names_are_sanitized_and_contained() {
        let dir = tempfile::tempdir().unwrap();
        let canon_dir = dir
            .path()
            .canonicalize()
            .unwrap_or_else(|_| dir.path().to_path_buf());
        for hostile in ["../../.bashrc", "/etc/passwd", "..\\..\\evil.exe"] {
            let name = sanitize_attachment_name(Some(hostile), "attid1234", "text/plain");
            assert!(
                !name.contains('/') && !name.contains('\\') && !name.contains(".."),
                "sanitized name must not carry separators or traversal: {name}"
            );
            let dest =
                contained_dest(dir.path(), &name).expect("sanitized name must be containable");
            // Verify contained_dest returns a path that stays within the download dir
            let canon_dest = dest
                .canonicalize()
                .unwrap_or_else(|_| canon_dir.join(&name));
            assert!(
                canon_dest.starts_with(&canon_dir),
                "canonicalized path must be within download dir"
            );
        }
    }

    #[test]
    fn missing_filename_generates_id_derived_name() {
        // Last 8 chars of the id + mime-derived extension - the exact
        // generation parse_attachment performs today ("someattachmentid"
        // is 16 chars; its last 8 are "chmentid"). If mime_to_ext maps
        // image/jpeg to something other than "jpg", fix THIS literal to
        // match the existing helper, never the helper to match the test.
        let name = sanitize_attachment_name(None, "someattachmentid", "image/jpeg");
        assert_eq!(name, "chmentid.jpg");
        let name = sanitize_attachment_name(None, "someattachmentid.m4a", "audio/aac");
        assert_eq!(name, "chmentid.m4a");
        let name = sanitize_attachment_name(None, "some.attachment-id", "audio/aac");
        assert_eq!(name, "hment-id.aac");
    }

    #[test]
    fn ext_to_mime_maps_common_types() {
        use std::path::Path;
        assert_eq!(ext_to_mime(Path::new("a.jpg")), "image/jpeg");
        assert_eq!(ext_to_mime(Path::new("a.PNG")), "image/png");
        assert_eq!(ext_to_mime(Path::new("a.gif")), "image/gif");
        assert_eq!(ext_to_mime(Path::new("a.webp")), "image/webp");
        assert_eq!(ext_to_mime(Path::new("a.mp4")), "video/mp4");
        assert_eq!(ext_to_mime(Path::new("a.aac")), "audio/aac");
        assert_eq!(ext_to_mime(Path::new("a.pdf")), "application/pdf");
        assert_eq!(
            ext_to_mime(Path::new("a.unknownext")),
            "application/octet-stream"
        );
        assert_eq!(ext_to_mime(Path::new("noext")), "application/octet-stream");
    }

    // std::os::unix::fs::symlink does not exist on Windows, so the gate
    // must be compile-time, not the runtime is_ok() skip below.
    #[cfg(unix)]
    #[test]
    fn contained_dest_preserves_symlink_paths() {
        // Regression test: contained_dest must return the non-canonical path
        // (symlink path as passed) not the canonical target, so parse_attachment
        // preserves symlink/relative-path handling for byte-identical behavior.
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path();

        // Try to create a symlink; skip test on systems that don't support it
        let link_path = dir_path.parent().unwrap().join("download_link");
        if std::os::unix::fs::symlink(dir_path, &link_path).is_ok() {
            // Test 1: valid name through symlink returns symlink path, not canonical
            let dest =
                contained_dest(&link_path, "file.txt").expect("valid name must be contained");
            assert!(
                dest.starts_with(&link_path),
                "returned path should start with symlink path, not canonical: {dest:?}"
            );

            // Test 2: traversal name is still rejected despite symlink
            let traversal_name =
                sanitize_attachment_name(Some("../../etc/passwd"), "id123", "text/plain");
            assert!(
                !traversal_name.contains('/')
                    && !traversal_name.contains('\\')
                    && !traversal_name.contains(".."),
                "traversal should be sanitized: {traversal_name}"
            );
            let result = contained_dest(&link_path, &traversal_name);
            assert!(result.is_some(), "sanitized name must be containable");

            // Clean up symlink
            let _ = std::fs::remove_file(&link_path);
        }
    }
}
