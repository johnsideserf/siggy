//! Deleting the attachment files siggy copied into `download_dir` (#787).
//!
//! When a disappearing message expires, or its sender remotely deletes it,
//! the copies siggy made of its attachments (images, other files, voice
//! notes, link-preview images) are deleted too. [`remove_unreferenced`] is
//! the single place that decides which files go; `App::remove_attachment_files`
//! wraps it and evicts the in-memory image caches.
//!
//! Candidates come ONLY from provenance: the `attachment_files` rows that
//! record each file `parse_attachment` itself copied for a message. Message
//! bodies are sender-controlled and `parse_attachment` reuses a file that
//! already exists (#793), so a path read from a body could name any file the
//! user keeps in the download dir; bodies are never a source of candidates.
//!
//! A candidate is then deleted only when it also canonicalizes to a regular
//! file inside the canonical `download_dir` and no surviving message row
//! still references it (a later message may legitimately reuse the file
//! until #793 is fixed). Body parsing below serves only that reference scan,
//! where over-matching can only keep a file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::db::Database;
use crate::signal::types::LinkPreview;

/// Comparison form of a path: backslashes become forward slashes, the same
/// transform `path_to_file_uri` applies when it writes an attachment body.
fn norm(path: &str) -> String {
    path.replace('\\', "/")
}

/// The file path of a siggy-generated attachment row body:
/// `[image: label](file:///…)`, `[attachment: label](file:///…)` or
/// `[voice ▶ label](file:///…)`. Ordinary text that merely contains a
/// `file://` URI yields nothing. The URI is taken from the LAST `](file://`
/// up to the closing `)`, so a sender-chosen label cannot shift it.
fn attachment_body_path(body: &str) -> Option<String> {
    let generated = body.starts_with("[image: ")
        || body.starts_with("[attachment: ")
        || body.starts_with("[voice \u{25b6} ");
    if !generated {
        return None;
    }
    let inner = body.strip_suffix(')')?;
    let pos = inner.rfind("](file://")?;
    let path = crate::app::file_uri_to_path(&inner[pos + 2..]);
    (!path.is_empty()).then_some(path)
}

/// The link-preview image path stored in a `link_preview` JSON column.
fn preview_image_path(link_preview: Option<&str>) -> Option<String> {
    let preview: LinkPreview = serde_json::from_str(link_preview?).ok()?;
    preview.image_path.filter(|p| !p.is_empty())
}

/// The image/attachment path and link-preview image path of one message
/// row, as written (not normalized). Used to evict the thumbnail cache
/// (#788) for rows that expire or are deleted; over-matching there only
/// drops our own cached copies, so sender-controlled bodies are fine.
pub(crate) fn row_file_paths(body: &str, link_preview: Option<&str>, out: &mut Vec<String>) {
    out.extend(attachment_body_path(body));
    out.extend(preview_image_path(link_preview));
}

/// Every path a surviving row may refer to, in [`norm`] form: its
/// attachment path, its link-preview image, and any other `file://` URI in
/// the body. Deliberately broad, since over-matching only ever keeps a file.
fn referenced_paths(body: &str, link_preview: Option<&str>, out: &mut HashSet<String>) {
    for p in attachment_body_path(body)
        .into_iter()
        .chain(preview_image_path(link_preview))
    {
        out.insert(norm(&p));
    }
    let mut rest = body;
    while let Some(pos) = rest.find("file://") {
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| c.is_whitespace() || c == ')')
            .unwrap_or(tail.len());
        out.insert(norm(&crate::app::file_uri_to_path(&tail[..end])));
        rest = &tail["file://".len()..];
    }
}

/// The final path component in [`norm`] form, for cheap pre-filtering.
fn file_name_of(normed: &str) -> &str {
    normed.rsplit('/').next().unwrap_or(normed)
}

/// Delete the candidate files that pass the rules in the module docs.
/// `candidates` must come from provenance (`Database::take_attachment_files`),
/// never from message bodies. Returns the deleted files, each as both the candidate string it came in
/// as and its canonical path, so callers can evict caches keyed by either.
/// Failures go to the debug log; nothing here is user-visible or panics.
pub(crate) fn remove_unreferenced(
    candidates: Vec<String>,
    download_dir: &Path,
    db: &Database,
) -> Vec<String> {
    if candidates.is_empty() {
        return Vec::new();
    }
    // An empty or missing download dir means there is nothing of ours.
    let Ok(canon_dir) = download_dir.canonicalize() else {
        return Vec::new();
    };

    // (a) + (c): inside the download dir, a regular file. canonicalize
    // resolves symlinks, so a link inside the dir pointing out is judged by
    // its target and rejected.
    let mut seen = HashSet::new();
    let mut eligible: Vec<(String, PathBuf)> = Vec::new();
    for cand in candidates {
        if cand.is_empty() || !seen.insert(norm(&cand)) {
            continue;
        }
        let Ok(canon) = Path::new(&cand).canonicalize() else {
            continue; // already gone, or never existed
        };
        if canon == canon_dir || !canon.starts_with(&canon_dir) {
            continue;
        }
        if !std::fs::symlink_metadata(&canon).is_ok_and(|m| m.is_file()) {
            continue;
        }
        eligible.push((cand, canon));
    }
    if eligible.is_empty() {
        return Vec::new();
    }

    // (b): one scan over the surviving rows for the whole batch.
    let rows = match db.attachment_reference_rows() {
        Ok(rows) => rows,
        Err(e) => {
            // Without the reference set we cannot prove a file is unshared.
            crate::debug_log::logf(format_args!("attachment cleanup: reference scan: {e}"));
            return Vec::new();
        }
    };
    let mut referenced: HashSet<String> = HashSet::new();
    for (body, link_preview) in &rows {
        referenced_paths(body, link_preview.as_deref(), &mut referenced);
    }

    let mut removed = Vec::new();
    for (cand, canon) in eligible {
        let canon_str = canon.to_string_lossy().into_owned();
        if referenced.contains(&norm(&cand)) || referenced.contains(&norm(&canon_str)) {
            continue;
        }
        // A reference spelled differently (e.g. through a symlinked
        // download_dir) can still name the same file: canonicalize the
        // references that share the file name.
        let name = file_name_of(&norm(&canon_str)).to_string();
        let shared = referenced.iter().any(|r| {
            file_name_of(r) == name && Path::new(r).canonicalize().is_ok_and(|c| c == canon)
        });
        if shared {
            continue;
        }
        match std::fs::remove_file(&canon) {
            Ok(()) => {
                removed.push(cand);
                removed.push(canon_str);
            }
            Err(e) => crate::debug_log::logf(format_args!(
                "attachment cleanup: remove {}: {e}",
                canon.display()
            )),
        }
    }
    removed
}

/// Drop cache entries whose key names one of the `removed` paths.
pub(crate) fn evict<V>(
    cache: &mut std::collections::HashMap<String, V>,
    removed: &HashSet<String>,
) {
    cache.retain(|k, _| !removed.contains(&norm(k)));
}

/// [`norm`] form of each removed path, for [`evict`].
pub(crate) fn removed_set(removed: &[String]) -> HashSet<String> {
    removed.iter().map(|p| norm(p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_body_path_reads_generated_rows_only() {
        assert_eq!(
            attachment_body_path("[image: a.png](file:///dl/a.png)").as_deref(),
            Some(if cfg!(windows) {
                "dl/a.png"
            } else {
                "/dl/a.png"
            })
        );
        assert!(attachment_body_path("[voice \u{25b6} v.ogg 0:03](file:///dl/v.ogg)").is_some());
        assert!(attachment_body_path("[attachment: x.pdf](file:///dl/x.pdf)").is_some());
        // Plain text quoting a URI is not an attachment row.
        assert_eq!(attachment_body_path("see file:///dl/a.png"), None);
        assert_eq!(attachment_body_path("[image: a.png]"), None);
    }

    #[test]
    fn attachment_body_path_ignores_uri_in_label() {
        let body = "[image: x](file:///dl/victim)](file:///dl/real.png)";
        let p = attachment_body_path(body).unwrap();
        assert!(p.ends_with("dl/real.png"), "{p}");
    }

    #[test]
    fn preview_image_path_reads_json() {
        let json =
            r#"{"url":"https://e.x","title":null,"description":null,"image_path":"/dl/p.jpg"}"#;
        assert_eq!(preview_image_path(Some(json)).as_deref(), Some("/dl/p.jpg"));
        assert_eq!(preview_image_path(Some("not json")), None);
        assert_eq!(preview_image_path(None), None);
    }
}
