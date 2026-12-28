//! Popup state for slash-command, @mention, group-join, and emoji-shortcode
//! autocomplete.
//!
//! Holds the current candidate list, selected index, and any pending
//! `@mention` resolutions. The behavior (filter logic, key handling) lives
//! in [`crate::app`]; this module owns only the data.

/// Which autocomplete mode is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutocompleteMode {
    #[default]
    Command,
    Mention,
    Join,
    /// `:shortcode` typed in the composer, completed to the emoji glyph.
    Emoji,
}

/// Autocomplete popup state: candidates, selection index, and pending mentions.
pub struct AutocompleteState {
    /// Indices into COMMANDS for current matches
    pub command_candidates: Vec<usize>,
    /// Selected item in autocomplete popup
    pub index: usize,
    /// Current autocomplete mode (Command vs Mention vs Join)
    pub mode: AutocompleteMode,
    /// Mention autocomplete candidates: (phone, display_name, uuid)
    pub mention_candidates: Vec<(String, String, Option<String>)>,
    /// Join autocomplete candidates: (display_text, completion_value)
    pub join_candidates: Vec<(String, String)>,
    /// Emoji shortcode candidates: (glyph, shortcode)
    pub emoji_candidates: Vec<(String, String)>,
    /// Byte offset of the '@' trigger in the input buffer
    pub mention_trigger_pos: usize,
    /// Byte offset of the ':' trigger for emoji shortcode completion
    pub emoji_trigger_pos: usize,
    /// Completed mentions for the current input: (display_name, uuid)
    pub pending_mentions: Vec<(String, Option<String>)>,
}

impl Default for AutocompleteState {
    fn default() -> Self {
        Self::new()
    }
}

impl AutocompleteState {
    pub fn new() -> Self {
        Self {
            command_candidates: Vec::new(),
            index: 0,
            mode: AutocompleteMode::Command,
            mention_candidates: Vec::new(),
            join_candidates: Vec::new(),
            emoji_candidates: Vec::new(),
            mention_trigger_pos: 0,
            emoji_trigger_pos: 0,
            pending_mentions: Vec::new(),
        }
    }

    /// Whether there are no candidates in the current mode.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of candidates in the current mode.
    pub fn len(&self) -> usize {
        match self.mode {
            AutocompleteMode::Command => self.command_candidates.len(),
            AutocompleteMode::Mention => self.mention_candidates.len(),
            AutocompleteMode::Join => self.join_candidates.len(),
            AutocompleteMode::Emoji => self.emoji_candidates.len(),
        }
    }

    /// Clear all candidates. Caller must also call `App::close_overlay`
    /// if the autocomplete overlay was open.
    pub fn clear(&mut self) {
        self.command_candidates.clear();
        self.mention_candidates.clear();
        self.join_candidates.clear();
        self.emoji_candidates.clear();
        self.index = 0;
    }

    /// Where each picked mention's `@Name` sits in `text`:
    /// `(byte_start, byte_end, index into pending_mentions)`, in text
    /// order (#876).
    ///
    /// The composer records only which names were picked, not where (the
    /// buffer is edited freely afterwards), so each pick claims the first
    /// free `@Name` that stands as a whole word: the `@` not preceded by a
    /// letter or digit, the name not followed by one (or `_`; see
    /// `is_whole_mention` for where style markers fit in). Longer names
    /// claim first and no span is claimed twice, so `@Al` never binds
    /// inside `@Alice` or `@Al Smith`, a name picked twice binds two
    /// mentions, and an `@Name` nobody picked stays text. When one name
    /// was picked once but appears twice, the first appearance binds.
    ///
    /// Only an `@Name` span `(byte_start, byte_end)` that `allowed`
    /// accepts is free to claim: one it refuses stays text, and the pick
    /// may claim a later appearance (#882).
    pub fn picked_mention_spans(
        &self,
        text: &str,
        allowed: impl Fn(usize, usize) -> bool,
    ) -> Vec<(usize, usize, usize)> {
        let mut order: Vec<usize> = (0..self.pending_mentions.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.pending_mentions[i].0.len()));
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        for i in order {
            let name = &self.pending_mentions[i].0;
            if name.is_empty() {
                continue;
            }
            let needle = format!("@{name}");
            let free = text
                .match_indices(&needle)
                .map(|(pos, _)| (pos, pos + needle.len()))
                .find(|&(start, end)| {
                    is_whole_mention(text, start, end)
                        && allowed(start, end)
                        && !spans.iter().any(|&(s, e, _)| start < e && s < end)
                });
            if let Some((start, end)) = free {
                spans.push((start, end, i));
            }
        }
        spans.sort_unstable();
        spans
    }
}

/// Whether `text[start..end]` (an `@Name`) is a whole word: no letter or
/// digit right before the `@`, and none (nor `_`) right after the name.
/// The send path binds mentions in the text with its style markers already
/// stripped (#882), so a `_` here is a literal one: `_@Bob_` binds, while
/// `@Bob_jr` stays text.
fn is_whole_mention(text: &str, start: usize, end: usize) -> bool {
    let before_ok = text[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric());
    let after_ok = text[end..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric() && c != '_');
    before_ok && after_ok
}

/// From how many characters on a shortcode only needs to contain what was
/// typed. Shorter text would match smileys: `:DD` is in `teddy_bear`, and
/// Enter would insert that instead of sending the message.
const EMOJI_CONTAINS_FROM: usize = 3;

/// How many emoji rows the composer popup shows.
const EMOJI_MATCH_LIMIT: usize = 20;

/// Shortcodes matching `prefix` (already lowercased, at least two characters).
/// Prefix hits come first, shortest shortcode first, then substring hits
/// (see [`EMOJI_CONTAINS_FROM`]).
pub fn emoji_matches(prefix: &str) -> Vec<(String, String)> {
    let mut prefix_hits: Vec<(String, String)> = Vec::new();
    let mut contains_hits: Vec<(String, String)> = Vec::new();
    for emoji in emojis::iter() {
        let glyph = emoji.as_str();
        for code in emoji.shortcodes() {
            if code.starts_with(prefix) {
                prefix_hits.push((glyph.to_string(), code.to_string()));
            } else if prefix.len() >= EMOJI_CONTAINS_FROM && code.contains(prefix) {
                contains_hits.push((glyph.to_string(), code.to_string()));
            }
        }
    }
    let by_code =
        |a: &(String, String), b: &(String, String)| a.1.len().cmp(&b.1.len()).then(a.1.cmp(&b.1));
    prefix_hits.sort_by(by_code);
    prefix_hits.truncate(EMOJI_MATCH_LIMIT);
    if prefix_hits.len() < EMOJI_MATCH_LIMIT {
        contains_hits.sort_by(by_code);
        let room = EMOJI_MATCH_LIMIT - prefix_hits.len();
        prefix_hits.extend(contains_hits.into_iter().take(room));
    }
    prefix_hits
}
