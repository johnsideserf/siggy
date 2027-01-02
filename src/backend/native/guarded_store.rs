//! presage's store, with siggy in charge of who gets a message (#1012).
//!
//! A person's key can change in the middle of a send: libsignal-service
//! fetches a new key when the server says that a device is new or stale, and
//! encrypts again. A check before the send is therefore not enough. But for
//! every single encryption libsignal asks the store whether the key it is
//! about to use is trusted, and this store answers by [`Identities`]' rules.
//! So nothing leaves for a key that a held person's messages may not go to.
//!
//! Receiving is not restricted: what people send arrives with any key.
//!
//! siggy also decides which messages presage keeps ([`copies`]).
//!
//! Everything else goes straight to presage's own store. **When presage is
//! updated:** a method that `SqliteStore` or its protocol store newly
//! overrides although the trait has a default for it must be added here, or
//! the default is used without a word.

use std::collections::HashMap;
use std::future::Future;
use std::ops::{Deref, DerefMut, RangeBounds};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use presage::AvatarBytes;
use presage::libsignal_service::Profile;
use presage::libsignal_service::libsignal_account_keys::AccountEntropyPool;
use presage::libsignal_service::pre_keys::{
    KyberPreKeyStoreExt, PreKeysStore, SignedPreKeyStoreExt,
};
use presage::libsignal_service::prelude::{Content, MasterKey, ProfileKey, Uuid};
use presage::libsignal_service::protocol::{
    Aci, DeviceId, Direction, IdentityChange, IdentityKey, IdentityKeyPair, IdentityKeyStore,
    KyberPreKeyId, KyberPreKeyRecord, KyberPreKeyStore, PreKeyId, PreKeyRecord, PreKeyStore,
    ProtocolAddress, ProtocolStore, PublicKey, SenderCertificate, SenderKeyRecord, SenderKeyStore,
    ServiceId, SessionRecord, SessionStore, SignalProtocolError, SignedPreKeyId,
    SignedPreKeyRecord, SignedPreKeyStore,
};
use presage::libsignal_service::session_store::SessionStoreExt;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::manager::{Manager, Registered, RegistrationData};
use presage::model::contacts::Contact;
use presage::model::groups::Group;
use presage::model::identity::OnNewIdentity;
use presage::model::settings::Settings;
use presage::model::stories::Story;
use presage::store::{
    ContentsStore, MessagesQueryParams, SessionLock, StateStore, StickerPack, Store, StoriesStore,
    Thread,
};
use presage_store_sqlite::{SqliteConnectOptions, SqliteStore, SqliteStoreError};

use super::copies;
use super::identities::Identities;

/// presage's manager on this store.
pub(super) type Engine = Manager<GuardedStore, Registered>;

/// presage's own protocol store.
type Protocol = <SqliteStore as Store>::AciStore;
type Stored<T> = Result<T, SqliteStoreError>;
type Answer<'a, T> = Pin<Box<dyn Future<Output = Result<T, SignalProtocolError>> + 'a>>;

/// What the store is opened for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    /// Messages of the user's: held people get none.
    Sending,
    /// The receive loop. What it sends itself are receipts and requests to
    /// send a message again. They have timestamps in them, nothing else.
    Receiving,
}

#[derive(Clone)]
pub(super) struct GuardedStore {
    inner: SqliteStore,
    identities: Arc<Identities>,
    /// Our own account, once linked.
    own: Option<Uuid>,
    r#use: Use,
}

impl GuardedStore {
    pub(super) async fn open(
        path: &str,
        identities: Arc<Identities>,
        r#use: Use,
    ) -> Result<Self, SqliteStoreError> {
        let options: SqliteConnectOptions = path.parse()?;
        let options = options
            .create_if_missing(true)
            .foreign_keys(true)
            // As in siggy.db: what is deleted doesn't stay in the file.
            .pragma("secure_delete", "ON");
        // People's messages have to arrive with a new key too.
        let inner = SqliteStore::open_with_options(options, OnNewIdentity::Trust).await?;
        let registration = inner.load_registration_data().await?;
        Ok(Self {
            own: registration.map(|data| data.service_ids.aci),
            inner,
            identities,
            r#use,
        })
    }

    pub(super) fn identities(&self) -> &Arc<Identities> {
        &self.identities
    }
}

/// For everything that only reads.
impl Deref for GuardedStore {
    type Target = SqliteStore;

    fn deref(&self) -> &SqliteStore {
        &self.inner
    }
}

impl DerefMut for GuardedStore {
    fn deref_mut(&mut self) -> &mut SqliteStore {
        &mut self.inner
    }
}

/// What one send may do, and what came of it: whether each person's key was
/// let through the last time it was asked for.
#[derive(Default)]
pub(super) struct Sending {
    /// It has no content that a held person must not get.
    pub(super) harmless: bool,
    people: Mutex<HashMap<Uuid, bool>>,
}

tokio::task_local! {
    static SENDING: Arc<Sending>;
}

impl Sending {
    pub(super) fn harmless() -> Self {
        Self {
            harmless: true,
            ..Default::default()
        }
    }

    /// Run `send` as this one.
    pub(super) async fn run<F: Future>(self: &Arc<Self>, send: F) -> F::Output {
        SENDING.scope(self.clone(), send).await
    }

    /// Who didn't get it because of their key.
    pub(super) fn refused(&self) -> Vec<Uuid> {
        let people = self.people.lock().unwrap_or_else(PoisonError::into_inner);
        let refused = people.iter().filter(|(_, allowed)| !**allowed);
        refused.map(|(aci, _)| *aci).collect()
    }

    fn note(&self, aci: Uuid, allowed: bool) {
        let mut people = self.people.lock().unwrap_or_else(PoisonError::into_inner);
        people.insert(aci, allowed);
    }

    /// Whether it went to nobody, because of their keys. Then our own devices
    /// must not show it as sent.
    fn is_held(&self) -> bool {
        let people = self.people.lock().unwrap_or_else(PoisonError::into_inner);
        !people.is_empty() && people.values().all(|allowed| !allowed)
    }
}

/// The send that this is part of.
fn sending() -> Option<Arc<Sending>> {
    SENDING.try_with(Arc::clone).ok()
}

impl Store for GuardedStore {
    type Error = SqliteStoreError;
    type AciStore = GuardedProtocolStore;
    type PniStore = <SqliteStore as Store>::PniStore;

    async fn clear(&mut self) -> Stored<()> {
        self.inner.clear().await
    }

    fn aci_protocol_store(&self) -> GuardedProtocolStore {
        GuardedProtocolStore {
            inner: self.inner.aci_protocol_store(),
            store: self.clone(),
        }
    }

    fn pni_protocol_store(&self) -> Self::PniStore {
        self.inner.pni_protocol_store()
    }

    /// One for the whole store file: the engine that sends and the one that
    /// receives have a store each, but the same sessions.
    fn session_lock(&self) -> SessionLock {
        self.inner.session_lock()
    }

    async fn close(&self) -> Stored<()> {
        self.inner.close().await
    }
}

impl StateStore for GuardedStore {
    type StateStoreError = SqliteStoreError;

    async fn load_registration_data(&self) -> Stored<Option<RegistrationData>> {
        self.inner.load_registration_data().await
    }
    async fn set_aci_identity_key_pair(&self, key_pair: IdentityKeyPair) -> Stored<()> {
        self.inner.set_aci_identity_key_pair(key_pair).await
    }
    async fn set_pni_identity_key_pair(&self, key_pair: IdentityKeyPair) -> Stored<()> {
        self.inner.set_pni_identity_key_pair(key_pair).await
    }
    async fn save_registration_data(&mut self, state: &RegistrationData) -> Stored<()> {
        self.inner.save_registration_data(state).await
    }
    async fn sender_certificate(&self) -> Stored<Option<SenderCertificate>> {
        self.inner.sender_certificate().await
    }
    async fn save_sender_certificate(&self, certificate: &SenderCertificate) -> Stored<()> {
        self.inner.save_sender_certificate(certificate).await
    }
    async fn load_settings(&self) -> Stored<Option<Settings>> {
        self.inner.load_settings().await
    }
    async fn save_settings(&mut self, settings: &Settings) -> Stored<()> {
        self.inner.save_settings(settings).await
    }
    async fn is_registered(&self) -> bool {
        self.inner.is_registered().await
    }
    async fn clear_registration(&mut self) -> Stored<()> {
        self.inner.clear_registration().await
    }
    async fn fetch_master_key(&self) -> Stored<Option<MasterKey>> {
        self.inner.fetch_master_key().await
    }
    async fn store_master_key(&self, master_key: Option<&MasterKey>) -> Stored<()> {
        self.inner.store_master_key(master_key).await
    }
    async fn fetch_account_entropy_pool(&self) -> Stored<Option<AccountEntropyPool>> {
        self.inner.fetch_account_entropy_pool().await
    }
    async fn store_account_entropy_pool(&self, aep: Option<&AccountEntropyPool>) -> Stored<()> {
        self.inner.store_account_entropy_pool(aep).await
    }
}

impl ContentsStore for GuardedStore {
    type ContentsStoreError = SqliteStoreError;
    type ContactsIter = <SqliteStore as ContentsStore>::ContactsIter;
    type GroupsIter = <SqliteStore as ContentsStore>::GroupsIter;
    type MessagesIter = <SqliteStore as ContentsStore>::MessagesIter;
    type StickerPacksIter = <SqliteStore as ContentsStore>::StickerPacksIter;

    async fn clear_profiles(&mut self) -> Stored<()> {
        self.inner.clear_profiles().await
    }
    async fn clear_contents(&mut self) -> Stored<()> {
        self.inner.clear_contents().await
    }
    async fn clear_messages(&mut self) -> Stored<()> {
        self.inner.clear_messages().await
    }
    async fn clear_thread(&mut self, thread: &Thread) -> Stored<()> {
        self.inner.clear_thread(thread).await
    }
    /// Not to the chat that presage names: see [`copies`].
    async fn save_message(&self, _: &Thread, message: Content) -> Stored<()> {
        copies::save(&self.inner, self.r#use, message).await
    }
    async fn delete_message(&mut self, thread: &Thread, timestamp: u64) -> Stored<bool> {
        self.inner.delete_message(thread, timestamp).await
    }
    /// presage looks for a message only to delete it, here and below. siggy
    /// deletes copies itself, once it knows that the message may be deleted.
    async fn message(&self, _: &Thread, _: u64) -> Stored<Option<Content>> {
        Ok(None)
    }
    async fn thread_for_sender_and_timestamp(
        &self,
        _: &ServiceId,
        _: u64,
    ) -> Stored<Option<Thread>> {
        Ok(None)
    }
    async fn messages<R: RangeBounds<u64>, P: Into<MessagesQueryParams<R>>>(
        &self,
        thread: &Thread,
        params: P,
    ) -> Stored<Self::MessagesIter> {
        self.inner.messages(thread, params).await
    }
    async fn expire_timer(&self, thread: &Thread) -> Stored<Option<(u32, u32)>> {
        self.inner.expire_timer(thread).await
    }
    async fn update_expire_timer(
        &mut self,
        thread: &Thread,
        timer: u32,
        version: u32,
    ) -> Stored<()> {
        self.inner.update_expire_timer(thread, timer, version).await
    }
    async fn clear_contacts(&mut self) -> Stored<()> {
        self.inner.clear_contacts().await
    }
    async fn save_contact(&mut self, contact: &Contact) -> Stored<()> {
        self.inner.save_contact(contact).await
    }
    async fn contacts(&self) -> Stored<Self::ContactsIter> {
        self.inner.contacts().await
    }
    async fn contact_by_id(&self, id: &ServiceId) -> Stored<Option<Contact>> {
        self.inner.contact_by_id(id).await
    }
    async fn clear_groups(&mut self) -> Stored<()> {
        self.inner.clear_groups().await
    }
    async fn save_group(
        &self,
        master_key: GroupMasterKeyBytes,
        group: impl Into<Group>,
    ) -> Stored<()> {
        self.inner.save_group(master_key, group).await
    }
    async fn groups(&self) -> Stored<Self::GroupsIter> {
        self.inner.groups().await
    }
    async fn group(&self, master_key: GroupMasterKeyBytes) -> Stored<Option<Group>> {
        self.inner.group(master_key).await
    }
    async fn mark_group_left(&self, master_key: GroupMasterKeyBytes) -> Stored<()> {
        self.inner.mark_group_left(master_key).await
    }
    async fn is_group_left(&self, master_key: GroupMasterKeyBytes) -> Stored<bool> {
        self.inner.is_group_left(master_key).await
    }
    async fn set_blocked(&mut self, thread: &Thread, blocked: bool) -> Stored<()> {
        self.inner.set_blocked(thread, blocked).await
    }
    async fn is_blocked(&self, thread: &Thread) -> Stored<bool> {
        self.inner.is_blocked(thread).await
    }
    async fn blocked(&self) -> Stored<Vec<Thread>> {
        self.inner.blocked().await
    }
    async fn save_group_avatar(
        &self,
        master_key: GroupMasterKeyBytes,
        path: &str,
        avatar: &AvatarBytes,
    ) -> Stored<()> {
        self.inner.save_group_avatar(master_key, path, avatar).await
    }
    async fn group_avatar(
        &self,
        master_key: GroupMasterKeyBytes,
        path: &str,
    ) -> Stored<Option<AvatarBytes>> {
        self.inner.group_avatar(master_key, path).await
    }
    async fn upsert_profile_key(&mut self, uuid: &Uuid, key: ProfileKey) -> Stored<bool> {
        self.inner.upsert_profile_key(uuid, key).await
    }
    async fn profile_key(&self, service_id: &ServiceId) -> Stored<Option<ProfileKey>> {
        self.inner.profile_key(service_id).await
    }
    async fn save_profile(
        &mut self,
        uuid: Uuid,
        key: ProfileKey,
        profile: Profile,
        fetched_at: DateTime<Utc>,
    ) -> Stored<()> {
        let saved = self.inner.save_profile(uuid, key, profile, fetched_at);
        saved.await
    }
    async fn profile(&self, uuid: Uuid, key: ProfileKey) -> Stored<Option<Profile>> {
        self.inner.profile(uuid, key).await
    }
    async fn profile_fetched_at(
        &self,
        uuid: Uuid,
        key: ProfileKey,
    ) -> Stored<Option<DateTime<Utc>>> {
        self.inner.profile_fetched_at(uuid, key).await
    }
    async fn save_profile_avatar(
        &mut self,
        uuid: Uuid,
        key: ProfileKey,
        path: &str,
        avatar: &AvatarBytes,
    ) -> Stored<()> {
        let saved = self.inner.save_profile_avatar(uuid, key, path, avatar);
        saved.await
    }
    async fn profile_avatar(
        &self,
        uuid: Uuid,
        key: ProfileKey,
        path: &str,
    ) -> Stored<Option<AvatarBytes>> {
        self.inner.profile_avatar(uuid, key, path).await
    }
    async fn add_sticker_pack(&mut self, pack: &StickerPack) -> Stored<()> {
        self.inner.add_sticker_pack(pack).await
    }
    async fn sticker_pack(&self, id: &[u8]) -> Stored<Option<StickerPack>> {
        self.inner.sticker_pack(id).await
    }
    async fn has_sticker_pack(&self, id: &[u8]) -> Stored<bool> {
        self.inner.has_sticker_pack(id).await
    }
    async fn sticker_pack_ids(&self) -> Stored<Vec<Vec<u8>>> {
        self.inner.sticker_pack_ids().await
    }
    async fn remove_sticker_pack(&mut self, id: &[u8]) -> Stored<bool> {
        self.inner.remove_sticker_pack(id).await
    }
    async fn sticker_packs(&self) -> Stored<Self::StickerPacksIter> {
        self.inner.sticker_packs().await
    }
}

impl StoriesStore for GuardedStore {
    async fn save_story(&mut self, story: &Story) -> Stored<()> {
        self.inner.save_story(story).await
    }
    async fn story(&self, sender: &Aci, timestamp: u64) -> Stored<Option<Story>> {
        self.inner.story(sender, timestamp).await
    }
    async fn stories(&self) -> Stored<Vec<Story>> {
        self.inner.stories().await
    }
    async fn mark_story_viewed(&mut self, sender: &Aci, timestamp: u64) -> Stored<bool> {
        self.inner.mark_story_viewed(sender, timestamp).await
    }
    async fn delete_story(&mut self, sender: &Aci, timestamp: u64) -> Stored<bool> {
        self.inner.delete_story(sender, timestamp).await
    }
    async fn delete_stories_before(&mut self, timestamp: u64) -> Stored<u64> {
        self.inner.delete_stories_before(timestamp).await
    }
    async fn clear_stories(&mut self) -> Stored<()> {
        self.inner.clear_stories().await
    }
    async fn set_stories_hidden(&mut self, thread: &Thread, hidden: bool) -> Stored<()> {
        self.inner.set_stories_hidden(thread, hidden).await
    }
    async fn are_stories_hidden(&self, thread: &Thread) -> Stored<bool> {
        self.inner.are_stories_hidden(thread).await
    }
}

/// The store of keys and connections, for our account's ACI.
#[derive(Clone)]
pub(super) struct GuardedProtocolStore {
    inner: Protocol,
    store: GuardedStore,
}

/// Methods that go straight to presage's store. The traits are made with
/// `async_trait`, which siggy doesn't depend on, so this writes out what it
/// makes of an `async fn`.
macro_rules! forward {
    ($(ref $name:ident $(<$($lt:lifetime),*>)? ($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {$(
        fn $name<'a, $($($lt,)*)? 'async_trait>(&'a self $(, $arg: $ty)*) -> Answer<'async_trait, $ret>
        where 'a: 'async_trait, $($($lt: 'async_trait,)*)? Self: 'async_trait
        {
            self.inner.$name($($arg),*)
        }
    )*};
    ($(mut $name:ident $(<$($lt:lifetime),*>)? ($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {$(
        fn $name<'a, $($($lt,)*)? 'async_trait>(&'a mut self $(, $arg: $ty)*) -> Answer<'async_trait, $ret>
        where 'a: 'async_trait, $($($lt: 'async_trait,)*)? Self: 'async_trait
        {
            self.inner.$name($($arg),*)
        }
    )*};
}

impl GuardedProtocolStore {
    /// Whose address it is, if it is somebody else's ACI. The identity of a
    /// phone number (PNI) has a key of its own, which nobody can verify.
    fn person(&self, address: &ProtocolAddress) -> Option<Uuid> {
        match ServiceId::parse_from_service_id_string(address.name())? {
            ServiceId::Aci(aci) => Some(Uuid::from(aci)).filter(|aci| self.store.own != Some(*aci)),
            ServiceId::Pni(_) => None,
        }
    }

    /// Whether the user's messages may be encrypted for this key.
    async fn lets_through(
        &self,
        address: &ProtocolAddress,
        key: &IdentityKey,
    ) -> Result<bool, SignalProtocolError> {
        let sending = sending();
        let harmless = sending.as_ref().is_some_and(|sending| sending.harmless);
        if self.store.r#use == Use::Receiving || harmless {
            return Ok(true);
        }
        let Some(aci) = self.person(address) else {
            return Ok(!sending.is_some_and(|sending| sending.is_held()));
        };
        let identities = &self.store.identities;
        let allowed = identities.may_send(&self.store.inner, aci, key).await;
        if let Some(sending) = sending {
            sending.note(aci, allowed);
        }
        if !allowed {
            // Their key now, so /verify has to show it.
            let mut this = self.clone();
            this.replace(aci, address, key).await?;
        }
        Ok(allowed)
    }

    /// Store a person's key, and note if it is another one.
    async fn replace(
        &mut self,
        aci: Uuid,
        address: &ProtocolAddress,
        key: &IdentityKey,
    ) -> Result<IdentityChange, SignalProtocolError> {
        let before = self.inner.get_identity(address).await?;
        let change = self.inner.save_identity(address, key).await?;
        let identities = &self.store.identities;
        identities.observe(aci, before.as_ref(), key);
        Ok(change)
    }

    /// The key that the connection with this device was made with.
    async fn connection_key(
        &self,
        address: &ProtocolAddress,
    ) -> Result<Option<IdentityKey>, SignalProtocolError> {
        let Some(session) = self.inner.load_session(address).await? else {
            return Ok(None);
        };
        match session.remote_identity_key_bytes() {
            Ok(Some(key)) => Ok(Some(IdentityKey::decode(&key)?)),
            // Only ended ones.
            Ok(None) | Err(SignalProtocolError::SessionNotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Whether messages may go over the connection with this device. With a
    /// key that isn't allowed it counts as none, and libsignal-service makes
    /// a new one with the key that they have now.
    async fn is_usable(&self, address: &ProtocolAddress) -> Result<bool, SignalProtocolError> {
        let harmless = sending().is_some_and(|sending| sending.harmless);
        if self.store.r#use == Use::Receiving || harmless {
            return Ok(true);
        }
        let Some(aci) = self.person(address) else {
            return Ok(true);
        };
        Ok(match self.connection_key(address).await? {
            Some(key) => {
                let identities = &self.store.identities;
                identities.may_send(&self.store.inner, aci, &key).await
            }
            None => true,
        })
    }
}

impl ProtocolStore for GuardedProtocolStore {}

impl IdentityKeyStore for GuardedProtocolStore {
    fn is_trusted_identity<'a, 'b, 'c, 'async_trait>(
        &'a self,
        address: &'b ProtocolAddress,
        identity: &'c IdentityKey,
        direction: Direction,
    ) -> Answer<'async_trait, bool>
    where
        'a: 'async_trait,
        'b: 'async_trait,
        'c: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            match direction {
                Direction::Sending if !self.lets_through(address, identity).await? => Ok(false),
                _ => {
                    let inner = &self.inner;
                    inner
                        .is_trusted_identity(address, identity, direction)
                        .await
                }
            }
        })
    }

    fn save_identity<'a, 'b, 'c, 'async_trait>(
        &'a mut self,
        address: &'b ProtocolAddress,
        identity: &'c IdentityKey,
    ) -> Answer<'async_trait, IdentityChange>
    where
        'a: 'async_trait,
        'b: 'async_trait,
        'c: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let Some(aci) = self.person(address) else {
                return self.inner.save_identity(address, identity).await;
            };
            // A device of theirs that is gone can still have a connection
            // with the key from before. Using it doesn't bring that back.
            if self.store.identities.is_former(aci, identity)
                && self.connection_key(address).await?.as_ref() == Some(identity)
            {
                return Ok(IdentityChange::NewOrUnchanged);
            }
            self.replace(aci, address, identity).await
        })
    }

    forward! {
        ref get_identity_key_pair() -> IdentityKeyPair;
        ref get_local_registration_id() -> u32;
        ref get_identity<'b>(address: &'b ProtocolAddress) -> Option<IdentityKey>;
    }
    forward! {
        mut record_received_identity<'b, 'c>(address: &'b ProtocolAddress, identity: &'c IdentityKey) -> ();
    }
}

impl SessionStore for GuardedProtocolStore {
    fn load_session<'a, 'b, 'async_trait>(
        &'a self,
        address: &'b ProtocolAddress,
    ) -> Answer<'async_trait, Option<SessionRecord>>
    where
        'a: 'async_trait,
        'b: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            match self.is_usable(address).await? {
                true => self.inner.load_session(address).await,
                false => Ok(None),
            }
        })
    }

    forward! {
        mut store_session<'b, 'c>(address: &'b ProtocolAddress, record: &'c SessionRecord) -> ();
    }
}

impl SessionStoreExt for GuardedProtocolStore {
    fn get_sub_device_sessions<'a, 'b, 'async_trait>(
        &'a self,
        name: &'b ServiceId,
    ) -> Answer<'async_trait, Vec<DeviceId>>
    where
        'a: 'async_trait,
        'b: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let mut usable = Vec::new();
            for device in self.inner.get_sub_device_sessions(name).await? {
                if self.is_usable(&name.to_protocol_address(device)).await? {
                    usable.push(device);
                }
            }
            Ok(usable)
        })
    }

    forward! {
        ref delete_session<'b>(address: &'b ProtocolAddress) -> ();
        ref delete_all_sessions<'b>(name: &'b ServiceId) -> usize;
    }
}

impl PreKeyStore for GuardedProtocolStore {
    forward! {
        ref get_pre_key(id: PreKeyId) -> PreKeyRecord;
    }
    forward! {
        mut save_pre_key<'b>(id: PreKeyId, record: &'b PreKeyRecord) -> ();
        mut remove_pre_key(id: PreKeyId) -> ();
    }
}

impl PreKeysStore for GuardedProtocolStore {
    forward! {
        ref last_pre_key_id() -> u32;
        ref last_signed_pre_key_id() -> u32;
        ref last_pq_pre_key_id() -> u32;
        ref active_signed_prekey_id() -> Option<SignedPreKeyId>;
        ref active_last_resort_kyber_prekey_id() -> Option<KyberPreKeyId>;
        ref last_prekey_rotation() -> Option<DateTime<Utc>>;
    }
    forward! {
        mut set_last_pre_key_id(id: u32) -> ();
        mut set_last_signed_pre_key_id(id: u32) -> ();
        mut set_last_pq_pre_key_id(id: u32) -> ();
        mut set_active_signed_prekey_id(id: SignedPreKeyId) -> ();
        mut set_active_last_resort_kyber_prekey_id(id: KyberPreKeyId) -> ();
        mut set_last_prekey_rotation(at: DateTime<Utc>) -> ();
        mut mark_stale_one_time_ec_pre_keys(stale_time: DateTime<Utc>) -> ();
        mut delete_all_stale_one_time_ec_pre_keys(threshold: DateTime<Utc>, keep: usize) -> ();
        mut store_one_time_pre_key_bundle<'b, 'c>(keys: &'b [PreKeyRecord], pq_keys: &'c [KyberPreKeyRecord]) -> ();
    }
}

impl SignedPreKeyStore for GuardedProtocolStore {
    forward! {
        ref get_signed_pre_key(id: SignedPreKeyId) -> SignedPreKeyRecord;
    }
    forward! {
        mut save_signed_pre_key<'b>(id: SignedPreKeyId, record: &'b SignedPreKeyRecord) -> ();
    }
}

impl SignedPreKeyStoreExt for GuardedProtocolStore {
    forward! {
        ref load_signed_pre_keys() -> Vec<SignedPreKeyRecord>;
    }
    forward! {
        mut remove_signed_pre_key(id: SignedPreKeyId) -> ();
    }
}

impl KyberPreKeyStore for GuardedProtocolStore {
    forward! {
        ref get_kyber_pre_key(id: KyberPreKeyId) -> KyberPreKeyRecord;
    }
    forward! {
        mut save_kyber_pre_key<'b>(id: KyberPreKeyId, record: &'b KyberPreKeyRecord) -> ();
        mut mark_kyber_pre_key_used<'b>(id: KyberPreKeyId, ec_id: SignedPreKeyId, base_key: &'b PublicKey) -> ();
    }
}

impl KyberPreKeyStoreExt for GuardedProtocolStore {
    forward! {
        ref load_last_resort_kyber_pre_keys() -> Vec<KyberPreKeyRecord>;
    }
    forward! {
        mut store_last_resort_kyber_pre_key<'b>(id: KyberPreKeyId, record: &'b KyberPreKeyRecord) -> ();
        mut remove_kyber_pre_key(id: KyberPreKeyId) -> ();
        mut mark_stale_one_time_kyber_pre_keys(stale_time: DateTime<Utc>) -> ();
        mut delete_all_stale_one_time_kyber_pre_keys(threshold: DateTime<Utc>, keep: usize) -> ();
    }
}

impl SenderKeyStore for GuardedProtocolStore {
    forward! {
        mut store_sender_key<'b, 'c>(sender: &'b ProtocolAddress, id: Uuid, record: &'c SenderKeyRecord) -> ();
        mut load_sender_key<'b>(sender: &'b ProtocolAddress, id: Uuid) -> Option<SenderKeyRecord>;
    }
}

/// Opened for [`Use::Sending`] or [`Use::Receiving`], as a registered engine.
pub(super) async fn open_engine(
    store_file: &Path,
    identities: Arc<Identities>,
    r#use: Use,
) -> anyhow::Result<Engine> {
    let path = store_file
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("native store path is not valid UTF-8"))?;
    let store = GuardedStore::open(path, identities, r#use).await?;
    Ok(Manager::load_registered(store).await?)
}
