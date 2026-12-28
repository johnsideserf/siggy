//! Popup state for slash-command, @mention, and group-join autocomplete.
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
    /// Byte offset of the '@' trigger in the input buffer
    pub mention_trigger_pos: usize,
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
            mention_trigger_pos: 0,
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
        }
    }

    /// Clear all candidates. Caller must also call `App::close_overlay`
    /// if the autocomplete overlay was open.
    pub fn clear(&mut self) {
        self.command_candidates.clear();
        self.mention_candidates.clear();
        self.join_candidates.clear();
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
