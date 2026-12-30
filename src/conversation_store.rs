//! Conversation, message, and contact storage extracted from [`crate::app::App`].
//!
//! [`ConversationStore`] owns the in-memory conversation map, ordered
//! sidebar list, contact-name and UUID lookups, and per-conversation read
//! markers. Mutations also persist via [`crate::db::Database`].

use chrono::{DateTime, Local, Utc};
use ratatui::text::Line;
use std::collections::{HashMap, HashSet};

use crate::db::{Database, RowAuthor};
use crate::person_name::shown_name;
use crate::signal::types::{
    Group, LinkPreview, Mention, MessageStatus, PollData, PollVote, Reaction, StyleType, TextStyle,
};

/// Log a database error via debug_log (no-op when --debug is off).
pub(crate) fn db_warn<T>(result: Result<T, impl std::fmt::Display>, context: &str) {
    if let Err(e) = result {
        crate::debug_log::logf(format_args!("db {context}: {e}"));
    }
}

/// Resolve U+FFFC placeholders in a message body using bodyRanges mentions against
/// a supplied `uuid_to_name` map. Returns (resolved_body, mention_byte_ranges).
/// Extracted as a free function so callers can re-resolve against a cloned or
/// borrowed map without conflicting with mutable iteration over conversations.
pub fn resolve_mentions_with(
    body: &str,
    mentions: &[Mention],
    uuid_to_name: &HashMap<String, String>,
) -> (String, Vec<(usize, usize)>) {
    if mentions.is_empty() {
        return (body.to_string(), Vec::new());
    }

    let lookup = |uuid: &str| -> String {
        uuid_to_name
            .get(uuid)
            .cloned()
            .unwrap_or_else(|| mention_fallback_name(uuid).to_string())
    };

    // Sort mentions by start descending so replacements don't shift earlier offsets
    let mut sorted: Vec<&Mention> = mentions.iter().collect();
    sorted.sort_by_key(|b| std::cmp::Reverse(b.start));

    // Convert body to UTF-16 for offset mapping
    let utf16: Vec<u16> = body.encode_utf16().collect();
    let mut result_utf16 = utf16.clone();
    for mention in &sorted {
        if mention.start >= result_utf16.len() {
            continue;
        }
        let name = lookup(&mention.uuid);
        let replacement = format!("@{name}");
        let replacement_utf16: Vec<u16> = replacement.encode_utf16().collect();
        let end = (mention.start + mention.length).min(result_utf16.len());
        result_utf16.splice(mention.start..end, replacement_utf16);
    }

    let resolved = String::from_utf16_lossy(&result_utf16);

    // Compute byte ranges for each @Name in the resolved string
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut sorted_fwd: Vec<&Mention> = mentions.iter().collect();
    sorted_fwd.sort_by_key(|m| m.start);

    // Re-build with forward pass to get accurate byte offsets
    let resolved_utf16: Vec<u16> = resolved.encode_utf16().collect();
    let mut byte_pos = 0;
    let resolved_bytes = resolved.as_bytes();

    // Build utf16_offset -> byte_offset mapping
    let mut utf16_to_byte: Vec<usize> = Vec::with_capacity(resolved_utf16.len() + 1);
    for ch in resolved.chars() {
        let utf16_len = ch.len_utf16();
        let utf8_len = ch.len_utf8();
        for _ in 0..utf16_len {
            utf16_to_byte.push(byte_pos);
        }
        byte_pos += utf8_len;
    }
    utf16_to_byte.push(byte_pos); // sentinel for end

    // Calculate where each mention ended up after all replacements
    let mut offset_shift: i64 = 0;
    for mention in &sorted_fwd {
        let adjusted_start = (mention.start as i64 + offset_shift) as usize;
        let name = lookup(&mention.uuid);
        let replacement_utf16_len = format!("@{name}").encode_utf16().count();
        let byte_start = utf16_to_byte
            .get(adjusted_start)
            .copied()
            .unwrap_or(resolved_bytes.len());
        let byte_end = utf16_to_byte
            .get(adjusted_start + replacement_utf16_len)
            .copied()
            .unwrap_or(resolved_bytes.len());
        ranges.push((byte_start, byte_end));
        // This mention replaced `mention.length` UTF-16 units with `replacement_utf16_len`
        offset_shift += replacement_utf16_len as i64 - mention.length as i64;
    }

    (resolved, ranges)
}

/// Whether the byte range `start..end` can style `body`: non-empty, in
/// bounds and on char boundaries, so the renderer can slice the body there
/// (#852).
pub(crate) fn style_range_fits(body: &str, start: usize, end: usize) -> bool {
    start < end && end <= body.len() && body.is_char_boundary(start) && body.is_char_boundary(end)
}

/// The text of `body_raw` between its mentions: one more segment than there
/// are mentions. Every resolution of the body shares these verbatim; only
/// the `@Name` between them changes. `None` when the mentions don't cut
/// `body_raw` cleanly (overlapping, out of range, or inside a character).
fn raw_segments<'a>(body_raw: &'a str, mentions: &[Mention]) -> Option<Vec<&'a str>> {
    // UTF-16 offset -> byte offset, defined at char boundaries only.
    let mut byte_at: Vec<Option<usize>> = Vec::with_capacity(body_raw.len() + 1);
    for (byte, ch) in body_raw.char_indices() {
        byte_at.push(Some(byte));
        if ch.len_utf16() == 2 {
            byte_at.push(None);
        }
    }
    byte_at.push(Some(body_raw.len()));
    let at = |u16_off: usize| byte_at.get(u16_off).copied().flatten();

    let sorted = sorted_mentions(mentions);
    let mut segments = Vec::with_capacity(sorted.len() + 1);
    let mut prev = 0;
    for m in sorted {
        let start = at(m.start)?;
        let end = at(m.start.checked_add(m.length)?)?;
        if start < prev {
            return None;
        }
        segments.push(&body_raw[prev..start]);
        prev = end;
    }
    segments.push(&body_raw[prev..]);
    Some(segments)
}

/// Whether `spans` (byte ranges of the mentions in `body`, in order) cut
/// `body` into exactly `segments`, with each mention starting at an '@'.
fn spans_fit(body: &str, segments: &[&str], spans: &[(usize, usize)]) -> bool {
    if spans.len() + 1 != segments.len() {
        return false;
    }
    let mut pos = 0;
    for (seg, &(start, end)) in segments.iter().zip(spans) {
        if body.get(pos..start) != Some(*seg)
            || !body.get(start..end).is_some_and(|m| m.starts_with('@'))
        {
            return false;
        }
        pos = end;
    }
    body.get(pos..) == segments.last().copied()
}

/// How a shown body relates to the raw body it should be a resolution of.
#[derive(Debug, PartialEq)]
enum SpanMatch {
    /// It is one, and these are its mention spans.
    Unique(Vec<(usize, usize)>),
    /// It fits more than one way (a name can contain the text between two
    /// mentions), or the search gave up: the spans are unknown.
    Ambiguous,
    /// It is no resolution of the raw body: the text around the mentions
    /// differs (#867).
    NoMatch,
}

/// Recover the mention spans of `body`, a resolution of a raw body cut into
/// `segments`, when the names it was resolved with are no longer known (a
/// message loaded from the DB carries no mention ranges). Only a unique
/// answer counts: a name can contain the text between two mentions ("@Al Bo
/// @Cy"), and a guess would move styles onto the wrong words.
fn match_mention_spans(body: &str, segments: &[&str]) -> SpanMatch {
    let Some((first, rest)) = segments.split_first() else {
        return SpanMatch::NoMatch;
    };
    if !body.starts_with(first) {
        return SpanMatch::NoMatch;
    }
    let mut search = SpanSearch {
        body,
        current: Vec::new(),
        found: Vec::new(),
        budget: 1_000,
    };
    search.from(first.len(), rest);
    match search.found.len() {
        _ if search.budget == 0 => SpanMatch::Ambiguous,
        0 => SpanMatch::NoMatch,
        1 => SpanMatch::Unique(search.found.remove(0)),
        _ => SpanMatch::Ambiguous,
    }
}

/// The mention spans of `body` as a resolution of a raw body cut into
/// `segments`: `known` (the live `mention_ranges`) when they fit, else
/// recovered from the text.
fn stored_mention_spans(body: &str, segments: &[&str], known: &[(usize, usize)]) -> SpanMatch {
    if spans_fit(body, segments, known) {
        return SpanMatch::Unique(known.to_vec());
    }
    match_mention_spans(body, segments)
}

/// `mentions` in body order, the order [`raw_segments`] cuts at.
fn sorted_mentions(mentions: &[Mention]) -> Vec<&Mention> {
    let mut sorted: Vec<&Mention> = mentions.iter().collect();
    sorted.sort_by_key(|m| m.start);
    sorted
}

/// Join `segments` with `@name` for each mention between them: the body a
/// resolution with `names` produces, and the byte span of each `@name`.
/// For a raw body that [`raw_segments`] cuts cleanly this is exactly what
/// [`resolve_mentions_with`] returns.
fn assemble_mentions(segments: &[&str], names: &[&str]) -> (String, Vec<(usize, usize)>) {
    let mut body = String::new();
    let mut spans = Vec::with_capacity(names.len());
    for (seg, name) in segments.iter().zip(names) {
        body.push_str(seg);
        let start = body.len();
        body.push('@');
        body.push_str(name);
        spans.push((start, body.len()));
    }
    if let Some(last) = segments.get(names.len()) {
        body.push_str(last);
    }
    (body, spans)
}

/// Mention ranges for a row loaded from the DB, which stores none: the
/// spans of `body` when its raw body + mentions determine them uniquely,
/// else empty until a mention rebuild sets them (#867).
pub(crate) fn loaded_mention_ranges(
    body: &str,
    body_raw: Option<&str>,
    mentions: &[Mention],
) -> Vec<(usize, usize)> {
    let Some(segments) = body_raw.and_then(|raw| raw_segments(raw, mentions)) else {
        return Vec::new();
    };
    if mentions.is_empty() {
        return Vec::new();
    }
    match match_mention_spans(body, &segments) {
        SpanMatch::Unique(spans) => spans,
        SpanMatch::Ambiguous | SpanMatch::NoMatch => Vec::new(),
    }
}

/// The mentions shown in `body`, a resolution of `body_raw` + `mentions`:
/// `(byte_start, byte_end, uuid)` of each `@Name`, in body order. Used to
/// restore the composer's picks when an edit starts. The spans come from
/// the live `mention_ranges` when they fit, else from the text (a row
/// loaded from the DB has none), else from resolving with today's names.
/// Empty when the body is no resolution of the raw body or its spans can't
/// be told apart: nothing is guessed.
pub(crate) fn shown_mentions<'a>(
    body: &str,
    body_raw: Option<&str>,
    mentions: &'a [Mention],
    mention_ranges: &[(usize, usize)],
    uuid_to_name: &HashMap<String, String>,
) -> Vec<(usize, usize, &'a str)> {
    let Some(segments) = body_raw.and_then(|raw| raw_segments(raw, mentions)) else {
        return Vec::new();
    };
    let sorted = sorted_mentions(mentions);
    let spans = match stored_mention_spans(body, &segments, mention_ranges) {
        SpanMatch::Unique(spans) => spans,
        SpanMatch::NoMatch => return Vec::new(),
        SpanMatch::Ambiguous => {
            let names: Option<Vec<&str>> = sorted
                .iter()
                .map(|m| uuid_to_name.get(&m.uuid).map(String::as_str))
                .collect();
            match names.map(|names| assemble_mentions(&segments, &names)) {
                Some((assembled, spans)) if assembled == body => spans,
                _ => return Vec::new(),
            }
        }
    };
    sorted
        .iter()
        .zip(spans)
        .map(|(m, (start, end))| (start, end, m.uuid.as_str()))
        .collect()
}

/// What a mention rebuild would show for one row: see [`re_resolve`].
#[derive(Debug, PartialEq)]
struct Reresolved {
    body: String,
    /// Byte spans of the mentions in `body`.
    spans: Vec<(usize, usize)>,
    /// Byte spans of the mentions in the body shown before; empty when
    /// unknown.
    old_spans: Vec<(usize, usize)>,
}

/// A mention rebuild's view of one row (#283, #867): the body `body_raw` +
/// `mentions` resolve to under `uuid_to_name`, its mention spans, and the
/// shown body's spans (empty when unknown). `None` leaves the row as it is:
/// - the shown body is no resolution of the raw body (an attachment prefix
///   it lacks, or text from elsewhere): re-resolving would lose that text;
/// - a mention's uuid has no known name and the shown body's spans are
///   unknown. A known span with an unknown uuid keeps the name it shows: the
///   name a message was sent or received with beats a truncated uuid.
fn re_resolve(
    body: &str,
    body_raw: &str,
    mentions: &[Mention],
    mention_ranges: &[(usize, usize)],
    uuid_to_name: &HashMap<String, String>,
) -> Option<Reresolved> {
    let segments = raw_segments(body_raw, mentions)?;
    let sorted = sorted_mentions(mentions);
    let (names, old_spans): (Vec<&str>, _) =
        match stored_mention_spans(body, &segments, mention_ranges) {
            SpanMatch::NoMatch => return None,
            SpanMatch::Unique(old) => {
                let names = sorted
                    .iter()
                    .zip(&old)
                    .map(|(m, &(s, e))| match uuid_to_name.get(&m.uuid) {
                        Some(name) => name.as_str(),
                        // The span starts at its '@' (spans_fit checks).
                        None => &body[s + 1..e],
                    })
                    .collect();
                (names, old)
            }
            SpanMatch::Ambiguous => {
                let names: Option<Vec<&str>> = sorted
                    .iter()
                    .map(|m| uuid_to_name.get(&m.uuid).map(String::as_str))
                    .collect();
                (names?, Vec::new())
            }
        };
    let (body, spans) = assemble_mentions(&segments, &names);
    Some(Reresolved {
        body,
        spans,
        old_spans,
    })
}

/// Depth-first search state for [`match_mention_spans`]. Stops at a second
/// solution (ambiguous) or when the step budget runs out.
struct SpanSearch<'a> {
    body: &'a str,
    current: Vec<(usize, usize)>,
    found: Vec<Vec<(usize, usize)>>,
    budget: usize,
}

impl SpanSearch<'_> {
    /// A mention starts at byte `start`; `rest` are the segments after it.
    fn from(&mut self, start: usize, rest: &[&str]) {
        if self.found.len() > 1 || self.budget == 0 {
            return;
        }
        self.budget -= 1;
        let body = self.body;
        let Some((seg, tail)) = rest.split_first() else {
            return;
        };
        if !body.get(start..).is_some_and(|s| s.starts_with('@')) {
            return;
        }
        if tail.is_empty() {
            // Last mention: the final segment is the rest of the body.
            if let Some(end) = body.len().checked_sub(seg.len())
                && end > start
                && body.get(end..) == Some(*seg)
            {
                self.current.push((start, end));
                self.found.push(self.current.clone());
                self.current.pop();
            }
            return;
        }
        // '@' is one byte, so the name starts on a boundary at start + 1.
        for (rel, _) in body[start + 1..].char_indices() {
            let end = start + 1 + rel;
            if !body[end..].starts_with(seg) {
                continue;
            }
            self.current.push((start, end));
            self.from(end + seg.len(), tail);
            self.current.pop();
            if self.found.len() > 1 || self.budget == 0 {
                return;
            }
        }
    }
}

/// Move style ranges from `old_body` to `new_body`, two resolutions of the
/// same `body_raw` that differ only in the mention names (#852). Offsets in
/// the text between mentions keep their place in that text; an offset inside
/// a mention snaps to the new mention's start (range start) or end (range
/// end). Old mention spans come from `old_mention_ranges` when they fit
/// `old_body` (the live path), else are recovered from the segments (a row
/// loaded from the DB). Styles that can't be placed exactly are dropped
/// rather than left on the wrong text.
pub(crate) fn remap_styles_across_mentions(
    styles: &[(usize, usize, StyleType)],
    body_raw: &str,
    mentions: &[Mention],
    old_body: &str,
    old_mention_ranges: &[(usize, usize)],
    new_body: &str,
    new_mention_ranges: &[(usize, usize)],
) -> Vec<(usize, usize, StyleType)> {
    if styles.is_empty() {
        return Vec::new();
    }
    let Some(segments) = raw_segments(body_raw, mentions) else {
        return Vec::new();
    };
    let SpanMatch::Unique(old_spans) =
        stored_mention_spans(old_body, &segments, old_mention_ranges)
    else {
        return Vec::new();
    };
    let new_spans = new_mention_ranges;
    if !spans_fit(new_body, &segments, new_spans) {
        return Vec::new();
    }
    let map = |off: usize, is_end: bool| -> usize {
        let mut seg_old = 0;
        let mut seg_new = 0;
        for (&(ms, me), &(ns, ne)) in old_spans.iter().zip(new_spans) {
            if off <= ms {
                return seg_new + (off - seg_old);
            }
            if off < me {
                return if is_end { ne } else { ns };
            }
            seg_old = me;
            seg_new = ne;
        }
        seg_new + (off - seg_old)
    };
    styles
        .iter()
        .filter_map(|&(start, end, style)| {
            let (start, end) = (map(start, false), map(end, true));
            style_range_fits(new_body, start, end).then_some((start, end, style))
        })
        .collect()
}

/// The name shown for a mention whose uuid no contact names: its first 8
/// chars (a UUID's first group). Counted in chars, not bytes: the id comes
/// from the wire unvalidated, and a byte slice could split a char (#877).
pub(crate) fn mention_fallback_name(uuid: &str) -> &str {
    match uuid.char_indices().nth(8) {
        Some((end, _)) => &uuid[..end],
        None => uuid,
    }
}

/// Shorten a phone number for display: +15551234567 -> +1***4567
pub(crate) fn short_name(number: &str) -> String {
    let chars: Vec<char> = number.chars().collect();
    if chars.len() > 6 {
        let prefix: String = chars[..2].iter().collect();
        let last4: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}***{last4}")
    } else {
        number.to_string()
    }
}

/// What siggy calls this account: the `sender` of our messages, and the
/// `sender_id` of our reactions (in the DB, the `sender` of a reaction row).
/// People choose their own names, so a `sender` never says whose a message
/// is: use `DisplayMessage::is_outgoing` / `Reaction::is_from_me`. See issue
/// #453 for the history.
pub const OUTGOING_SENDER: &str = "you";

/// Display name for a group message whose envelope named no sender
/// (#896 follow-up). Its `sender_id` stays empty, the marker siggy already
/// uses for an author it cannot name (legacy rows, #866): never a
/// conversation, a contact or a cached name.
pub const UNKNOWN_SENDER: &str = "Unknown sender";

/// The `sender_id` the signal-cli parser made up for an envelope that
/// named nobody, before #904. Rows stored then still carry it. It is no
/// one's wire id (those are E.164 numbers or uuids).
pub const PRE_904_UNKNOWN_SENDER_ID: &str = "unknown";

/// Whether an incoming row stored with `sender` / `sender_id` is from a
/// sender the envelope left out: #904's [`UNKNOWN_SENDER`] placeholder
/// over an empty id, or a pre-#904 row under [`PRE_904_UNKNOWN_SENDER_ID`].
/// Nothing can be addressed to its author, and no one may mutate it.
pub fn is_unknown_sender(sender: &str, sender_id: &str) -> bool {
    (sender_id.is_empty() && sender == UNKNOWN_SENDER) || sender_id == PRE_904_UNKNOWN_SENDER_ID
}

/// Quoted reply context attached to a message.
#[derive(Debug, Clone)]
pub struct Quote {
    pub author: String,
    pub body: String,
    pub timestamp_ms: i64,
    /// Original phone number / account ID for wire protocol (not resolved to display name)
    pub author_id: String,
}

/// A single displayed message in a conversation
#[derive(Debug, Clone)]
pub struct DisplayMessage {
    pub sender: String,
    pub timestamp: DateTime<Utc>,
    pub body: String,
    pub is_system: bool,
    /// Pre-rendered halfblock image lines (for image attachments)
    pub image_lines: Option<Vec<Line<'static>>>,
    /// Local filesystem path for native protocol rendering (Kitty/iTerm2)
    pub image_path: Option<String>,
    /// Delivery/read status (Some for outgoing, None for incoming)
    pub status: Option<MessageStatus>,
    /// Millisecond epoch timestamp for receipt matching
    pub timestamp_ms: i64,
    /// Emoji reactions on this message
    pub reactions: Vec<Reaction>,
    /// Byte ranges of @mentions in body (for styling)
    pub mention_ranges: Vec<(usize, usize)>,
    /// Original body with U+FFFC placeholders, for lazy re-resolution of mentions
    /// when the contact list updates. `None` for legacy messages or messages with
    /// no mentions.
    pub body_raw: Option<String>,
    /// Raw mentions from signal-cli's bodyRanges array. Empty for messages with
    /// no mentions or legacy messages without a stored raw body.
    pub mentions: Vec<Mention>,
    /// Byte ranges + style type for text styling (bold, italic, etc.)
    pub style_ranges: Vec<(usize, usize, StyleType)>,
    /// Quoted reply context
    pub quote: Option<Quote>,
    /// Whether this message has been edited
    pub is_edited: bool,
    /// Whether this message has been remotely deleted
    pub is_deleted: bool,
    /// Whether this message is pinned
    pub is_pinned: bool,
    /// Phone number / ID of the sender (for wire protocol; "you" for outgoing)
    pub sender_id: String,
    /// One of a message's attachment rows, as opposed to its text row. One
    /// received message is a text row plus one row per attachment, all at
    /// one timestamp; edits and mention updates belong on the text row
    /// only (#866). A locally sent attachment is a single row with its
    /// caption, so it is a text row.
    pub is_attachment: bool,
    /// Disappearing message timer (seconds, 0 = no expiration)
    pub expires_in_seconds: i64,
    /// When the expiration countdown started (epoch ms, 0 = not started)
    pub expiration_start_ms: i64,
    /// Poll data (for poll-create messages)
    pub poll_data: Option<PollData>,
    /// Votes received for this poll
    pub poll_votes: Vec<PollVote>,
    /// Link preview metadata
    pub preview: Option<LinkPreview>,
    /// Pre-rendered halfblock image lines for link preview thumbnail
    pub preview_image_lines: Option<Vec<Line<'static>>>,
    /// Local filesystem path for native protocol link preview thumbnail
    pub preview_image_path: Option<String>,
    /// Source pixel size of the attached image, read from its header off the
    /// UI thread. Sizes the placeholder drawn until `image_lines` lands so the
    /// layout doesn't jump (#767). Survives `image_lines` eviction (#492).
    pub image_dims: Option<(u32, u32)>,
    /// Same as `image_dims`, for the link preview thumbnail.
    pub preview_image_dims: Option<(u32, u32)>,
}

impl DisplayMessage {
    pub fn format_time(&self) -> String {
        let local: DateTime<Local> = self.timestamp.with_timezone(&Local);
        local.format("%H:%M").to_string()
    }

    /// The file of the picture it shows, or of its link preview's.
    pub fn picture(&self, is_preview: bool) -> Option<&String> {
        if is_preview {
            self.preview.as_ref()?.image_path.as_ref()
        } else {
            self.image_path.as_ref()
        }
    }

    /// Whether this message was sent from this account (vs. received from a
    /// contact): our messages have a delivery status, received ones never do.
    ///
    /// The first versions stored neither a status nor a sender id, so for a
    /// row without either the name is all there is. [`OUTGOING_SENDER`] as
    /// the id is ours too: Signal's ids are phone numbers and uuids. A row
    /// with any other sender id is never ours because of its name.
    /// `db::OUTGOING_ROW_SQL` is the same rule for the DB.
    pub fn is_outgoing(&self) -> bool {
        self.status.is_some()
            || self.sender_id == OUTGOING_SENDER
            || (self.sender_id.is_empty() && !self.is_system && self.sender == OUTGOING_SENDER)
    }

    /// A message from someone else, as `UNREAD_ROW_SQL` counts them.
    pub fn counts_as_unread(&self) -> bool {
        !self.is_system && !self.is_outgoing()
    }

    /// A group message whose envelope named no sender (#896 follow-up): an
    /// empty `sender_id` under the [`UNKNOWN_SENDER`] placeholder, or a row
    /// stored before #904 under [`PRE_904_UNKNOWN_SENDER_ID`]
    /// ([`is_unknown_sender`]). Nothing can be addressed to its author, so
    /// reply, react, pin and vote refuse it
    /// ([`ConversationStore::message_author_id`] names nobody for it).
    pub fn has_unknown_sender(&self) -> bool {
        !self.is_outgoing() && is_unknown_sender(&self.sender, &self.sender_id)
    }

    /// Status line for refusing `action` on a message whose sender is
    /// unknown ([`Self::has_unknown_sender`]).
    pub fn unknown_sender_refusal(action: &str) -> String {
        format!("can't {action}: this message's sender is unknown")
    }

    /// Turn this row into a deletion tombstone, matching what
    /// `Database::mark_message_deleted` stores: no body, styles, link
    /// preview, image or raw mention data survives (#787, #852, #866).
    pub fn tombstone(&mut self) {
        self.is_deleted = true;
        self.body = "[deleted]".to_string();
        self.style_ranges.clear();
        self.mention_ranges.clear();
        self.body_raw = None;
        self.mentions.clear();
        self.reactions.clear();
        self.image_path = None;
        self.image_lines = None;
        self.image_dims = None;
        self.preview = None;
        self.preview_image_path = None;
        self.preview_image_lines = None;
        self.preview_image_dims = None;
    }
}

impl crate::signal::types::Reaction {
    /// Whether this reaction was sent from this account.
    pub fn is_from_me(&self) -> bool {
        self.sender_id == OUTGOING_SENDER
    }
}

/// The disappearing-message timer of a 1:1 chat.
#[derive(Debug, Clone, Copy)]
pub struct DirectTimer {
    pub seconds: i64,
    /// Seen in a message or set here since siggy started, and not only in
    /// the contact list. The list may have been read before that change.
    pub is_live: bool,
}

/// A conversation (1:1 or group)
#[derive(Debug, Clone)]
pub struct Conversation {
    /// Display name (contact name/number or group name)
    pub name: String,
    /// Unique key — phone number for 1:1, group ID for groups
    pub id: String,
    pub messages: Vec<DisplayMessage>,
    pub unread: usize,
    pub is_group: bool,
    /// Disappearing message timer in seconds (0 = off)
    pub expiration_timer: i64,
    /// Whether this conversation has been accepted (message requests are unaccepted)
    pub accepted: bool,
    /// Hidden from the default sidebar view (#611). Any new message unarchives.
    pub archived: bool,
}

/// Which of our messages of one millisecond the outcome of a send is for: the
/// lowest, see [`Conversation::find_sent_idx`].
pub(crate) fn outcome_rank(status: Option<MessageStatus>) -> u8 {
    match status {
        Some(MessageStatus::Sending) => 0,
        Some(MessageStatus::Failed) => 1,
        _ => 2,
    }
}

impl Conversation {
    /// Whether this conversation is stale and should be hidden from the default sidebar view.
    /// A conversation is stale if it has no messages AND has no meaningful name
    /// (e.g. empty/abandoned groups, or contacts with only a UUID hash).
    pub fn is_stale(&self) -> bool {
        if !self.messages.is_empty() {
            return false;
        }
        if self.is_group {
            // Group with no messages and no resolved name (name is the raw group ID)
            self.name.is_empty() || self.name == self.id
        } else {
            // 1:1 contact with no messages and no usable name:
            // keep if name is a phone number (+...), hide if name is just the raw ID
            // (a UUID hash or "..." with no real identity)
            !self.name.starts_with('+') && self.name == self.id
        }
    }

    /// The newest display name an incoming row of this 1:1 carries, for
    /// naming a chat still labelled by its number. Only a row that names
    /// a person counts: never a system row (stored with an empty sender),
    /// our own rows, #904's [`UNKNOWN_SENDER`] placeholder or a pre-#904
    /// "unknown" row ([`is_unknown_sender`]), and never the raw id or a
    /// phone number.
    pub fn sender_name_from_history(&self) -> Option<&str> {
        self.messages
            .iter()
            .rev()
            .find(|m| {
                !m.is_system
                    && !m.is_outgoing()
                    && !m.sender.is_empty()
                    && m.sender != self.id
                    && !m.sender.starts_with('+')
                    && m.sender != UNKNOWN_SENDER
                    && !is_unknown_sender(&m.sender, &m.sender_id)
            })
            .map(|m| m.sender.as_str())
    }

    /// Binary-search for a message by timestamp (messages are sorted by `timestamp_ms`).
    pub fn find_msg_idx(&self, ts: i64) -> Option<usize> {
        let end = self.messages.partition_point(|m| m.timestamp_ms <= ts);
        if end > 0 && self.messages[end - 1].timestamp_ms == ts {
            Some(end - 1)
        } else {
            None
        }
    }

    /// The rows at `ts`. A message can have several, and other messages can
    /// share its millisecond.
    pub fn rows_at(&self, ts: i64) -> std::ops::Range<usize> {
        let start = self.messages.partition_point(|m| m.timestamp_ms < ts);
        let end = self.messages.partition_point(|m| m.timestamp_ms <= ts);
        start..end
    }

    /// The message we sent at `local_ts`, for the outcome of that send
    /// (#1020). If several of ours share the millisecond, it is the first
    /// that still waits for one, else the first that failed: it may have been
<<<<<<< HEAD
    /// given up on too early (#1006). `Database::sent_rows` is the same rule
    /// for the DB.
    pub fn find_sent_idx(&self, local_ts: i64) -> Option<usize> {
        self.rows_at(local_ts)
            .filter(|&i| self.messages[i].is_outgoing())
            .min_by_key(|&i| outcome_rank(self.messages[i].status))
    }

    /// How many unsent messages of ours come after the one at `index` in its
    /// millisecond. They stay in the order they were written, here and in the
    /// DB, so this tells them apart there. Those before may not be loaded.
    pub fn unsent_after(&self, index: usize) -> usize {
        let end = self.rows_at(self.messages[index].timestamp_ms).end;
        self.messages[index + 1..end]
            .iter()
            .filter(|m| m.status.is_some_and(MessageStatus::is_unsent))
            .count()
=======
    /// given up on too early (#1006).
    pub fn find_sent_idx(&self, local_ts: i64) -> Option<usize> {
        self.rows_at(local_ts)
            .filter(|&i| self.messages[i].is_outgoing())
            .min_by_key(|&i| match self.messages[i].status {
                Some(MessageStatus::Sending) => 0,
                Some(MessageStatus::Failed) => 1,
                _ => 2,
            })
>>>>>>> origin/master
    }

    /// The poll sent at `ts`, if it is loaded. Another message may share
    /// its millisecond.
    pub fn poll_at_mut(&mut self, ts: i64) -> Option<&mut DisplayMessage> {
        let start = self.messages.partition_point(|m| m.timestamp_ms < ts);
        self.messages[start..]
            .iter_mut()
            .take_while(|m| m.timestamp_ms == ts)
            .find(|m| m.poll_data.is_some())
    }

    /// The in-memory rows at `ts` that a DB update for `author` touches
    /// (see `RowAuthor`, #866): the same rows, so memory and SQLite agree.
    pub fn message_rows_mut(
        &mut self,
        ts: i64,
        author: &RowAuthor,
        text_only: bool,
    ) -> impl Iterator<Item = &mut DisplayMessage> {
        self.messages
            .iter_mut()
            .filter(move |m| m.timestamp_ms == ts && author.owns(m, text_only))
    }
}

/// Owns all conversation data: conversations, ordering, contact names, groups, and read markers.
pub struct ConversationStore {
    /// All conversations keyed by phone number (1:1) or group ID (groups).
    pub conversations: HashMap<String, Conversation>,
    /// Ordered list of conversation IDs for sidebar display.
    pub conversation_order: Vec<String>,
    /// Contact/group name lookup (number/id → display name).
    pub contact_names: HashMap<String, String>,
    /// The disappearing-message timers of 1:1 chats, whether there is a chat
    /// here yet or not (id → timer, #929).
    pub direct_timers: HashMap<String, DirectTimer>,
    /// Signal profile names of non-contacts (id → name; U16 PR D): the
    /// native `ProfileNames` event, and on both engines the sender names
    /// envelopes carry (#887). A display fallback after `contact_names`,
    /// never a contact: message-request classification and auto-accept
    /// ignore it.
    pub profile_names: HashMap<String, String>,
    /// UUID → display name mapping (built from contact list).
    pub uuid_to_name: HashMap<String, String>,
    /// Phone number → UUID mapping (for sending mentions).
    pub number_to_uuid: HashMap<String, String>,
    /// Conversation key → Signal username with discriminator, no `@`
    /// (e.g. `alice.42`), for display next to names (#612).
    pub usernames: HashMap<String, String>,
    /// Lowercased username → conversation key, for `/join @handle` (#612).
    pub username_to_id: HashMap<String, String>,
    /// Show `@handle` next to 1:1 conversation names. Display preference
    /// living beside the username maps it gates; persisted via
    /// `Config::show_usernames` (#612).
    pub show_usernames: bool,
    /// Last-read message index per conversation (for unread marker).
    pub last_read_index: HashMap<String, usize>,
    /// Groups indexed by group_id (with member lists for @mention autocomplete).
    pub groups: HashMap<String, Group>,
    /// Groups whose chat was deleted or left here since siggy started. The
    /// group list still has them, but only a new message opens the chat
    /// again.
    pub closed_groups: HashSet<String>,
    /// Conversations that have more messages in the database to load.
    pub has_more_messages: HashSet<String>,
}

impl ConversationStore {
    pub fn new() -> Self {
        Self {
            conversations: HashMap::new(),
            conversation_order: Vec::new(),
            contact_names: HashMap::new(),
            direct_timers: HashMap::new(),
            profile_names: HashMap::new(),
            uuid_to_name: HashMap::new(),
            number_to_uuid: HashMap::new(),
            usernames: HashMap::new(),
            username_to_id: HashMap::new(),
            show_usernames: true,
            last_read_index: HashMap::new(),
            groups: HashMap::new(),
            closed_groups: HashSet::new(),
            has_more_messages: HashSet::new(),
        }
    }

    /// Ensure a conversation exists; create it if not. Returns a mutable ref.
    pub fn get_or_create_conversation(
        &mut self,
        id: &str,
        name: &str,
        is_group: bool,
        db: &Database,
    ) -> &mut Conversation {
        if !self.conversations.contains_key(id) {
            // New conversation — always persist
            db_warn(
                db.upsert_conversation(id, name, is_group),
                "upsert_conversation",
            );
            // A group left in siggy is archived in the database only. Its chat
            // opens again once we are back in it.
            db_warn(db.set_archived(id, false), "set_archived");
            let timer = self.direct_timers.get(id).filter(|_| !is_group);
            let expiration_timer = timer.map_or(0, |timer| timer.seconds);
            if expiration_timer > 0 {
                db_warn(
                    db.update_expiration_timer(id, expiration_timer),
                    "update_expiration_timer",
                );
            }
            self.conversations.insert(
                id.to_string(),
                Conversation {
                    name: name.to_string(),
                    id: id.to_string(),
                    messages: Vec::new(),
                    unread: 0,
                    is_group,
                    expiration_timer,
                    accepted: true,
                    archived: false,
                },
            );
            self.conversation_order.push(id.to_string());
        } else if name != id {
            // Existing conversation — only update if we have a real display name
            let conv = self.conversations.get_mut(id).unwrap();
            if conv.name != name {
                conv.name = name.to_string();
                db_warn(
                    db.upsert_conversation(id, name, is_group),
                    "upsert_conversation",
                );
            }
        }
        self.conversations.get_mut(id).unwrap()
    }

    /// KTD-6 late-sync re-key (#642 U11 stage 3): fold conversation `from`
    /// (uuid-keyed because a message arrived before contact sync supplied
    /// the peer's number) into `to` (the canonical E.164 key), in memory
    /// and in SQLite, so history never splits across the two keys. No-op
    /// when `from` does not exist. `last_read_index` for the source is
    /// dropped rather than translated - indices are positions within a
    /// message list that just changed shape; the unread count carries the
    /// user-visible state. The caller sets the target's.
    ///
    /// A new target takes over whether the source was accepted: learning a
    /// stranger's number doesn't accept their request.
    pub fn rekey_conversation(&mut self, db: &Database, from: &str, to: &str, name: &str) {
        let Some(source) = self.conversations.remove(from) else {
            return;
        };
        let is_new = !self.conversations.contains_key(to);
        self.last_read_index.remove(from);
        // Target's conversations row must exist BEFORE rows move under it:
        // messages.conversation_id carries a foreign key, and FK violations
        // are not subject to OR IGNORE - the whole move would error.
        self.get_or_create_conversation(to, name, source.is_group, db);
        db_warn(db.merge_conversation(from, to), "merge_conversation");

        // The chat stands where the upper one of the two did.
        let order = &mut self.conversation_order;
        if let Some(place) = order.iter().position(|id| id == from || id == to) {
            order.retain(|id| id != from && id != to);
            order.insert(place, to.to_string());
        }

        // Older messages are paged in by how many are loaded, so what is
        // loaded can't have gaps.
        let mut oldest = Vec::new();
        if self.has_more_messages.remove(from) {
            oldest.extend(source.messages.first());
        }
        if self.has_more_messages.contains(to) {
            oldest.extend(self.conversations[to].messages.first());
        }
        let loaded_from = oldest.iter().map(|m| m.timestamp_ms).max();

        let target = self
            .conversations
            .get_mut(to)
            .expect("target created above");
        target.messages.extend(source.messages);
        // Stable sort: same-timestamp messages keep their relative order.
        target.messages.sort_by_key(|m| m.timestamp_ms);
        if let Some(from_ts) = loaded_from {
            target.messages.retain(|m| m.timestamp_ms >= from_ts);
            self.has_more_messages.insert(to.to_string());
        }
        target.unread += source.unread;
        if target.unread > 0 {
            // As after a restart.
            target.unread = db.unread_count(to).unwrap_or(target.unread);
        }
        target.accepted = source.accepted || (target.accepted && !is_new);
        db_warn(db.update_accepted(to, target.accepted), "update_accepted");
        // A chat that was in the list stays there.
        target.archived = source.archived && (target.archived || is_new);
        db_warn(db.set_archived(to, target.archived), "set_archived");
        if target.expiration_timer == 0 && source.expiration_timer != 0 {
            target.expiration_timer = source.expiration_timer;
            db_warn(
                db.update_expiration_timer(to, target.expiration_timer),
                "update_expiration_timer",
            );
        }

        // Lookups that referenced the retired key follow the conversation.
        if let Some(timer) = self.direct_timers.remove(from) {
            self.direct_timers.entry(to.to_string()).or_insert(timer);
        }
        if let Some(display) = self.contact_names.remove(from) {
            self.contact_names.entry(to.to_string()).or_insert(display);
        }
        if let Some(handle) = self.usernames.remove(from) {
            self.username_to_id
                .insert(handle.to_lowercase(), to.to_string());
            self.usernames.entry(to.to_string()).or_insert(handle);
        }
    }

    /// Chat-pane title for a conversation: its name, with ` (@handle)`
    /// appended for 1:1 conversations whose contact has a Signal username —
    /// gated by [`Self::show_usernames`]. Skipped when the name already *is*
    /// the handle (username-only contact with no profile name) (#612).
    pub fn display_title(&self, id: &str) -> String {
        let Some(conv) = self.conversations.get(id) else {
            return id.to_string();
        };
        if !conv.is_group
            && self.show_usernames
            && let Some(username) = self.usernames.get(id)
            && conv.name.strip_prefix('@') != Some(username.as_str())
        {
            return format!("{} (@{username})", conv.name);
        }
        conv.name.clone()
    }

    /// Wire id of the author of `msg` in conversation `conv_id`, for
    /// anything addressed to that author: a reply's quote, a reaction's
    /// `targetAuthor` (and the reactions table's `target_author` key), a
    /// pin's target, a poll vote. `account` for our own messages, else the
    /// message's `sender_id` (#854), which is what the receive path stores
    /// for reactions arriving from others, on both engines.
    ///
    /// An incoming row with an empty `sender_id` (written before the
    /// column, schema v6, i.e. by v0.1.0-v0.5.0; or demo data) never names
    /// our own account (#904 follow-up). In a 1:1 it is the peer's, so the
    /// conversation id. In a group its stored display name names a person
    /// only when exactly one does ([`Self::person_id_by_name`]).
    ///
    /// `None` when the author can't be named: a sender the envelope left
    /// out ([`DisplayMessage::has_unknown_sender`]), or a legacy group row
    /// whose name matches nobody or several people. Callers refuse then
    /// (`keys::refuse_unknown_sender`).
    pub fn message_author_id(
        &self,
        conv_id: &str,
        msg: &DisplayMessage,
        account: &str,
    ) -> Option<String> {
        if msg.is_outgoing() {
            return Some(account.to_string());
        }
        if msg.has_unknown_sender() {
            return None;
        }
        if !msg.sender_id.is_empty() {
            return Some(msg.sender_id.clone());
        }
        self.legacy_author_id(conv_id, &msg.sender)
    }

    /// Who wrote an incoming row that has no `sender_id`, only the display
    /// name `name` (see [`Self::message_author_id`]).
    pub fn legacy_author_id(&self, conv_id: &str, name: &str) -> Option<String> {
        match self.conversations.get(conv_id) {
            Some(conv) if !conv.is_group => Some(conv_id.to_string()),
            _ => self.person_id_by_name(name),
        }
    }

    /// The one person whose contact or profile name is `name`, by their
    /// wire id; `None` when nobody's is, or more than one person's.
    /// Group ids (which share `contact_names`) are not people. Exact,
    /// case-sensitive match, as the name was stored. One
    /// person's number and uuid ([`Self::same_account`]) count once, by
    /// the contact entry's key if there is one.
    pub fn person_id_by_name(&self, name: &str) -> Option<String> {
        let is_group = |id: &str| {
            self.groups.contains_key(id) || self.conversations.get(id).is_some_and(|c| c.is_group)
        };
        let named = |map: &HashMap<String, String>| {
            map.iter()
                .filter(|(id, n)| n.as_str() == name && !is_group(id))
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        };
        let mut found: Vec<String> = Vec::new();
        for id in named(&self.contact_names)
            .into_iter()
            .chain(named(&self.profile_names))
        {
            if !found.iter().any(|f| self.same_account(f, &id)) {
                found.push(id);
            }
        }
        match found.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        }
    }

    /// Whether wire ids `a` and `b` name the same account: equal, or a
    /// phone number and the ACI uuid that the contact or group lists pair
    /// it with. Both engines key a peer by E.164 once the number is known,
    /// else by uuid, so one person's id can change between a stored
    /// message and a later event (a message that arrived before contact
    /// sync keeps its uuid `sender_id` through the re-key). Never compares
    /// display names (#862).
    pub fn same_account(&self, a: &str, b: &str) -> bool {
        a == b
            || self.number_to_uuid.get(a).is_some_and(|uuid| uuid == b)
            || self.number_to_uuid.get(b).is_some_and(|uuid| uuid == a)
    }

    /// Whether an id is [`Self::same_account`] with `id`, for comparing one
    /// chat with many ids: a number's uuid is looked up once.
    pub fn is_account<'a>(&'a self, id: &'a str) -> impl Fn(&str) -> bool + 'a {
        let uuid = self.number_to_uuid.get(id).filter(|uuid| *uuid != id);
        move |other| match uuid {
            Some(uuid) => other == id || other == uuid,
            None => self.same_account(id, other),
        }
    }

    /// Every wire id `id` is [`Self::same_account`] with: `id` itself, plus
    /// the uuid the lists pair a number with, or the numbers paired with a
    /// uuid.
    pub fn account_ids(&self, id: &str) -> Vec<String> {
        let mut ids = vec![id.to_string()];
        if let Some(uuid) = self.number_to_uuid.get(id) {
            ids.push(uuid.clone());
        }
        for (number, uuid) in &self.number_to_uuid {
            if uuid == id && !ids.contains(number) {
                ids.push(number.clone());
            }
        }
        ids
    }

    /// The rows an edit or remote delete from wire sender `sender` may
    /// touch (#866): our outgoing rows when it is this account (a sync
    /// from another of our devices), else the rows stored under any of the
    /// sender's ids.
    pub fn row_author(&self, sender: &str, account: &str) -> RowAuthor {
        if sender == account {
            RowAuthor::Me
        } else {
            RowAuthor::Ids(self.account_ids(sender))
        }
    }

    /// Remember the name an envelope gave a sender (messages, typing
    /// indicators, reactions, edits, pins, votes), if none is known yet.
    /// No-op when `name` is `None` or has nothing to see in it
    /// ([`shown_name`]).
    ///
    /// Display-only (#887): the name lands in `profile_names`, never in
    /// `contact_names`. signal-cli's `sourceName` is the nickname, else the
    /// contact name, else the profile name, with nothing saying which, so a
    /// stranger's first message names them without making them a contact.
    /// Contacts come from the contact list alone, whose name wins anyway.
    pub fn remember_envelope_name(&mut self, id: &str, name: Option<&str>) {
        if let Some(name) = name.and_then(|n| shown_name(n, id)) {
            self.profile_names.entry(id.to_string()).or_insert(name);
        }
    }

    /// Display name for a person: their contact name, else their profile
    /// name (U16 PR D). Callers add their own last-resort fallback.
    pub fn person_name(&self, id: &str) -> Option<&str> {
        self.contact_names
            .get(id)
            .or_else(|| self.profile_names.get(id))
            .map(String::as_str)
    }

    /// What a quote calls its author, the person `id`.
    pub fn quote_author(&self, id: &str, account: &str) -> String {
        let name = if id == account {
            OUTGOING_SENDER
        } else {
            self.person_name(id).unwrap_or(id)
        };
        name.to_string()
    }

    /// Move a conversation to the top of the sidebar order.
    /// Returns `true` if the conversation was actually reordered.
    pub fn move_conversation_to_top(&mut self, id: &str) -> bool {
        let pos = match self.conversation_order.iter().position(|c| c == id) {
            Some(pos) => pos,
            None => return false,
        };

        self.conversation_order.remove(pos);
        self.conversation_order.insert(0, id.to_string());
        true
    }

    /// Total unread count across all conversations.
    pub fn total_unread(&self) -> usize {
        self.conversations.values().map(|c| c.unread).sum()
    }

    /// Resolve U+FFFC placeholders in a message body using bodyRanges mentions.
    /// Returns (resolved_body, mention_byte_ranges) where mention_byte_ranges are
    /// (start, end) byte offsets of each `@Name` in the resolved body.
    pub fn resolve_mentions(
        &self,
        body: &str,
        mentions: &[Mention],
    ) -> (String, Vec<(usize, usize)>) {
        resolve_mentions_with(body, mentions, &self.uuid_to_name)
    }

    /// Re-resolve @mentions across all stored messages using the current
    /// `uuid_to_name` map. Intended to be called after a contact or group list
    /// update populates previously-unknown UUIDs. Persists updated bodies to
    /// the database.
    ///
    /// Fix for #283: before this, the first render of a message with mentions
    /// that arrived before the contact list would bake the truncated UUID into
    /// the display body forever.
    ///
    /// Style ranges are byte offsets into the body, so a rewrite moves them
    /// with it (live and after a reload alike) and stores the moved ranges
    /// beside the new body (#852).
    ///
    /// Only what the raw body reproduces is rewritten (#867): a shown body
    /// that isn't a resolution of it is left alone, and a mention whose uuid
    /// has no known name keeps the name it shows (see [`re_resolve`]). A
    /// row whose body stays the same still gets its mention ranges, which a
    /// row loaded from the DB may lack.
    pub fn rebuild_mention_display(&mut self, db: &Database) {
        let uuid_to_name = &self.uuid_to_name;
        for (conv_id, conv) in self.conversations.iter_mut() {
            for msg in conv.messages.iter_mut() {
                // Mentions live on the text row; a tombstone has no text to
                // re-resolve (#866).
                if msg.mentions.is_empty() || msg.is_attachment || msg.is_deleted {
                    continue;
                }
                let Some(body_raw) = msg.body_raw.as_deref() else {
                    continue;
                };
                let Some(Reresolved {
                    body: resolved,
                    spans: ranges,
                    old_spans,
                }) = re_resolve(
                    &msg.body,
                    body_raw,
                    &msg.mentions,
                    &msg.mention_ranges,
                    uuid_to_name,
                )
                else {
                    continue;
                };
                if resolved == msg.body {
                    msg.mention_ranges = ranges;
                    continue;
                }
                let styles = remap_styles_across_mentions(
                    &msg.style_ranges,
                    body_raw,
                    &msg.mentions,
                    &msg.body,
                    &old_spans,
                    &resolved,
                    &ranges,
                );
                msg.body = resolved;
                msg.mention_ranges = ranges;
                msg.style_ranges = styles;
                // This row's own text row only (#866), and not an edit.
                db_warn(
                    db.update_mention_body(
                        conv_id,
                        msg.timestamp_ms,
                        &RowAuthor::of_row(msg),
                        &msg.body,
                        &msg.style_ranges,
                    ),
                    "update_mention_body (rebuild_mentions)",
                );
            }
        }
    }

    /// Convert text style ranges from UTF-16 offsets (on the original body) to byte offsets
    /// on the resolved body (after mention replacement). Mentions may change the body length,
    /// so we need to account for the offset shift caused by mention replacements.
    pub fn resolve_text_styles(
        &self,
        resolved_body: &str,
        text_styles: &[TextStyle],
        mentions: &[Mention],
    ) -> Vec<(usize, usize, StyleType)> {
        if text_styles.is_empty() {
            return Vec::new();
        }

        // Calculate how mention replacements shift UTF-16 offsets.
        let mut mention_shifts: Vec<(usize, i64)> = Vec::new();
        if !mentions.is_empty() {
            let mut sorted_mentions: Vec<&Mention> = mentions.iter().collect();
            sorted_mentions.sort_by_key(|m| m.start);
            let mut cumulative: i64 = 0;
            for m in &sorted_mentions {
                let name = self
                    .uuid_to_name
                    .get(&m.uuid)
                    .map(String::as_str)
                    .unwrap_or_else(|| mention_fallback_name(&m.uuid));
                let replacement_utf16_len = format!("@{name}").encode_utf16().count() as i64;
                let original_len = m.length as i64;
                cumulative += replacement_utf16_len - original_len;
                mention_shifts.push((m.start + m.length, cumulative));
            }
        }

        // For a given original UTF-16 offset, compute the shifted offset after mention replacements
        let shift_offset = |orig: usize| -> usize {
            let mut shift: i64 = 0;
            for &(boundary, cum_shift) in &mention_shifts {
                if orig >= boundary {
                    shift = cum_shift;
                } else {
                    break;
                }
            }
            (orig as i64 + shift) as usize
        };

        // Build UTF-16 to byte offset mapping for the resolved body
        let mut utf16_to_byte: Vec<usize> = Vec::new();
        let mut byte_pos = 0;
        for ch in resolved_body.chars() {
            for _ in 0..ch.len_utf16() {
                utf16_to_byte.push(byte_pos);
            }
            byte_pos += ch.len_utf8();
        }
        utf16_to_byte.push(byte_pos); // sentinel

        let body_byte_len = resolved_body.len();

        text_styles
            .iter()
            .filter_map(|ts| {
                let shifted_start = shift_offset(ts.start);
                let shifted_end = shift_offset(ts.start + ts.length);
                let byte_start = utf16_to_byte
                    .get(shifted_start)
                    .copied()
                    .unwrap_or(body_byte_len);
                let byte_end = utf16_to_byte
                    .get(shifted_end)
                    .copied()
                    .unwrap_or(body_byte_len);
                if byte_start < byte_end && byte_end <= body_byte_len {
                    Some((byte_start, byte_end, ts.style))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Re-resolve reaction sender names and quote authors using the latest contact_names.
    pub fn resolve_stored_names(&mut self, account: &str) {
        // Build phone→name lookup from message sender_id fields
        let mut phone_to_name: HashMap<String, String> = HashMap::new();
        for conv in self.conversations.values() {
            for msg in &conv.messages {
                if !msg.sender_id.is_empty()
                    && !msg.is_outgoing()
                    && !msg.sender.is_empty()
                    && msg.sender != msg.sender_id
                {
                    phone_to_name.insert(msg.sender_id.clone(), msg.sender.clone());
                }
            }
        }

        // Then profile names (U16 PR D), then contact_names on top: a
        // contact name beats a profile name.
        for (id, name) in &self.profile_names {
            phone_to_name.insert(id.clone(), name.clone());
        }
        for (phone, name) in &self.contact_names {
            phone_to_name.insert(phone.clone(), name.clone());
        }

        // Resolve reaction senders and quote authors, by their ids
        for conv in self.conversations.values_mut() {
            for msg in &mut conv.messages {
                for reaction in &mut msg.reactions {
                    if reaction.sender_id == account {
                        reaction.sender_id = OUTGOING_SENDER.to_string();
                    }
                    if reaction.is_from_me() {
                        reaction.sender = OUTGOING_SENDER.to_string();
                    } else if let Some(name) = phone_to_name.get(&reaction.sender_id) {
                        reaction.sender = name.clone();
                    }
                }
                if let Some(ref mut quote) = msg.quote {
                    if quote.author_id == account {
                        quote.author = OUTGOING_SENDER.to_string();
                    } else if let Some(name) = phone_to_name.get(&quote.author_id) {
                        quote.author = name.clone();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_envelope_name_respects_existing_entry() {
        let mut s = ConversationStore::new();
        s.remember_envelope_name("+1", None);
        s.remember_envelope_name("+1", Some(""));
        assert!(!s.profile_names.contains_key("+1"));
        s.remember_envelope_name("+1", Some("Alice"));
        assert_eq!(s.profile_names["+1"], "Alice");
        s.remember_envelope_name("+1", Some("Overwrite?"));
        assert_eq!(s.profile_names["+1"], "Alice");
        // Display-only (#887): never a contact entry.
        assert!(!s.contact_names.contains_key("+1"));
        assert_eq!(s.person_name("+1"), Some("Alice"));
    }

    // --- #904 follow-up: a legacy row's author by display name ---

    #[test]
    fn person_id_by_name_counts_one_account_once() {
        const UUID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let mut s = ConversationStore::new();
        s.contact_names.insert("+1".into(), "Alice".into());
        // The same person's envelope name, keyed by uuid.
        s.profile_names.insert(UUID.into(), "Alice".into());
        s.number_to_uuid.insert("+1".into(), UUID.into());
        assert_eq!(s.person_id_by_name("Alice").as_deref(), Some("+1"));
        // Unpaired, the uuid could be someone else.
        s.number_to_uuid.clear();
        assert_eq!(s.person_id_by_name("Alice"), None);
    }

    #[test]
    fn person_id_by_name_is_none_for_a_clash_or_no_match() {
        let mut s = ConversationStore::new();
        s.contact_names.insert("+1".into(), "Alice".into());
        s.profile_names.insert("+2".into(), "Alice".into());
        assert_eq!(s.person_id_by_name("Alice"), None, "contact vs stranger");
        assert_eq!(s.person_id_by_name("alice"), None, "exact match only");
        assert_eq!(s.person_id_by_name("+1***4321"), None);
        // A group conversation sharing the name is not a person.
        s.profile_names.clear();
        s.contact_names.insert("g1".into(), "Alice".into());
        let db = crate::db::Database::open_in_memory().unwrap();
        s.get_or_create_conversation("g1", "Alice", true, &db);
        assert_eq!(s.person_id_by_name("Alice").as_deref(), Some("+1"));
    }

    // --- #866: the rows an edit or delete from a wire sender may touch ---

    #[test]
    fn account_ids_are_exactly_the_ids_same_account_accepts() {
        let mut s = ConversationStore::new();
        s.number_to_uuid
            .insert("+1".to_string(), "uuid-1".to_string());
        s.number_to_uuid
            .insert("+2".to_string(), "uuid-2".to_string());
        assert_eq!(s.account_ids("+1"), vec!["+1", "uuid-1"]);
        assert_eq!(s.account_ids("uuid-1"), vec!["uuid-1", "+1"]);
        assert_eq!(s.account_ids("+3"), vec!["+3"]);
        for id in ["+1", "uuid-1", "+2", "uuid-2", "+3"] {
            for other in ["+1", "uuid-1", "+2", "uuid-2", "+3"] {
                assert_eq!(
                    s.account_ids(id).iter().any(|x| x == other),
                    s.same_account(id, other),
                    "{id} vs {other}"
                );
            }
        }
    }

    #[test]
    fn row_author_is_me_only_for_this_account() {
        let mut s = ConversationStore::new();
        s.number_to_uuid
            .insert("+1".to_string(), "uuid-1".to_string());
        assert_eq!(s.row_author("+10", "+10"), RowAuthor::Me);
        assert_eq!(
            s.row_author("uuid-1", "+10"),
            RowAuthor::Ids(vec!["uuid-1".to_string(), "+1".to_string()])
        );
    }

    // --- #852: styles follow a mention rewrite ---

    fn mention(start: usize, uuid: &str) -> Mention {
        Mention {
            start,
            length: 1,
            uuid: uuid.to_string(),
        }
    }

    /// Resolve `raw` under `names` (uuid, name) pairs.
    fn resolve(
        raw: &str,
        mentions: &[Mention],
        names: &[(&str, &str)],
    ) -> (String, Vec<(usize, usize)>) {
        let map = names
            .iter()
            .map(|(u, n)| (u.to_string(), n.to_string()))
            .collect();
        resolve_mentions_with(raw, mentions, &map)
    }

    #[test]
    fn remap_uses_live_mention_ranges_and_snaps_inside_mentions() {
        let raw = "hi \u{FFFC}!";
        let mentions = [mention(3, "u1")];
        let (old, old_ranges) = resolve(raw, &mentions, &[("u1", "Al")]);
        let (new, new_ranges) = resolve(raw, &mentions, &[("u1", "Alexandra")]);
        assert_eq!(old, "hi @Al!");
        // "hi" bold, "l" (inside the mention) italic, "!" struck.
        let styles = [
            (0, 2, StyleType::Bold),
            (5, 6, StyleType::Italic),
            (6, 7, StyleType::Strikethrough),
        ];
        let moved = remap_styles_across_mentions(
            &styles,
            raw,
            &mentions,
            &old,
            &old_ranges,
            &new,
            &new_ranges,
        );
        assert_eq!(
            moved,
            vec![
                (0, 2, StyleType::Bold),
                (3, 13, StyleType::Italic), // grows to the whole new mention
                (13, 14, StyleType::Strikethrough),
            ]
        );
    }

    #[test]
    fn remap_drops_styles_when_old_mentions_are_ambiguous() {
        // Old names "Al Bo" and "Cy" vs "Al" and "Bo Cy" both give
        // "@Al Bo @Cy": without the live ranges the split can't be known.
        let raw = "\u{FFFC} \u{FFFC} end";
        let mentions = [mention(0, "u1"), mention(2, "u2")];
        let (old, _) = resolve(raw, &mentions, &[("u1", "Al Bo"), ("u2", "Cy")]);
        assert_eq!(old, "@Al Bo @Cy end");
        let (alt, _) = resolve(raw, &mentions, &[("u1", "Al"), ("u2", "Bo @Cy")]);
        assert_eq!(alt, "@Al @Bo @Cy end", "names may hold '@' and spaces");
        let (new, new_ranges) = resolve(raw, &mentions, &[("u1", "A"), ("u2", "B")]);
        let styles = [(11, 14, StyleType::Bold)];
        assert!(
            match_mention_spans(&alt, &raw_segments(raw, &mentions).unwrap())
                == SpanMatch::Ambiguous,
            "two splits fit"
        );
        assert!(
            remap_styles_across_mentions(&styles, raw, &mentions, &alt, &[], &new, &new_ranges)
                .is_empty()
        );
        // The unambiguous body recovers exactly.
        let moved =
            remap_styles_across_mentions(&styles, raw, &mentions, &old, &[], &new, &new_ranges);
        assert_eq!(new, "@A @B end");
        assert_eq!(moved, vec![(6, 9, StyleType::Bold)]);
    }

    #[test]
    fn remap_drops_styles_for_malformed_mentions() {
        let styles = [(0, 2, StyleType::Bold)];
        // Mention past the end of the raw body.
        let bad = [mention(40, "u1")];
        assert!(
            remap_styles_across_mentions(&styles, "hi", &bad, "hi", &[], "hi!", &[]).is_empty()
        );
        // Mention splitting a surrogate pair (😀 is two UTF-16 units).
        let split = [mention(1, "u1")];
        assert!(
            remap_styles_across_mentions(&styles, "\u{1F600}x", &split, "ab", &[], "cd", &[])
                .is_empty()
        );
    }

    #[test]
    fn style_range_fits_requires_bounds_and_boundaries() {
        assert!(style_range_fits("h\u{e9}llo", 0, 3));
        assert!(!style_range_fits("h\u{e9}llo", 0, 2), "inside é");
        assert!(!style_range_fits("hello", 2, 2), "empty");
        assert!(!style_range_fits("hello", 3, 2), "reversed");
        assert!(!style_range_fits("hello", 0, 6), "past the end");
    }

    fn names_map(names: &[(&str, &str)]) -> HashMap<String, String> {
        names
            .iter()
            .map(|(u, n)| (u.to_string(), n.to_string()))
            .collect()
    }

    #[test]
    fn assemble_matches_resolve_mentions_with() {
        // re_resolve builds bodies by assembly; it must agree with the
        // receive path's resolution byte for byte.
        let cases: &[(&str, Vec<Mention>)] = &[
            ("\u{FFFC} hi", vec![mention(0, "u1")]),
            (
                "a \u{FFFC}\u{FFFC} b",
                vec![mention(2, "u1"), mention(3, "u2")],
            ),
            (
                "caf\u{e9} \u{1F600} \u{FFFC} end \u{FFFC}",
                vec![mention(9, "u2"), mention(7, "u1")],
            ),
            ("\u{FFFC}", vec![mention(0, "unknown-uuid-1234")]),
        ];
        let map = names_map(&[("u1", "Ann Lee"), ("u2", "B\u{f6}b")]);
        for (raw, mentions) in cases {
            let segments = raw_segments(raw, mentions).unwrap();
            let names: Vec<&str> = sorted_mentions(mentions)
                .iter()
                .map(|m| {
                    map.get(&m.uuid)
                        .map(String::as_str)
                        .unwrap_or_else(|| mention_fallback_name(&m.uuid))
                })
                .collect();
            assert_eq!(
                assemble_mentions(&segments, &names),
                resolve_mentions_with(raw, mentions, &map),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn re_resolve_leaves_a_body_that_is_no_resolution_alone() {
        // The body shows text the raw body lacks (an attachment prefix):
        // re-resolving would drop it (#867).
        let raw = "hey \u{FFFC} now";
        let mentions = [mention(4, "u1")];
        let map = names_map(&[("u1", "Alicia")]);
        assert_eq!(
            re_resolve("[image: a.png] hey @Alice now", raw, &mentions, &[], &map),
            None
        );
        assert_eq!(
            re_resolve("hey @Alice later", raw, &mentions, &[], &map),
            None,
            "trailing text differs"
        );
        assert_eq!(
            re_resolve("hey @Alice now", raw, &mentions, &[], &map),
            Some(reresolved("hey @Alicia now", &[(4, 11)], &[(4, 10)]))
        );
    }

    fn reresolved(body: &str, spans: &[(usize, usize)], old: &[(usize, usize)]) -> Reresolved {
        Reresolved {
            body: body.to_string(),
            spans: spans.to_vec(),
            old_spans: old.to_vec(),
        }
    }

    #[test]
    fn re_resolve_keeps_the_shown_name_of_an_unknown_uuid() {
        let raw = "\u{FFFC} and \u{FFFC}";
        let mentions = [mention(0, "u1"), mention(6, "u2")];
        // u2 is known, u1 isn't: u1 keeps "Dave", u2 gets its name.
        let map = names_map(&[("u2", "Bob")]);
        assert_eq!(
            re_resolve("@Dave and @bbbbbbbb", raw, &mentions, &[], &map),
            Some(reresolved(
                "@Dave and @Bob",
                &[(0, 5), (10, 14)],
                &[(0, 5), (10, 19)]
            ))
        );
    }

    #[test]
    fn re_resolve_with_ambiguous_spans_needs_every_name() {
        // "@Al @Bo @Cy end" splits as "Al @Bo"+"Cy" or "Al"+"Bo @Cy".
        let raw = "\u{FFFC} \u{FFFC} end";
        let mentions = [mention(0, "u1"), mention(2, "u2")];
        let body = "@Al @Bo @Cy end";
        assert_eq!(
            re_resolve(body, raw, &mentions, &[], &names_map(&[("u1", "Al @Bo")])),
            None,
            "u2 unknown: its shown name can't be told apart"
        );
        let map = names_map(&[("u1", "Al @Bo"), ("u2", "Cy")]);
        assert_eq!(
            re_resolve(body, raw, &mentions, &[], &map),
            Some(reresolved(body, &[(0, 7), (8, 11)], &[]))
        );
        // The live ranges settle the split without names.
        assert_eq!(
            re_resolve(body, raw, &mentions, &[(0, 7), (8, 11)], &HashMap::new()),
            Some(reresolved(body, &[(0, 7), (8, 11)], &[(0, 7), (8, 11)]))
        );
    }

    #[test]
    fn loaded_mention_ranges_only_when_unique() {
        let mentions = [mention(0, "u1")];
        assert_eq!(
            loaded_mention_ranges("@Bob hi", Some("\u{FFFC} hi"), &mentions),
            vec![(0, 4)]
        );
        assert!(loaded_mention_ranges("@Bob hi", None, &mentions).is_empty());
        assert!(loaded_mention_ranges("other", Some("\u{FFFC} hi"), &mentions).is_empty());
        let two = [mention(0, "u1"), mention(2, "u2")];
        assert!(
            loaded_mention_ranges("@Al @Bo @Cy end", Some("\u{FFFC} \u{FFFC} end"), &two)
                .is_empty(),
            "ambiguous"
        );
    }

    #[test]
    fn rebuild_skips_a_body_its_raw_body_cannot_reproduce() {
        // An in-memory row whose raw body lacks the attachment prefix its
        // body shows (as composer sends stored before #867).
        let db = Database::open_in_memory().unwrap();
        let mut s = ConversationStore::new();
        s.get_or_create_conversation("+1", "Alice", false, &db);
        let conv = s.conversations.get_mut("+1").unwrap();
        conv.messages.push(DisplayMessage {
            sender: OUTGOING_SENDER.to_string(),
            timestamp: Utc::now(),
            body: "[image: a.png] hey @Alice".to_string(),
            is_system: false,
            image_lines: None,
            image_path: None,
            status: Some(MessageStatus::Sent),
            timestamp_ms: 1000,
            reactions: Vec::new(),
            mention_ranges: vec![(19, 25)],
            body_raw: Some("hey \u{FFFC}".to_string()),
            mentions: vec![mention(4, "u1")],
            style_ranges: vec![(15, 18, StyleType::Bold)],
            quote: None,
            is_edited: false,
            is_deleted: false,
            is_pinned: false,
            sender_id: OUTGOING_SENDER.to_string(),
            is_attachment: false,
            expires_in_seconds: 0,
            expiration_start_ms: 0,
            poll_data: None,
            poll_votes: Vec::new(),
            preview: None,
            preview_image_lines: None,
            preview_image_path: None,
            image_dims: None,
            preview_image_dims: None,
        });
        s.uuid_to_name
            .insert("u1".to_string(), "Alicia".to_string());
        s.rebuild_mention_display(&db);
        let msg = &s.conversations["+1"].messages[0];
        assert_eq!(msg.body, "[image: a.png] hey @Alice");
        assert_eq!(msg.style_ranges, vec![(15, 18, StyleType::Bold)]);
    }

    // --- #877: an unnamed mention id from the wire need not be ASCII ---

    /// 9 chars of 3 bytes each: byte 8 falls inside the 3rd char.
    const NON_ASCII_ID_877: &str =
        "\u{20ac}\u{20ac}\u{20ac}\u{20ac}\u{20ac}\u{20ac}\u{20ac}\u{20ac}\u{20ac}";

    #[test]
    fn unnamed_non_ascii_mention_id_falls_back_to_its_first_8_chars() {
        let (body, ranges) = resolve("hi \u{FFFC}!", &[mention(3, NON_ASCII_ID_877)], &[]);
        let short = "\u{20ac}".repeat(8);
        assert_eq!(body, format!("hi @{short}!"));
        assert_eq!(ranges, vec![(3, 3 + 1 + short.len())]);
    }

    #[test]
    fn unnamed_ascii_mention_id_still_falls_back_to_8_chars() {
        let (body, _) = resolve(
            "\u{FFFC}",
            &[mention(0, "cccccccc-1111-4222-8333-444444444444")],
            &[],
        );
        assert_eq!(body, "@cccccccc");
        let (short, _) = resolve("\u{FFFC}", &[mention(0, "abc")], &[]);
        assert_eq!(short, "@abc");
    }

    #[test]
    fn text_styles_after_a_non_ascii_mention_id_do_not_panic() {
        let s = ConversationStore::new();
        let raw = "\u{FFFC} bold";
        let mentions = [mention(0, NON_ASCII_ID_877)];
        let (body, _) = resolve(raw, &mentions, &[]);
        let styles = [TextStyle {
            start: 2,
            length: 4,
            style: StyleType::Bold,
        }];
        let ranges = s.resolve_text_styles(&body, &styles, &mentions);
        let texts: Vec<&str> = ranges.iter().map(|&(a, b, _)| &body[a..b]).collect();
        assert_eq!(texts, vec!["bold"]);
    }

    // --- an edit restores the mentions a body shows ---

    #[test]
    fn shown_mentions_recovers_spans_or_gives_up() {
        let raw = "\u{FFFC} x \u{FFFC}";
        let mentions = [mention(4, "u2"), mention(0, "u1")];
        let body = "@A x @B x @C";
        let names = names_map(&[("u1", "A x @B"), ("u2", "C")]);
        let texts = |found: Vec<(usize, usize, &str)>| -> Vec<(String, String)> {
            found
                .into_iter()
                .map(|(s, e, u)| (body[s..e].to_string(), u.to_string()))
                .collect()
        };
        let pair = |t: &str, u: &str| (t.to_string(), u.to_string());

        // Live ranges that fit win.
        let live = [(0, 7), (10, 12)];
        assert_eq!(
            texts(shown_mentions(
                body,
                Some(raw),
                &mentions,
                &live,
                &HashMap::new()
            )),
            vec![pair("@A x @B", "u1"), pair("@C", "u2")]
        );
        // No ranges and an ambiguous text: today's names settle it...
        assert_eq!(
            texts(shown_mentions(body, Some(raw), &mentions, &[], &names)),
            vec![pair("@A x @B", "u1"), pair("@C", "u2")]
        );
        // ...or nothing is guessed.
        assert!(shown_mentions(body, Some(raw), &mentions, &[], &HashMap::new()).is_empty());
        // A body that is no resolution of the raw body, or no raw body.
        assert!(shown_mentions("other", Some(raw), &mentions, &[], &names).is_empty());
        assert!(shown_mentions(body, None, &mentions, &live, &names).is_empty());
    }
}
