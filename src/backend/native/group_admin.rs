//! Creating and changing groups (#999).
//!
//! presage plans each change on the group as the server has it then, and
//! knows whether the server took it. Only after that is the request answered,
//! and then the other members and our own devices are told. If that fails, the
//! group is changed all the same, and siggy says both.
//!
//! Our phone learns of a new group from that message alone. It is also in the
//! storage service for Signal's own apps, which presage can't write to.

use std::rc::Rc;
use std::time::Duration;

use presage::libsignal_service::prelude::phonenumber::Mode;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::manager::{GroupEdit, Untold};
use presage_store_sqlite::SqliteStore;
use tokio::sync::{Mutex, mpsc};

use super::guarded_store::Engine;
use super::send::{SilentAction, emit, finish_action, resolve_group, wire, without_ids};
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
        let is_new = matches!(change, GroupChange::Create { .. });
        let update = {
            let _turn = turn.lock().await;
            // In a task of its own, so that a panic is answered as well.
            let made = tokio::task::spawn_local(make(manager.clone(), change)).await;
            let made = made.unwrap_or_else(|_| Err("something went wrong in siggy".to_string()));
            if let Err(why) = &made {
                debug_log::logf(format_args!("native group change: not made: {why}"));
            } else {
                // Before the answer, so that a new group is there with it.
                let ids = &manager.registration_data().service_ids;
                let number = &manager.registration_data().phone_number;
                let number = number.format().mode(Mode::E164).to_string();
                let (store, aci) = (SqliteStore::clone(manager.store()), ids.aci.to_string());
                supervisor::reload_directory(&store, &aci, &number, &event_tx).await;
            }
            let (update, error) = match made {
                Ok(update) => (update, None),
                Err(why) => (None, Some(why)),
            };
            finish_action(&event_tx, &token, error);
            update
        };
        if let Some(update) = update {
            let is_stored = wire::is_stored(&update);
            let tell = wire::announce(manager, update);
            let untold = tokio::time::timeout(TELL_TIMEOUT, tell).await.ok();
            if let Some(text) = caveat(is_new, is_stored, untold) {
                debug_log::logf(format_args!("native group change: {text}"));
                emit(&event_tx, SignalEvent::Notice(text));
            }
        }
        drop(on_its_way);
    });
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
    };
    let group: Option<(GroupMasterKeyBytes, u32)> = resolve_group(&manager, &group_id).await;
    let (master_key, _) = group.ok_or("siggy doesn't know this group")?;
    let changed = wire::change_group(manager, master_key, edit).await;
    changed.map_err(|why| without_ids(&why))
}

/// What did not work after the server took a change. `untold`: `None` if it
/// took too long to know.
fn caveat(is_new: bool, is_stored: bool, untold: Option<Untold>) -> Option<String> {
    let done = if is_new {
        "The group is created"
    } else {
        "The group is changed"
    };
    if !is_stored {
        return Some(format!(
            "{done}, but siggy could not save it. It shows here after the next message in it"
        ));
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
    Some(format!(
        "{done}, but {who}. The next message in it will do that"
    ))
}
