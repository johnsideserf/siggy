//! Creating, changing and leaving groups (#999).
//!
//! presage plans each change on the group as the server has it then, and
//! knows whether the server took it. Only after that is the request answered,
//! and then the other members and our own devices are told. If that fails, the
//! group is changed all the same, and siggy says both.
//!
//! Our phone learns of a new group from that message alone. It is also in the
//! storage service for Signal's own apps, which presage can't write to.
//!
//! We are out of a group once the group server says so, and not before: an
//! error proves nothing, and the chat of a group we are in must not go to the
//! archive. presage keeps that as a mark beside its copy of the group, and
//! clears it when we are in the group again.

use std::rc::Rc;
use std::time::Duration;

use presage::libsignal_service::prelude::phonenumber::Mode;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::manager::{GroupEdit, Untold};
use presage::model::groups::Group;
use presage::store::ContentsStore as _;
use presage_store_sqlite::SqliteStore;
use tokio::sync::{Mutex, mpsc};

use super::guarded_store::Engine;
use super::send::{SilentAction, emit, finish_action, stored_group, wire, without_ids};
use super::supervisor::{self, EngineEvent};
use crate::debug_log;
use crate::signal::types::{SendToken, SignalEvent};

/// For all members together. They are told one after the other.
const TELL_TIMEOUT: Duration = Duration::from_secs(120);

/// Groups are named by their base64 id.
pub enum GroupChange {
    Create { name: String },
    Rename { group_id: String, name: String },
    Timer { group_id: String, seconds: u32 },
    Leave { group_id: String },
}

/// What the store knows of a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GroupState {
    revision: u32,
    /// Not if we are only invited.
    pub(super) are_in: bool,
}

impl GroupState {
    pub(super) async fn of(
        store: &SqliteStore,
        master_key: GroupMasterKeyBytes,
        group: &Group,
        own_aci: &str,
    ) -> Self {
        let mut members = group.members.iter();
        let is_member = members.any(|m| m.aci.service_id_string() == own_aci);
        let left = store.is_group_left(master_key).await.unwrap_or_else(|e| {
            debug_log::logf(format_args!("native groups: mark not read: {e}"));
            false
        });
        Self {
            revision: group.revision,
            are_in: is_member && !left,
        }
    }
}

/// `None` if the store doesn't have the group.
pub(super) async fn state(
    store: &SqliteStore,
    master_key: GroupMasterKeyBytes,
    own_aci: &str,
) -> Option<GroupState> {
    let group = store.group(master_key).await.ok()??;
    Some(GroupState::of(store, master_key, &group, own_aci).await)
}

/// One change is made after the other, in the order the user asked for them.
pub(super) type Turn = Rc<Mutex<()>>;

/// Start to change a group, and answer the request `token`. A function of its
/// own, because the send loop's future is almost too big for a test thread's
/// stack.
pub(super) fn start(
    manager: &Engine,
    change: GroupChange,
    token: SendToken,
    turn: &Turn,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
    on_its_way: Option<SilentAction>,
) {
    let (manager, event_tx, turn) = (manager.clone(), event_tx.clone(), turn.clone());
    tokio::task::spawn_local(async move {
        let kind = Kind::of(&change);
        let update = {
            let _turn = turn.lock().await;
            // In a task of its own, so that a panic is answered as well.
            let made = tokio::task::spawn_local(make(manager.clone(), change)).await;
            let made = made.unwrap_or_else(|_| Err("something went wrong in siggy".to_string()));
            if let Err(why) = &made {
                debug_log::logf(format_args!("native group change: not made: {why}"));
            }
            let reload = async || {
                let ids = &manager.registration_data().service_ids;
                let number = &manager.registration_data().phone_number;
                let number = number.format().mode(Mode::E164).to_string();
                let (store, aci) = (SqliteStore::clone(manager.store()), ids.aci.to_string());
                supervisor::reload_directory(&store, &aci, &number, &event_tx).await;
            };
            let (update, error) = match made {
                Ok(update) => (update, None),
                Err(why) => (None, Some(why)),
            };
            // Before the answer, so that a new group is there with it, and
            // the reason for a failure stays on the screen: it can be that we
            // are not in the group any more, which the list shows. But when we
            // have left, the answer closes the chat, and the list is for later.
            if kind == Kind::Leave && error.is_none() {
                finish_action(&event_tx, &token, None);
                reload().await;
            } else {
                reload().await;
                finish_action(&event_tx, &token, error);
            }
            update
        };
        if let Some(update) = update {
            let is_stored = wire::is_stored(&update);
            let tell = wire::announce(manager, update);
            let untold = tokio::time::timeout(TELL_TIMEOUT, tell).await.ok();
            if let Some(text) = caveat(kind, is_stored, untold) {
                debug_log::logf(format_args!("native group change: {text}"));
                emit(&event_tx, SignalEvent::Notice(text));
            }
        }
        drop(on_its_way);
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Create,
    Change,
    Leave,
}

impl Kind {
    fn of(change: &GroupChange) -> Self {
        match change {
            GroupChange::Create { .. } => Self::Create,
            GroupChange::Rename { .. } | GroupChange::Timer { .. } => Self::Change,
            GroupChange::Leave { .. } => Self::Leave,
        }
    }
}

/// `None` if the group is that way already.
async fn make(manager: Engine, change: GroupChange) -> Result<Option<wire::GroupUpdate>, String> {
    let (group_id, edit) = match change {
        GroupChange::Create { name } => {
            let created = wire::create_group(manager, name).await;
            return created.map(Some).map_err(|why| without_ids(&why));
        }
        GroupChange::Rename { group_id, name } => (group_id, GroupEdit::Title(name)),
        GroupChange::Timer { group_id, seconds } => (group_id, GroupEdit::Timer(seconds)),
        GroupChange::Leave { group_id } => (group_id, GroupEdit::Leave),
    };
    let group: Option<(GroupMasterKeyBytes, u32)> = stored_group(&manager, &group_id).await;
    let (master_key, _) = group.ok_or("siggy doesn't know this group")?;
    let changed = wire::change_group(manager, master_key, edit).await;
    changed.map_err(|why| without_ids(&why))
}

/// What did not work after the server took a change. `untold`: `None` if it
/// took too long to know.
fn caveat(kind: Kind, is_stored: bool, untold: Option<Untold>) -> Option<String> {
    let done = match kind {
        Kind::Create => "The group is created",
        Kind::Change => "The group is changed",
        Kind::Leave => "You have left the group",
    };
    if !is_stored {
        let then = match kind {
            Kind::Leave => "After a restart you may have to leave it again",
            _ => "It shows here after the next message in it",
        };
        return Some(format!("{done}, but siggy could not save it. {then}"));
    }
    let who = match untold {
        Some(Untold {
            members: 0,
            devices: false,
        }) => return None,
        Some(Untold {
            members: 0,
            devices: true,
        }) => "your other devices were not told".to_string(),
        Some(Untold { members: 1, .. }) => "one person was not told".to_string(),
        Some(Untold { members, .. }) => format!("{members} people were not told"),
        None => "maybe not everybody was told".to_string(),
    };
    let then = match kind {
        Kind::Leave => "You may still show as a member there for a while",
        _ => "The next message in it will do that",
    };
    Some(format!("{done}, but {who}. {then}"))
}
