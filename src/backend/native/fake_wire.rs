//! What test builds have in place of Signal (#1012): nothing here opens a
//! connection.
//!
//! It takes the steps that libsignal-service takes for one message
//! (`sender.rs`, `try_send_message` and `create_encrypted_messages`), and asks
//! the store in the order libsignal does (`session.rs`,
//! `process_prekey_bundle`; `session_management.rs`, `message_encrypt`). Only
//! the encryption itself is missing: what counts is which key the store lets
//! a message go to.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use presage::libsignal_service::content::{Content, ContentBody, Metadata, ServiceError};
use presage::libsignal_service::groups_v2::Role;
use presage::libsignal_service::prelude::Timer;
use presage::libsignal_service::prelude::{MessageSenderError, Uuid};
use presage::libsignal_service::proto::AttachmentPointer;
use presage::libsignal_service::protocol::{
    Aci, Direction, IdentityKey, IdentityKeyStore as _, ServiceId, SessionStore as _,
    SignalProtocolError,
};
use presage::libsignal_service::sender::AttachmentSpec;
use presage::libsignal_service::session_store::SessionStoreExt as _;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::manager::{GroupChangeError, GroupEdit, Untold};
use presage::model::groups::{Group, Member};
use presage::store::{ContentsStore as _, Store as _, Thread};
use presage_store_sqlite::SqliteStoreError;

use super::delivery::{Results, SendError};
use super::guarded_store::Engine;
use super::identity_tests::session_with;

/// The server, and what reached people. One per thread, as tests and engines
/// are.
#[derive(Default)]
pub(super) struct Server {
    /// Each person's devices and the key they have now. Without an entry a
    /// person has one device, with the key that presage knows.
    pub(super) devices: HashMap<Uuid, (IdentityKey, Vec<u8>)>,
    /// Whoever can't be reached.
    pub(super) offline: BTreeSet<Uuid>,
    /// Runs once, when the first message to somebody else is encrypted.
    pub(super) meanwhile: Option<Box<dyn FnOnce()>>,
    /// Each message that arrived: to whom, with which key, and what.
    pub(super) arrived: Vec<(Uuid, IdentityKey, ContentBody)>,
    pub(super) uploads: usize,
    /// How often a new key was fetched.
    pub(super) fetches: usize,
    pub(super) groups: Groups,
    /// What the server does with each file it is asked for, by CDN key.
    pub(super) files: HashMap<String, File>,
    /// The files it was asked for, in order.
    pub(super) asked: Vec<String>,
}

/// The group server (#999), and who is told of its groups.
#[derive(Default)]
pub(super) struct Groups {
    /// Why it refuses the next change.
    pub(super) refuses: Option<&'static str>,
    pub(super) breaks: bool,
    /// How long the first answer takes.
    pub(super) slow_start: std::time::Duration,
    /// The group is that way already.
    pub(super) has_it: bool,
    /// We are not in the group any more, which our store doesn't know.
    pub(super) out: bool,
    /// Our store doesn't take the group.
    pub(super) unsaved: bool,
    pub(super) untold: Untold,
    /// What it was asked and who was told, in order.
    pub(super) log: Vec<String>,
}

/// The one created group's master key.
pub(super) const NEW_GROUP: GroupMasterKeyBytes = [8; 32];

pub(super) struct GroupUpdate {
    is_stored: bool,
}

pub(super) fn is_stored(update: &GroupUpdate) -> bool {
    update.is_stored
}

/// What the group server says to one request.
async fn ask(request: String) -> Result<(), String> {
    let delay = server(|s| {
        s.groups.log.push(request);
        std::mem::take(&mut s.groups.slow_start)
    });
    tokio::time::sleep(delay).await;
    assert!(!server(|s| s.groups.breaks), "a bug");
    match server(|s| s.groups.refuses) {
        Some(why) => Err(why.to_string()),
        None => Ok(()),
    }
}

async fn save_group(manager: &Engine, key: GroupMasterKeyBytes, group: Group) -> GroupUpdate {
    let is_stored = !server(|s| s.groups.unsaved);
    if is_stored {
        manager.store().save_group(key, group).await.unwrap();
    }
    GroupUpdate { is_stored }
}

pub(super) async fn create_group(manager: Engine, name: String) -> Result<GroupUpdate, String> {
    ask(format!("create {name}")).await?;
    let us = Member {
        aci: manager.registration_data().service_ids.aci(),
        role: Role::Administrator,
        profile_key: manager.profile_key(),
        joined_at_revision: 0,
        label: None,
        label_emoji: None,
    };
    let group = Group {
        title: name,
        avatar: String::new(),
        disappearing_messages_timer: None,
        access_control: None,
        revision: 0,
        members: vec![us],
        pending_members: vec![],
        requesting_members: vec![],
        invite_link_password: vec![],
        description: None,
    };
    Ok(save_group(&manager, NEW_GROUP, group).await)
}

pub(super) async fn change_group(
    manager: Engine,
    key: GroupMasterKeyBytes,
    edit: GroupEdit,
) -> Result<Option<GroupUpdate>, String> {
    ask(match &edit {
        GroupEdit::Title(name) => format!("rename {name}"),
        GroupEdit::Timer(seconds) => format!("timer {seconds}"),
        GroupEdit::Leave => "leave".to_string(),
    })
    .await?;
    if server(|s| s.groups.out) {
        manager.store().mark_group_left(key).await.unwrap();
        return match edit {
            GroupEdit::Leave => Ok(None),
            _ => Err(GroupChangeError::NotMember.to_string()),
        };
    }
    if server(|s| s.groups.has_it) {
        return Ok(None);
    }
    let mut group = manager.store().group(key).await.unwrap().expect("a group");
    group.revision += 1;
    match edit {
        GroupEdit::Title(name) => group.title = name,
        GroupEdit::Timer(duration) => group.disappearing_messages_timer = Some(Timer { duration }),
        GroupEdit::Leave => {
            let is_stored = !server(|s| s.groups.unsaved);
            if is_stored {
                manager.store().mark_group_left(key).await.unwrap();
            }
            return Ok(Some(GroupUpdate { is_stored }));
        }
    }
    Ok(Some(save_group(&manager, key, group).await))
}

pub(super) async fn announce(_manager: Engine, _update: GroupUpdate) -> Untold {
    server(|s| {
        s.groups.log.push("tell".to_string());
        s.groups.untold
    })
}

/// An answer to a download.
pub(super) enum File {
    Bytes(Vec<u8>),
    /// It takes longer than the test.
    Loading,
    Offline,
    /// An HTTP status.
    Status(u16),
    BadDigest,
}

thread_local! {
    pub(super) static SERVER: RefCell<Server> = RefCell::default();
}

pub(super) fn server<T>(look: impl FnOnce(&mut Server) -> T) -> T {
    SERVER.with_borrow_mut(look)
}

fn untrusted(id: ServiceId, device: u8) -> MessageSenderError {
    let address = id.to_protocol_address(device.try_into().unwrap());
    SignalProtocolError::UntrustedIdentity(address).into()
}

/// `process_prekey_bundle`
async fn connect(
    manager: &Engine,
    id: ServiceId,
    device: u8,
    key: &IdentityKey,
) -> Result<(), MessageSenderError> {
    server(|s| s.fetches += 1);
    let mut store = manager.store().aci_protocol_store();
    let address = id.to_protocol_address(device.try_into().unwrap());
    let sending = Direction::Sending;
    if !store.is_trusted_identity(&address, key, sending).await? {
        return Err(untrusted(id, device));
    }
    store.save_identity(&address, key).await?;
    store.store_session(&address, &session_with(key)).await?;
    Ok(())
}

/// `create_encrypted_message` and `message_encrypt`: the key it is for.
async fn encrypt(
    manager: &Engine,
    id: ServiceId,
    device: u8,
    current: &IdentityKey,
) -> Result<IdentityKey, MessageSenderError> {
    // As libsignal-service does, so that the receive loop can't change the
    // session in between.
    let lock = manager.store().session_lock();
    let _step = lock.step().await;
    let mut store = manager.store().aci_protocol_store();
    let address = id.to_protocol_address(device.try_into().unwrap());
    if store.load_session(&address).await?.is_none() {
        connect(manager, id, device, current).await?;
    }
    let session = store.load_session(&address).await?.expect("a session");
    let key = session.remote_identity_key_bytes()?.expect("its key");
    let key = IdentityKey::decode(&key)?;
    let sending = Direction::Sending;
    if !store.is_trusted_identity(&address, &key, sending).await? {
        return Err(untrusted(id, device));
    }
    store.save_identity(&address, &key).await?;
    Ok(key)
}

/// `try_send_message`
async fn deliver(
    manager: &Engine,
    id: ServiceId,
    message: &ContentBody,
) -> Result<(), MessageSenderError> {
    let aci = id.raw_uuid();
    let own = manager.registration_data().service_ids.aci;
    let store = manager.store().aci_protocol_store();
    let address = id.to_protocol_address(1u32.try_into().unwrap());
    let known = store.get_identity(&address).await?;
    for _ in 0..4 {
        let mut used = BTreeMap::new();
        let mut devices = store.get_sub_device_sessions(&id).await?;
        devices.push(1u32.try_into().unwrap());
        for device in devices {
            let device = u8::from(device);
            let entry = server(|s| s.devices.get(&aci).cloned());
            let (current, _) = entry
                .or_else(|| known.map(|key| (key, vec![1])))
                .expect("a key of theirs");
            used.insert(device, encrypt(manager, id, device, &current).await?);
            let meanwhile = match aci == own {
                true => None,
                false => server(|s| s.meanwhile.take()),
            };
            if let Some(meanwhile) = meanwhile {
                meanwhile();
                tokio::task::yield_now().await;
            }
        }
        if server(|s| s.offline.contains(&aci)) {
            let reason = "closing";
            return Err(ServiceError::WsClosing { reason }.into());
        }
        let entry = server(|s| s.devices.get(&aci).cloned());
        let (current, real) = entry.unwrap_or_else(|| (used[&1], vec![1]));
        // 409: mismatched devices.
        let extra = used.keys().filter(|d| !real.contains(d)).copied();
        let extra: Vec<u8> = extra.collect();
        let missing: Vec<u8> = real
            .iter()
            .filter(|d| !used.contains_key(d))
            .copied()
            .collect();
        if !extra.is_empty() || !missing.is_empty() {
            for device in extra {
                let address = id.to_protocol_address(device.try_into().unwrap());
                store.delete_service_addr_device_session(&address).await?;
            }
            for device in missing {
                connect(manager, id, device, &current).await?;
            }
            continue;
        }
        // 410: stale devices.
        let stale = used.iter().filter(|(_, key)| **key != current);
        let stale: Vec<u8> = stale.map(|(device, _)| *device).collect();
        if !stale.is_empty() {
            for device in stale {
                let address = id.to_protocol_address(device.try_into().unwrap());
                store.delete_service_addr_device_session(&address).await?;
            }
            continue;
        }
        server(|s| s.arrived.push((aci, current, message.clone())));
        return Ok(());
    }
    Err(MessageSenderError::MaximumRetriesLimitExceeded)
}

/// What our own other devices get of a message.
fn transcript(message: &ContentBody) -> Option<ContentBody> {
    use presage::libsignal_service::proto::{SyncMessage, sync_message};
    let mut sent = sync_message::Sent::default();
    match message {
        ContentBody::DataMessage(m) => sent.message = Some(m.clone()),
        ContentBody::EditMessage(m) => sent.edit_message = Some(m.clone()),
        _ => return None,
    }
    Some(ContentBody::SynchronizeMessage(SyncMessage {
        content: Some(sync_message::Content::Sent(sent)),
        ..Default::default()
    }))
}

/// `send_message`, which puts our profile key on it: our other devices are told
/// whatever the result is.
pub(super) async fn person(
    manager: &mut Engine,
    to: ServiceId,
    mut message: ContentBody,
    timestamp_ms: u64,
) -> Result<(), SendError> {
    if let ContentBody::DataMessage(message) = &mut message {
        let key = manager.profile_key().get_bytes();
        message.profile_key.get_or_insert(key.to_vec());
    }
    let own: ServiceId = Aci::from(manager.registration_data().service_ids.aci).into();
    let ours = transcript(&message);
    if to == own {
        deliver(manager, own, ours.as_ref().unwrap_or(&message)).await?;
    } else {
        let result = deliver(manager, to, &message).await;
        if let Some(ours) = ours {
            // A failure is only logged.
            let _ = deliver(manager, own, &ours).await;
        }
        result?;
    }
    Ok(Box::pin(save(manager, Thread::Contact(to), message, timestamp_ms)).await?)
}

/// presage saves every message that went out.
async fn save(
    manager: &Engine,
    chat: Thread,
    body: ContentBody,
    timestamp_ms: u64,
) -> Result<(), SqliteStoreError> {
    let own: ServiceId = Aci::from(manager.registration_data().service_ids.aci).into();
    let time = chrono::DateTime::from_timestamp_millis(timestamp_ms as i64).unwrap();
    let metadata = Metadata {
        sender: own,
        destination: own,
        sender_device: 2u32.try_into().unwrap(),
        pni_verified: None,
        client_timestamp: time,
        server_timestamp: time,
        needs_receipt: false,
        unidentified_sender: false,
        was_plaintext: false,
        server_guid: None,
    };
    let content = Content { metadata, body };
    manager.store().save_message(&chat, content).await
}

/// `send_message_to_group`, and what presage makes of its results.
pub(super) async fn group(
    manager: &mut Engine,
    to: &GroupMasterKeyBytes,
    message: ContentBody,
    timestamp_ms: u64,
) -> Result<Results<()>, SendError> {
    let own = manager.registration_data().service_ids.aci;
    let group = manager.store().group(*to).await.unwrap().expect("a group");
    let mut results = Vec::new();
    for member in group.members {
        if Uuid::from(member.aci) != own {
            let id = member.aci.into();
            results.push((id, deliver(manager, id, &message).await));
        }
    }
    if let Some(ours) = transcript(&message) {
        let _ = deliver(manager, Aci::from(own).into(), &ours).await;
    }
    if results.iter().all(|(_, result)| result.is_err())
        && let Some(at) = results
            .iter()
            .position(|(_, result)| !matches!(result, Err(MessageSenderError::NotFound { .. })))
    {
        results.swap_remove(at).1?;
    }
    Box::pin(save(manager, Thread::Group(*to), message, timestamp_ms)).await?;
    Ok(results)
}

/// `get_attachment`. A file the test didn't name is gone.
pub(super) async fn download(
    _manager: &Engine,
    ap: &AttachmentPointer,
) -> Result<Vec<u8>, presage::Error<SqliteStoreError>> {
    let key = super::receive::attachment_id(ap);
    let status = server(|s| {
        s.asked.push(key.clone());
        match s.files.get(&key) {
            Some(File::Bytes(bytes)) => Ok(Ok(bytes.clone())),
            Some(File::Loading) => Err(None),
            Some(File::Offline) => Ok(Err(std::io::Error::other("no network").into())),
            Some(File::BadDigest) => Ok(Err(presage::Error::UnexpectedAttachmentChecksum)),
            Some(File::Status(status)) => Err(Some(*status)),
            None => Err(Some(404)),
        }
    });
    match status {
        Ok(answer) => answer,
        Err(Some(status)) => Err(super::attachments::tests::http_error(status).await),
        Err(None) => std::future::pending().await,
    }
}

pub(super) async fn upload(
    _manager: &Engine,
    _file: (AttachmentSpec, Vec<u8>),
) -> Result<AttachmentPointer, String> {
    server(|s| s.uploads += 1);
    Ok(AttachmentPointer::default())
}
