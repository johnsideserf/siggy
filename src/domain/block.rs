//! Which chats are blocked: siggy's own list, and the engine's (#895).
//!
//! `/block` puts a chat on siggy's own list, which is stored in the DB. The
//! engine has a list too, with the blocks made on the phone. It arrives as
//! a [`BlockReport`] and is kept in memory only. A chat is blocked if it is
//! on either list: `App::is_blocked` is the one place to ask.
//!
//! signal-cli gets siggy's blocks as well and syncs them, so its answer is
//! the truth for both lists. The native engine can't sync blocks yet (#643
//! U16): there a block stays on this device, the status text says so, and
//! the engine's report never mentions it.
//!
//! The functions here that take `is` ask it whether an id belongs to the
//! chat in question. A person can be on a list by number or by uuid.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::signal::types::{BlockReport, ListedChat};

#[derive(Default)]
pub struct BlockState {
    /// siggy's own list, keyed by conversation id (E.164, ACI uuid, or
    /// base64 group id).
    pub conversations: HashSet<String>,
    /// The engine's list, as of its last report.
    pub remote: Vec<RemoteBlock>,
    /// Whether the engine has reported the people, and the groups, since
    /// siggy started. See [`Self::is_known`].
    pub people_reported: bool,
    pub groups_reported: bool,
    /// When the engine last connected.
    pub connected_at: Option<Instant>,
    /// KTD-10 capability gate (#643 U16): true when the active backend
    /// cannot sync a block to the user's other devices (the native engine).
    /// `/block` and `/unblock` then only change siggy's own list.
    pub sync_gated: bool,
    /// Chats whose `/unblock` found them only on the engine's list, so that
    /// undoing it doesn't put them on siggy's own.
    remote_only: HashSet<String>,
    /// When the last block or unblock of a chat was answered. A list that
    /// was asked for before that may not have it.
    answered: HashMap<String, Instant>,
}

/// A chat the engine blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBlock {
    /// Every id the engine has for it, see [`ListedChat::ids`].
    pub ids: Vec<String>,
    pub is_group: bool,
    /// An `/unblock` is on its way, so it doesn't count.
    pub lifted: bool,
}

impl RemoteBlock {
    fn is(&self, is: &impl Fn(&str) -> bool) -> bool {
        self.ids.iter().any(|id| is(id))
    }
}

impl BlockState {
    /// How long after connecting siggy waits for the engine to say whom it
    /// blocks. By then an unanswered request to signal-cli counts as lost
    /// anyway (`PENDING_REQUEST_TTL`). A list that failed isn't asked for
    /// again.
    pub const REPORT_WAIT: Duration = Duration::from_secs(60);

    /// How long a block or unblock waits for the answer to an earlier one of
    /// the same chat. signal-cli stores a change before it uses the network,
    /// so by then the earlier one is done, or lost.
    pub const ANSWER_WAIT: Duration = Duration::from_secs(60);

    /// Whether siggy knows whom the engine blocks (#1020). Until then, a chat
    /// that doesn't look blocked may be, so nobody gets to hear that the user
    /// reads or types. What was reported stays known when the engine
    /// reconnects.
    ///
    /// A report can fail or never come. After [`Self::REPORT_WAIT`]
    /// siggy goes by what it has.
    pub fn is_known(&self) -> bool {
        let waited = |since: Instant| since.elapsed() >= Self::REPORT_WAIT;
        (self.people_reported && self.groups_reported) || self.connected_at.is_some_and(waited)
    }

    pub fn is_blocked(&self, is: impl Fn(&str) -> bool) -> bool {
        self.conversations.iter().any(|id| is(id)) || self.is_blocked_by_engine(is)
    }

    pub fn is_blocked_by_engine(&self, is: impl Fn(&str) -> bool) -> bool {
        self.remote
            .iter()
            .any(|block| !block.lifted && block.is(&is))
    }

    /// Take a chat off siggy's own list. Returns the ids it was there by.
    pub fn remove_own(&mut self, is: impl Fn(&str) -> bool) -> Vec<String> {
        self.conversations.extract_if(|id| is(id)).collect()
    }

    /// `/unblock` for an engine that does it for every device: the chat
    /// `conv_id` shows as unblocked until the answer. `was_own` is whether
    /// it was on siggy's own list.
    pub fn lift(&mut self, conv_id: &str, was_own: bool, is: impl Fn(&str) -> bool) {
        for block in self.remote.iter_mut().filter(|block| block.is(&is)) {
            block.lifted = true;
        }
        if was_own {
            self.remote_only.remove(conv_id);
        } else {
            self.remote_only.insert(conv_id.to_string());
        }
    }

    /// Whether the last `/unblock` of `conv_id` took it off siggy's own list.
    pub fn unblock_was_own(&self, conv_id: &str) -> bool {
        !self.remote_only.contains(conv_id)
    }

    /// A block or unblock of `conv_id` was answered, or never went out.
    /// `now_blocked` is what the engine has done, `None` if it did nothing
    /// or a later request has taken over. `still_lifted`: another unblock of
    /// it waits or is on its way.
    pub fn answered(
        &mut self,
        conv_id: &str,
        is_group: bool,
        now_blocked: Option<bool>,
        still_lifted: bool,
        is: impl Fn(&str) -> bool,
    ) {
        self.answered.insert(conv_id.to_string(), Instant::now());
        if now_blocked == Some(false) {
            self.remote.retain(|block| !block.is(&is));
        }
        let mut known = false;
        for block in self.remote.iter_mut().filter(|block| block.is(&is)) {
            block.lifted = still_lifted;
            known = true;
        }
        if now_blocked == Some(true) && !known {
            self.remote.push(RemoteBlock {
                ids: vec![conv_id.to_string()],
                is_group,
                lifted: still_lifted,
            });
        }
    }

    /// Replace the engine's list by a new report. Returns the chats it took
    /// off siggy's own list, because the engine says they are not blocked.
    ///
    /// Two kinds of chats stay as they are: those the report doesn't say
    /// anything about, and those with a block or unblock that is on its way
    /// (`on_their_way`) or was answered after the list was asked for. Such a
    /// list may be from before the change.
    pub fn apply(
        &mut self,
        report: BlockReport,
        on_their_way: &[String],
        same: impl Fn(&str, &str) -> bool,
    ) -> Vec<String> {
        let changed: Vec<&String> = self
            .answered
            .iter()
            .filter(|(_, at)| report.asked_at.is_some_and(|asked| **at >= asked))
            .map(|(id, _)| id)
            .chain(on_their_way)
            .collect();
        let matches = |ids: &[String], other: &str| ids.iter().any(|id| same(id, other));
        let is_changed = |ids: &[String]| changed.iter().any(|id| matches(ids, id));

        let mut unblocked = Vec::new();
        for (list, is_group) in [(report.people, false), (report.groups, true)] {
            let Some(list) = list else { continue };
            if is_group {
                self.groups_reported = true;
            } else {
                self.people_reported = true;
            }
            let (unknown, told): (Vec<ListedChat>, Vec<ListedChat>) = list
                .into_iter()
                .partition(|chat| chat.blocked.is_none() || is_changed(&chat.ids));
            self.remote.retain(|old| {
                old.is_group != is_group
                    || is_changed(&old.ids)
                    || unknown
                        .iter()
                        .any(|chat| old.is(&|id: &str| matches(&chat.ids, id)))
            });
            for chat in told {
                if chat.blocked == Some(true) {
                    self.remote.push(RemoteBlock {
                        ids: chat.ids,
                        is_group,
                        lifted: false,
                    });
                } else if !self.conversations.is_empty() {
                    let own = self.conversations.extract_if(|id| matches(&chat.ids, id));
                    unblocked.extend(own);
                }
            }
        }
        unblocked
    }

    /// The conversation `from` is `to` now, as its number became known.
    /// Returns whether it was on siggy's own list, by its old id. Everything
    /// else here finds a person by either id.
    pub fn rekey(&mut self, from: &str, to: &str) -> bool {
        let own = self.conversations.remove(from);
        if own {
            self.conversations.insert(to.to_string());
        }
        own
    }
}
