//! Which file a message row names, and whether siggy uses it.
//!
//! Only attachment rows name files: siggy writes their body itself, as
//! `[image: label](file:///…)` (or `attachment`, `voice ▶`), and marks them
//! `is_attachment`. The text of a message is never read as a path, whatever
//! it looks like.
//!
//! Where the file may be depends on whose row it is. Received files are
//! where siggy or signal-cli save them ([`ReceivedDirs`]); the files we send
//! can be anywhere on this computer. This is decided from the path's text
//! alone, before the file system is asked anything about it.
//!
//! A symlink inside one of the directories is followed when an image is
//! shown. Opening a file (`app::classify_file_open`) also requires the
//! link's target to be in the download directory.

use std::path::{Path, PathBuf};

use crate::conversation_store::DisplayMessage;

/// How a platform writes paths. A value rather than `cfg`, so that the tests
/// cover both on every platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathStyle {
    Unix,
    Windows,
}

impl PathStyle {
    pub(crate) const NATIVE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Unix
    };

    /// `path` in the form paths are compared in: on Windows both slashes and
    /// both cases are the same.
    fn comparable(self, path: &str) -> String {
        match self {
            Self::Unix => path.to_string(),
            Self::Windows => path.replace('\\', "/").to_lowercase(),
        }
    }

    /// Whether `part` of a path is a plain name (or `.`), which leads
    /// nowhere but down. Windows ignores dots and spaces at the end of a
    /// name, and reads a colon as a drive or a stream.
    fn is_plain_name(self, part: &str) -> bool {
        match self {
            Self::Unix => part != "..",
            Self::Windows => {
                let only_dots = part.chars().all(|c| c == '.' || c == ' ');
                !part.contains(':') && (part.len() < 2 || !only_dots)
            }
        }
    }

    /// Whether `path` is below the directory `dir`, both as written. An
    /// unset `dir` contains nothing.
    fn is_inside(self, path: &str, dir: &str) -> bool {
        let (path, dir) = (self.comparable(path), self.comparable(dir));
        let dir = dir.trim_end_matches('/');
        let Some(rest) = path.strip_prefix(dir).filter(|_| !dir.is_empty()) else {
            return false;
        };
        let Some(rest) = rest.strip_prefix('/') else {
            return false;
        };
        !rest.trim_matches('/').is_empty() && rest.split('/').all(|p| self.is_plain_name(p))
    }

    /// Whether `path` is an absolute path on one of this computer's drives.
    fn is_on_this_computer(self, path: &str) -> bool {
        match self {
            Self::Unix => path.starts_with('/'),
            Self::Windows => {
                let path = self.comparable(path);
                let mut chars = path.chars();
                chars.next().is_some_and(|c| c.is_ascii_alphabetic())
                    && chars.as_str().starts_with(":/")
            }
        }
    }

    /// The path of a `file://` URI as `path_to_file_uri` writes it. On Unix
    /// the third slash is the root; on Windows it only ends the scheme,
    /// unless the path is a share's (`file:////nas/dl/a.png`).
    fn uri_to_path(self, uri: &str) -> String {
        let uri = uri.trim();
        if let Some(rest) = uri.strip_prefix("file:///") {
            match self {
                Self::Windows if !rest.starts_with('/') => rest.to_string(),
                _ => format!("/{rest}"),
            }
        } else {
            uri.strip_prefix("file://").unwrap_or(uri).to_string()
        }
    }
}

/// [`PathStyle::uri_to_path`] on this platform.
pub(crate) fn file_uri_to_path(uri: &str) -> String {
    PathStyle::NATIVE.uri_to_path(uri)
}

/// Whether `path` is below `dir`, both as written: nothing is looked up.
pub(crate) fn is_inside(path: &str, dir: &Path) -> bool {
    PathStyle::NATIVE.is_inside(path, &dir.to_string_lossy())
}

/// The directories received files are saved in: siggy's download directory,
/// and signal-cli's attachments and stickers, which siggy shows in place
/// when there is no copy.
pub(crate) struct ReceivedDirs(Vec<String>);

impl ReceivedDirs {
    pub(crate) fn new(download_dir: &Path) -> Self {
        let mut dirs = vec![download_dir.to_path_buf()];
        for base in crate::signal::parse::helpers::signal_cli_dirs() {
            dirs.push(base.join("attachments"));
            dirs.push(base.join("stickers"));
        }
        let as_text = dirs.iter().map(|d| d.to_string_lossy().into_owned());
        Self(as_text.collect())
    }

    fn contains_in(&self, path: &str, style: PathStyle) -> bool {
        self.0.iter().any(|dir| style.is_inside(path, dir))
    }

    pub(crate) fn contains(&self, path: &str) -> bool {
        self.contains_in(path, PathStyle::NATIVE)
    }

    fn may_use_in(&self, path: &str, ours: bool, style: PathStyle) -> bool {
        self.contains_in(path, style) || (ours && style.is_on_this_computer(path))
    }

    /// Whether siggy uses the file at `path`: a received one from these
    /// directories, one of `ours` from anywhere on this computer.
    pub(crate) fn may_use(&self, path: &str, ours: bool) -> bool {
        self.may_use_in(path, ours, PathStyle::NATIVE)
    }
}

/// Whether `m` may name a file from anywhere on this computer. That takes
/// more than `is_outgoing`: a delivery status, which our messages have had
/// longer than files, and our own sender id if there is one.
fn is_file_of_ours(m: &DisplayMessage, account: &str) -> bool {
    m.status.is_some() && (m.sender_id.is_empty() || m.sender_id == account)
}

/// How the body of an attachment row starts.
const KINDS: [&str; 3] = ["[image: ", "[attachment: ", "[voice \u{25b6} "];

/// The label, brackets included, and the URI of an attachment row's body. The
/// URI follows the last `](`, so nothing in the label can stand in for it.
fn split_body(body: &str) -> Option<(&str, &str)> {
    let is_attachment = KINDS.iter().any(|start| body.starts_with(start));
    let inner = body.strip_suffix(')').filter(|_| is_attachment)?;
    let end = inner.rfind("](file://")? + 1;
    Some((&inner[..end], &inner[end + 1..]))
}

/// The file an attachment row's body names. `None` for any other text.
pub(crate) fn body_path(body: &str) -> Option<String> {
    let (_, uri) = split_body(body)?;
    Some(file_uri_to_path(uri)).filter(|path| !path.is_empty())
}

/// The path in `[image: label -> path]`, which siggy wrote until v0.3.0.
fn old_image_path(body: &str) -> Option<String> {
    let inner = body.strip_prefix("[image: ")?.strip_suffix(']')?;
    let (_, path) = inner.split_once(" -> ")?;
    Some(path.to_string())
}

/// The file `m` names, wherever that is.
pub(crate) fn named_file(m: &DisplayMessage) -> Option<String> {
    if !m.is_attachment || m.is_system || m.is_deleted {
        return None;
    }
    body_path(&m.body).or_else(|| old_image_path(&m.body))
}

/// The file `m` names, if siggy uses it and it is there: what a forward of
/// `m` sends.
pub(crate) fn file_to_send(
    m: &DisplayMessage,
    account: &str,
    dirs: &ReceivedDirs,
) -> Option<PathBuf> {
    named_file(m)
        .filter(|path| dirs.may_use(path, is_file_of_ours(m, account)))
        .map(PathBuf::from)
        .filter(|path| path.is_file())
}

/// What stands between the label and the path of an attachment row.
const LINK: &str = "](file://";

/// The same as v0.1.0 (`[image: label] -> path`) and v0.2.0 and v0.3.0
/// (`[image: label] file:///path`) wrote it. These rows aren't marked
/// `is_attachment`.
const OLD_LINKS: [&str; 2] = ["] -> ", "] file://"];

/// The same in v0.1.0 for a picture it couldn't show, inside the brackets.
const OLD_INNER_LINK: &str = " -> ";

/// What follows the first word of an attachment row's body.
fn after_kind(body: &str) -> Option<&str> {
    KINDS.iter().find_map(|start| body.strip_prefix(start))
}

/// The start of `text` up to the first of `links` that has a path behind it,
/// in either platform's form: the database may come from the other one.
fn before_path<'a>(text: &'a str, links: &[&str]) -> Option<&'a str> {
    let is_path = |rest: &str| {
        let styles = [PathStyle::Unix, PathStyle::Windows];
        styles.iter().any(|style| style.is_on_this_computer(rest))
    };
    let ends = links.iter().filter_map(|link| {
        let mut found = text.match_indices(link);
        found.find(|(at, _)| is_path(&text[at + link.len()..]))
    });
    ends.map(|(at, _)| &text[..at]).min_by_key(|s| s.len())
}

/// The start of a quote up to a link it was cut off in. The `…` is already
/// gone from `cut`.
fn before_cut_link(cut: &str) -> Option<&str> {
    // Cut off in the drive of `-> C:\path`.
    let drive = cut.strip_suffix(':').unwrap_or(cut);
    let cut = drive
        .strip_suffix(|c: char| c.is_ascii_alphabetic())
        .filter(|before| before.ends_with(OLD_INNER_LINK))
        .unwrap_or(cut);
    let links = [LINK, OLD_LINKS[0], OLD_LINKS[1]];
    let starts = links
        .iter()
        .flat_map(|link| (1..=link.len()).map(move |n| &link[..n]));
    // A name may well be cut off after a space or a dash.
    starts
        .chain([OLD_INNER_LINK, OLD_INNER_LINK.trim_end()])
        .filter_map(|start| cut.strip_suffix(start))
        .min_by_key(|s| s.len())
}

/// What a quote of a message with this text says. An attachment is quoted by
/// its label, as in "photo.jpg". Quotes are cut short with a `…`, which may
/// come anywhere in `text`.
pub(crate) fn quote_text(text: &str) -> &str {
    let Some(label) = after_kind(text) else {
        return text;
    };
    if let Some(end) = label.find(LINK) {
        return &label[..end];
    }
    let cut = label.strip_suffix('\u{2026}');
    let inner_links: &[&str] = if cut.is_some() || label.ends_with(']') {
        &[OLD_INNER_LINK]
    } else {
        &[]
    };
    before_path(label, &OLD_LINKS)
        .or_else(|| before_path(label, inner_links))
        .or_else(|| before_cut_link(cut?))
        .unwrap_or(text)
}

/// Whether `m` is a file rather than text. That includes the rows from
/// before v0.3.1 that aren't marked: they go by their label, and siggy
/// doesn't use their file.
pub(crate) fn is_file(m: &DisplayMessage) -> bool {
    m.is_attachment || is_unmarked_file(m)
}

/// Whether `m` is such a row from before v0.3.1. One with an `image_path`
/// isn't: it was sent from here just now, and what follows is its caption.
pub(crate) fn is_unmarked_file(m: &DisplayMessage) -> bool {
    m.image_path.is_none()
        && after_kind(&m.body).is_some_and(|label| before_path(label, &OLD_LINKS).is_some())
}

/// The label of an attachment row that names a file, and the link to that
/// file if siggy uses it.
pub(crate) fn label_and_link<'a>(
    m: &'a DisplayMessage,
    account: &str,
    dirs: &ReceivedDirs,
) -> Option<(&'a str, Option<String>)> {
    let path = named_file(m)?;
    let (label, uri) = split_body(&m.body)?;
    // The body holds the path as it is; a `%` in a URI starts an escape.
    let link = dirs
        .may_use(&path, is_file_of_ours(m, account))
        .then(|| uri.replace('%', "%25"));
    Some((label, link))
}

/// Find the files of a message loaded from the DB: its image, if the file is
/// still there, and its link preview's. Paths siggy doesn't use are dropped.
pub(crate) fn resolve_loaded(m: &mut DisplayMessage, account: &str, dirs: &ReceivedDirs) {
    let ours = is_file_of_ours(m, account);
    if m.body.starts_with("[image:") {
        m.image_path = named_file(m)
            .filter(|path| dirs.may_use(path, ours))
            .filter(|path| Path::new(path).exists());
    }
    if let Some(preview) = &mut m.preview {
        preview.image_path = preview
            .image_path
            .take()
            .filter(|path| dirs.may_use(path, ours));
    }
}

#[cfg(test)]
mod tests {
    use super::PathStyle::{Unix, Windows};
    use super::*;
    use rstest::rstest;

    const UNIX_DIR: &str = "/home/me/dl";
    const WINDOWS_DIR: &str = r"C:\Users\me\dl";

    #[rstest]
    // Unix
    #[case(Unix, UNIX_DIR, "/home/me/dl/a.png", true)]
    #[case(Unix, "/home/me/dl/", "/home/me/dl//sub/./a.png", true)]
    #[case(Unix, UNIX_DIR, r"/home/me/dl/a\..\b.png", true)]
    #[case(Unix, UNIX_DIR, "/home/me/dl/..a.png", true)]
    #[case(Unix, "/home/me/../dl", "/home/me/../dl/a.png", true)]
    #[case(Unix, UNIX_DIR, "/home/me/dl", false)]
    #[case(Unix, UNIX_DIR, "/home/me/dl/", false)]
    #[case(Unix, UNIX_DIR, "/home/me/dl2/a.png", false)]
    #[case(Unix, UNIX_DIR, "/home/me/DL/a.png", false)]
    #[case(Unix, UNIX_DIR, "/home/me/dl/../a.png", false)]
    #[case(Unix, UNIX_DIR, "/home/me/dl/sub/..", false)]
    #[case(Unix, UNIX_DIR, "//home/me/dl/a.png", false)]
    #[case(Unix, UNIX_DIR, "home/me/dl/a.png", false)]
    #[case(Unix, UNIX_DIR, "", false)]
    #[case(Unix, "", "/a.png", false)]
    #[case(Unix, "/", "/a.png", false)]
    // Windows: both slashes, any case
    #[case(Windows, WINDOWS_DIR, r"C:\Users\me\dl\a.png", true)]
    #[case(Windows, WINDOWS_DIR, "C:/Users/me/dl/a.png", true)]
    #[case(Windows, WINDOWS_DIR, r"c:\users\ME\dl\sub/a.png", true)]
    #[case(Windows, r"C:\", r"C:\a.png", true)]
    #[case(Windows, WINDOWS_DIR, r"C:\Users\me\a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"D:\Users\me\dl\a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"C:\Users\me\dl\..\a.png", false)]
    #[case(Windows, WINDOWS_DIR, "C:/Users/me/dl/../a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"C:\Users\me\dl\.. \a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"C:\Users\me\dl\...\a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"C:\Users\me\dl\a.png:stream", false)]
    #[case(Windows, WINDOWS_DIR, r"C:\Users\me\dl\D:\a.png", false)]
    // Windows: network shares, verbatim and device paths
    #[case(Windows, WINDOWS_DIR, r"\\host\share\a.png", false)]
    #[case(Windows, WINDOWS_DIR, "//host/share/a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"\\host\C$\Users\me\dl\a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"\\?\C:\Users\me\dl\a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"\\?\UNC\host\share\a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"\\.\C:\Users\me\dl\a.png", false)]
    #[case(Windows, WINDOWS_DIR, r"\??\UNC\host\share\a.png", false)]
    #[case(Windows, WINDOWS_DIR, "/host/share/a.png", false)]
    #[case(Windows, WINDOWS_DIR, "a.png", false)]
    #[case(Windows, "", r"\a.png", false)]
    #[case(Windows, r"\\", r"\\host\share\a.png", false)]
    // A download directory on a share
    #[case(Windows, r"\\nas\home\dl", r"\\nas\home\dl\a.png", true)]
    #[case(Windows, r"\\nas\home\dl", r"\\nas\home\other\a.png", false)]
    #[case(Windows, r"\\nas\home\dl", r"\\nas2\home\dl\a.png", false)]
    #[case(Windows, r"\\?\C:\dl", r"\\?\C:\dl\a.png", true)]
    fn inside_a_directory(
        #[case] style: PathStyle,
        #[case] dir: &str,
        #[case] path: &str,
        #[case] expected: bool,
    ) {
        assert_eq!(style.is_inside(path, dir), expected, "{path} in {dir}");
    }

    #[rstest]
    #[case(Unix, "/mnt/pictures/a.png", true)]
    #[case(Unix, "a.png", false)]
    #[case(Windows, r"D:\pictures\a.png", true)]
    #[case(Windows, "d:/pictures/a.png", true)]
    #[case(Windows, r"D:a.png", false)]
    #[case(Windows, r"\pictures\a.png", false)]
    #[case(Windows, r"\\host\share\a.png", false)]
    #[case(Windows, "//host/share/a.png", false)]
    #[case(Windows, r"\\?\UNC\host\share\a.png", false)]
    #[case(Windows, r"\??\UNC\host\share\a.png", false)]
    #[case(Windows, "", false)]
    fn our_files_are_on_this_computer(
        #[case] style: PathStyle,
        #[case] path: &str,
        #[case] expected: bool,
    ) {
        let dirs = ReceivedDirs(vec!["/dl".to_string()]);
        assert_eq!(dirs.may_use_in(path, true, style), expected);
        assert!(!dirs.may_use_in(path, false, style));
    }

    /// The path a body names, on either platform, and whether that is in the
    /// download directory.
    #[rstest]
    #[case(Unix, "file:///home/me/dl/a.png", "/home/me/dl/a.png", true)]
    #[case(Unix, "file://host/home/me/dl/a.png", "host/home/me/dl/a.png", false)]
    #[case(Unix, "file:////home/me/dl/a.png", "//home/me/dl/a.png", false)]
    #[case(Windows, "file:///C:/Users/me/dl/a.png", "C:/Users/me/dl/a.png", true)]
    #[case(Windows, "file://host/share/dl/a.png", "host/share/dl/a.png", false)]
    #[case(Windows, "file:////host/share/a.png", "//host/share/a.png", false)]
    #[case(Windows, "file://///host/share/a.png", "///host/share/a.png", false)]
    #[case(Windows, "file:////nas/dl/a.png", "//nas/dl/a.png", true)]
    #[case(Windows, "file:////nas/dl/../a.png", "//nas/dl/../a.png", false)]
    #[case(Windows, "file://nas/dl/a.png", "nas/dl/a.png", false)]
    #[case(Windows, r"file:///\\host\share\a.png", r"\\host\share\a.png", false)]
    #[case(Windows, r"file://\\host\share\a.png", r"\\host\share\a.png", false)]
    #[case(
        Windows,
        "file:///C:/Users/me/dl/../a.png",
        "C:/Users/me/dl/../a.png",
        false
    )]
    fn uris(
        #[case] style: PathStyle,
        #[case] uri: &str,
        #[case] path: &str,
        #[case] received: bool,
    ) {
        assert_eq!(style.uri_to_path(uri), path);
        let dirs = [UNIX_DIR, WINDOWS_DIR, r"\\nas\dl"].map(str::to_string);
        let dirs = ReceivedDirs(dirs.to_vec());
        assert_eq!(dirs.may_use_in(path, false, style), received);
    }

    #[rstest]
    #[case("[image: a.png](file:///dl/a.png)", Some(("[image: a.png]", "file:///dl/a.png")))]
    #[case("[voice \u{25b6} v.ogg 0:03](file:///dl/v.ogg)", Some(("[voice \u{25b6} v.ogg 0:03]", "file:///dl/v.ogg")))]
    #[case("[attachment: a b (1).pdf](file:///dl/a b (1).pdf)", Some(("[attachment: a b (1).pdf]", "file:///dl/a b (1).pdf")))]
    // The label is what the sender called the file.
    #[case("[image: x](file:///dl/b.png)](file:///dl/a.png)", Some(("[image: x](file:///dl/b.png)]", "file:///dl/a.png")))]
    #[case("[image: a.png]", None)]
    #[case("[image: a.png] caption", None)]
    #[case("[image: a.png](file:///dl/a.png) caption", None)]
    #[case("see file:///dl/a.png", None)]
    fn attachment_bodies(#[case] body: &str, #[case] parts: Option<(&str, &str)>) {
        assert_eq!(split_body(body), parts);
        assert_eq!(
            body_path(body),
            parts.map(|(_, uri)| file_uri_to_path(uri)),
            "{body}"
        );
    }

    /// Attachment rows as each version wrote them, and texts that are not
    /// attachment rows. `None`: quoted as it is.
    #[rstest]
    // v0.1.0
    #[case("[image: a.png] -> /dl/a.png", Some("a.png"))]
    #[case(r"[image: a.png] -> C:\dl\a.png", Some("a.png"))]
    #[case("[image: a.png -> /dl/a.png]", Some("a.png"))]
    #[case(r"[image: a.png -> C:\dl\a.png]", Some("a.png"))]
    #[case("[attachment: a b.pdf] -> /my files/a b.pdf", Some("a b.pdf"))]
    #[case(r"[attachment: a.pdf] -> d:\dl\a.pdf", Some("a.pdf"))]
    // v0.2.0 and v0.3.0
    #[case("[image: a.png] file:///dl/a.png", Some("a.png"))]
    #[case("[image: a.png] file:///C:/dl/a.png", Some("a.png"))]
    #[case("[attachment: a.pdf] file:///my files/a.pdf", Some("a.pdf"))]
    // Since v0.3.1
    #[case("[image: a.png](file:///dl/a.png)", Some("a.png"))]
    // Names with an arrow or a bracket
    #[case("[image: x -> y.png -> /dl/x -> y.png]", Some("x -> y.png"))]
    #[case("[image: x -> y.png] -> /dl/x -> y.png", Some("x -> y.png"))]
    #[case("[image: a] b.png] file:///dl/a] b.png", Some("a] b.png"))]
    #[case("[image: a] -> b.png] -> /dl/a] -> b.png", Some("a] -> b.png"))]
    // Cut short
    #[case("[image: a.png] -> /home/me/Dow…", Some("a.png"))]
    #[case(r"[image: a.png] -> C:\Users\me…", Some("a.png"))]
    #[case("[image: a.png] -> /…", Some("a.png"))]
    #[case("[image: a.png] -> C:…", Some("a.png"))]
    #[case("[image: a.png] -> C…", Some("a.png"))]
    #[case("[image: a.png] -> …", Some("a.png"))]
    #[case("[image: a.png] -…", Some("a.png"))]
    #[case("[image: a.png -> /home/me/Dow…", Some("a.png"))]
    #[case("[image: a.png -> C:…", Some("a.png"))]
    #[case("[image: a.png -> …", Some("a.png"))]
    #[case("[attachment: a.pdf] file:///home/m…", Some("a.pdf"))]
    #[case("[attachment: a.pdf] file:///…", Some("a.pdf"))]
    #[case("[attachment: a.pdf] file://…", Some("a.pdf"))]
    #[case("[attachment: a.pdf] fi…", Some("a.pdf"))]
    #[case("[attachment: a.pdf]…", Some("a.pdf"))]
    // Text
    #[case("[image: x] -> see below", None)]
    #[case("[image: x -> see below]", None)]
    #[case("[image: x] -> see below, it is the second one…", None)]
    #[case("[image: a.png] at the sea", None)]
    #[case("[image: a.png] the road -> /home", None)]
    #[case("[image: a - b…", None)]
    #[case("[image: my holiday …", None)]
    #[case("[image: x] files", None)]
    #[case("[image: x] file name", None)]
    #[case("[link: x] -> /srv/doc", None)]
    #[case("look: [image: x] -> /dl/a.png", None)]
    #[case("/dl/a.png", None)]
    fn quotes(#[case] text: &str, #[case] label: Option<&str>) {
        assert_eq!(quote_text(text), label.unwrap_or(text));
    }

    #[test]
    fn old_image_bodies() {
        let path = old_image_path("[image: a.png -> /dl/a.png]");
        assert_eq!(path.as_deref(), Some("/dl/a.png"));
        assert_eq!(old_image_path("[image: a.png]"), None);
        assert_eq!(old_image_path("a -> b]"), None);
    }

    #[test]
    fn signal_clis_files_are_received_files() {
        let dirs = ReceivedDirs::new(Path::new(""));
        for base in crate::signal::parse::helpers::signal_cli_dirs() {
            for (file, received) in [
                ("attachments/abc.png", true),
                ("stickers/0a1b/3", true),
                ("data/accounts.json", false),
            ] {
                let path = base.join(file).to_string_lossy().into_owned();
                assert_eq!(dirs.contains(&path), received, "{file}");
            }
        }
    }
}
