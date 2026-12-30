//! Safety numbers and who counts as verified (#999), against a presage store
//! on disk. Nothing here gets near the network: all of it is in the store.

use std::path::{Path, PathBuf};

use presage::libsignal_service::prelude::Uuid;
use presage::libsignal_service::proto::{Verified, verified::State};
use presage::libsignal_service::protocol::{
    Aci, IdentityKey, IdentityKeyPair, IdentityKeyStore as _, PrivateKey, ServiceId, SessionRecord,
    SessionStore as _,
};
use presage::store::{StateStore as _, Store as _};
use presage_store_sqlite::SqliteStore;

use super::identities::{Identities, fingerprint, safety_number};
use super::profiles::fixtures as fx;
use super::receive_parity_tests::MASTER_KEY;
use super::receive_parity_tests::Who::{self, Alice, Carol, Me};
use crate::signal::types::{IdentityInfo, TrustLevel};
use TrustLevel::{TrustedUnverified, TrustedVerified, Untrusted};

/// The keys and the number of libsignal's own test vector
/// (`rust/protocol/src/fingerprint.rs`, `testVectorsVersion2` in Java).
const VECTOR_A: &str = "0506863bc66d02b40d27b8d49ca7c09e9239236f9d7d25d6fcca5ce13c7064d868";
const VECTOR_B: &str = "05f781b6fb32fed9ba1cf2de978d4d5da28dc34046ae814402b5c0dbd96fda907b";
const VECTOR_NUMBER: &str = "300354477692869396892869876765458257569162576843440918079131";

/// The number of [`Me`] with [`VECTOR_A`] and [`Alice`] with [`VECTOR_B`].
/// Computed outside of libsignal, by a SHA-512 loop that gives
/// [`VECTOR_NUMBER`] for libsignal's vector.
pub(super) const OUR_NUMBER: &str = "796807875036678690408554101127926737056735716212076483909377";

fn key(hex: &str) -> IdentityKey {
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    IdentityKey::decode(&bytes).unwrap()
}

/// Some other key of theirs.
pub(super) fn new_key(n: u8) -> IdentityKey {
    let mut bytes = [n; 33];
    bytes[0] = 5;
    IdentityKey::decode(&bytes).unwrap()
}

fn uuid(who: Who) -> Uuid {
    who.aci().parse().unwrap()
}

fn id(who: Who) -> ServiceId {
    Aci::from(uuid(who)).into()
}

/// The key that presage has for them, as a message or the storage service
/// changes it.
pub(super) async fn set_key(store: &SqliteStore, who: Who, key: &IdentityKey) {
    let address = id(who).to_protocol_address(1u32.try_into().unwrap());
    let mut protocol = store.aci_protocol_store();
    protocol.save_identity(&address, key).await.unwrap();
}

/// A connection with one of their devices that was made with `key`.
async fn set_session(store: &SqliteStore, who: Who, device: u32, theirs: &IdentityKey) {
    fn field(number: u8, bytes: &[u8]) -> Vec<u8> {
        let mut out = vec![number << 3 | 2, bytes.len() as u8];
        out.extend(bytes);
        out
    }
    let session = [
        vec![1 << 3, 4],
        field(2, &key(VECTOR_A).serialize()),
        field(3, &theirs.serialize()),
    ]
    .concat();
    let record = SessionRecord::deserialize(&field(1, &session)).unwrap();
    let address = id(who).to_protocol_address(device.try_into().unwrap());
    let mut protocol = store.aci_protocol_store();
    protocol.store_session(&address, &record).await.unwrap();
}

/// What the phone's contact list says about a key of theirs.
async fn phone_says(store: &mut SqliteStore, who: Who, key: &IdentityKey, state: State) {
    let mut contact = fx::contact(who.aci(), who.number(), "Contact", None);
    contact.verified = Verified {
        destination_aci: Some(who.aci().to_string()),
        identity_key: Some(key.serialize().to_vec()),
        state: Some(state.into()),
        ..Default::default()
    };
    fx::save_contact(store, contact).await;
}

/// Our store: Alice is a contact with [`VECTOR_B`], Carol someone from a group.
async fn identity_store(dir: &Path) -> SqliteStore {
    let mut store = fx::open_store(dir).await;
    let alice = fx::contact(Alice.aci(), Alice.number(), "Alice", None);
    fx::save_contact(&mut store, alice).await;
    let members = [Me, Alice, Carol].map(|who| (who.aci(), [1; 32]));
    fx::save_group(&store, MASTER_KEY, "Crew", &members).await;
    set_keys(&store).await;
    store
}

/// Ours is [`VECTOR_A`], Alice's [`VECTOR_B`].
pub(super) async fn set_keys(store: &SqliteStore) {
    let private = PrivateKey::deserialize(&[1; 32]).unwrap();
    let own = IdentityKeyPair::new(key(VECTOR_A), private);
    store.set_aci_identity_key_pair(own).await.unwrap();
    set_key(store, Me, &key(VECTOR_A)).await;
    set_key(store, Alice, &key(VECTOR_B)).await;
    set_key(store, Carol, &new_key(3)).await;
}

struct Rig {
    dir: PathBuf,
    store: SqliteStore,
    identities: Identities,
}

impl Rig {
    async fn new() -> Self {
        let dir = crate::test_support::test_tempdir();
        let store = identity_store(&dir).await;
        let identities = Identities::open(&dir.join("store.sqlite"));
        identities.look_at(vec![Alice.key().into(), Carol.key().into()]);
        Self {
            dir,
            store,
            identities,
        }
    }

    async fn restart(&mut self) {
        self.identities = Identities::open(&self.dir.join("store.sqlite"));
        self.look();
    }

    fn look(&self) {
        let people = vec![Alice.key().into(), Carol.key().into()];
        self.identities.look_at(people);
    }

    async fn list(&self) -> Vec<IdentityInfo> {
        self.identities.list(&self.store, uuid(Me)).await.unwrap()
    }

    async fn info(&self, who: Who) -> IdentityInfo {
        let list = self.list().await;
        let mut found = list.into_iter().filter(|i| i.person() == Some(who.key()));
        let info = found.next().expect("they are on the list");
        assert!(found.next().is_none(), "one entry per person");
        info
    }

    async fn level(&self, who: Who) -> TrustLevel {
        self.info(who).await.trust_level
    }

    async fn trust(&self, who: Who, number: &str) -> Result<(), String> {
        let (identities, own) = (&self.identities, uuid(Me));
        identities.trust(&self.store, own, who.key(), number).await
    }

    /// Compare the number on the screen and confirm it.
    async fn verify(&self, who: Who) {
        let number = self.info(who).await.safety_number;
        self.trust(who, &number).await.unwrap();
        assert_eq!(self.level(who).await, TrustedVerified);
    }
}

// --- safety numbers ---

#[test]
fn a_safety_number_matches_libsignals_test_vector() {
    let (a, b) = (key(VECTOR_A), key(VECTOR_B));
    let (alice, bob) = (b"+14152222222", b"+14153333333");
    let number = fingerprint((alice, &a), (bob, &b));
    assert_eq!(number.as_deref(), Some(VECTOR_NUMBER));
}

/// Official clients take the 16 bytes of the ACIs, not their text.
#[test]
fn both_sides_compute_the_same_number_from_the_acis() {
    let ours = (uuid(Me), &key(VECTOR_A));
    let theirs = (uuid(Alice), &key(VECTOR_B));
    assert_eq!(safety_number(ours, theirs).as_deref(), Some(OUR_NUMBER));
    assert_eq!(safety_number(theirs, ours).as_deref(), Some(OUR_NUMBER));
    let other = (uuid(Alice), &new_key(9));
    assert_ne!(safety_number(ours, other).as_deref(), Some(OUR_NUMBER));
}

#[tokio::test]
async fn the_list_names_people_as_their_chats_do() {
    let rig = Rig::new().await;
    let alice = rig.info(Alice).await;
    assert_eq!(alice.number.as_deref(), Alice.number());
    assert_eq!(alice.uuid.as_deref(), Some(Alice.aci()));
    assert_eq!(alice.safety_number, OUR_NUMBER);
    assert_eq!(alice.trust_level, TrustedUnverified);
    // As signal-cli writes it: hex bytes with spaces.
    assert!(alice.fingerprint.starts_with("05 f7 81 b6 "));
    assert!(alice.fingerprint.ends_with(" 90 7b"));
    assert_eq!(alice.fingerprint.len(), 33 * 3 - 1);

    // From the group alone, known by uuid only.
    let carol = rig.info(Carol).await;
    assert_eq!(carol.number, None);
    assert_eq!(carol.uuid.as_deref(), Some(Carol.aci()));
    assert_eq!(carol.safety_number.len(), 60);
    assert_eq!(rig.list().await.len(), 2, "not our own key");
}

/// A number takes milliseconds to compute, so only for whom it is shown.
#[tokio::test]
async fn numbers_are_computed_for_the_people_looked_at() {
    let rig = Rig::new().await;
    let identities = Identities::open(&rig.dir.join("store.sqlite"));
    identities.look_at(vec![Alice.key().into()]);
    let list = identities.list(&rig.store, uuid(Me)).await.unwrap();
    assert_eq!(list.len(), 2);
    for info in list {
        let shown = info.person() == Some(Alice.key());
        assert_eq!(!info.safety_number.is_empty(), shown);
    }
}

// --- verified means: this key ---

#[tokio::test]
async fn a_verified_key_stays_verified_after_a_restart() {
    let mut rig = Rig::new().await;
    rig.verify(Alice).await;
    assert_eq!(rig.level(Carol).await, TrustedUnverified);
    rig.restart().await;
    assert_eq!(rig.level(Alice).await, TrustedVerified);
}

#[tokio::test]
async fn a_new_key_is_not_verified() {
    let mut rig = Rig::new().await;
    rig.verify(Alice).await;
    set_key(&rig.store, Alice, &new_key(9)).await;
    let info = rig.info(Alice).await;
    assert_eq!(info.trust_level, Untrusted);
    assert_ne!(info.safety_number, OUR_NUMBER, "the new key's number");
    rig.restart().await;
    assert_eq!(rig.level(Alice).await, Untrusted);

    // Nor when the old key is back: something happened in between.
    set_key(&rig.store, Alice, &key(VECTOR_B)).await;
    assert_eq!(rig.level(Alice).await, Untrusted);
    rig.restart().await;
    assert_eq!(rig.level(Alice).await, Untrusted);
    rig.verify(Alice).await;
}

#[tokio::test]
async fn only_the_number_of_their_key_verifies_them() {
    let rig = Rig::new().await;
    let carols = rig.info(Carol).await.safety_number;
    for wrong in ["", "0", carols.as_str(), &OUR_NUMBER[1..]] {
        rig.trust(Alice, wrong).await.unwrap_err();
        assert_eq!(rig.level(Alice).await, TrustedUnverified, "{wrong:?}");
    }
    // The key changed after the number was compared.
    set_key(&rig.store, Alice, &new_key(9)).await;
    let error = rig.trust(Alice, OUR_NUMBER).await.unwrap_err();
    assert!(error.contains("safety number"), "{error}");
    assert_eq!(rig.level(Alice).await, TrustedUnverified);
}

/// signal-cli's text has spaces, and so may ours.
#[tokio::test]
async fn spaces_in_the_number_do_not_matter() {
    let rig = Rig::new().await;
    let spaced = format!("{} {}", &OUR_NUMBER[..5], &OUR_NUMBER[5..]);
    rig.trust(Alice, &spaced).await.unwrap();
    assert_eq!(rig.level(Alice).await, TrustedVerified);
}

#[tokio::test]
async fn someone_without_a_key_cannot_be_verified() {
    let mut rig = Rig::new().await;
    let stranger = "11111111-2222-4333-8444-555555555555";
    fx::save_contact(&mut rig.store, fx::contact(stranger, None, "New", None)).await;
    let (store, own) = (&rig.store, uuid(Me));
    let known = rig.identities.trust(store, own, stranger, OUR_NUMBER).await;
    known.unwrap_err();
    let unknown = rig.identities.trust(store, own, "nobody", OUR_NUMBER);
    unknown.await.unwrap_err();
    assert_eq!(rig.list().await.len(), 2);
}

/// Verified, but the answer to the user must be no if it isn't stored.
#[tokio::test]
async fn what_cannot_be_stored_is_not_verified() {
    let rig = Rig::new().await;
    std::fs::create_dir(rig.dir.join("identity-trust.json")).unwrap();
    rig.trust(Alice, OUR_NUMBER).await.unwrap_err();
    assert_eq!(rig.level(Alice).await, TrustedUnverified);
}

#[tokio::test]
async fn a_damaged_record_verifies_nobody() {
    let mut rig = Rig::new().await;
    rig.verify(Alice).await;
    let file = rig.dir.join("identity-trust.json");
    let whole = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, &whole[..whole.len() / 2]).unwrap();
    rig.restart().await;
    assert_eq!(rig.level(Alice).await, TrustedUnverified);
    rig.verify(Alice).await;
}

// --- what the phone says ---

#[tokio::test]
async fn the_phones_state_counts_for_the_key_it_names() {
    let current = key(VECTOR_B);
    let old = new_key(9);
    for (named, state, level) in [
        (&current, State::Default, TrustedUnverified),
        (&current, State::Verified, TrustedVerified),
        (&current, State::Unverified, Untrusted),
        (&old, State::Default, TrustedUnverified),
        (&old, State::Verified, Untrusted),
        (&old, State::Unverified, TrustedUnverified),
    ] {
        let mut rig = Rig::new().await;
        phone_says(&mut rig.store, Alice, named, state).await;
        let is_current = named == &current;
        let case = format!("{state:?} for the current key: {is_current}");
        assert_eq!(rig.level(Alice).await, level, "{case}");
    }
}

/// The phone says that this very key is not verified. siggy can't tell it
/// otherwise, so the two would contradict each other.
#[tokio::test]
async fn siggy_does_not_contradict_the_phone() {
    let mut rig = Rig::new().await;
    rig.verify(Alice).await;
    let current = key(VECTOR_B);
    phone_says(&mut rig.store, Alice, &current, State::Unverified).await;
    assert_eq!(rig.level(Alice).await, Untrusted);
    let error = rig.trust(Alice, OUR_NUMBER).await.unwrap_err();
    assert!(error.contains("phone"), "{error}");
    assert_eq!(rig.level(Alice).await, Untrusted);
}

/// A sync that says nothing about verification keeps what was done here.
#[tokio::test]
async fn a_storage_sync_keeps_what_was_verified_here() {
    let mut rig = Rig::new().await;
    rig.verify(Alice).await;
    phone_says(&mut rig.store, Alice, &key(VECTOR_B), State::Default).await;
    assert_eq!(rig.level(Alice).await, TrustedVerified);
}

/// Once the phone has verified them too, it is the phone's to take back.
#[tokio::test]
async fn the_phone_can_take_back_its_own_verification() {
    let mut rig = Rig::new().await;
    rig.verify(Alice).await;
    let current = key(VECTOR_B);
    phone_says(&mut rig.store, Alice, &current, State::Verified).await;
    assert_eq!(rig.level(Alice).await, TrustedVerified);
    phone_says(&mut rig.store, Alice, &current, State::Default).await;
    assert_eq!(rig.level(Alice).await, TrustedUnverified);
    rig.restart().await;
    assert_eq!(rig.level(Alice).await, TrustedUnverified);
}

// --- the key that messages really use ---

/// The storage service overwrites presage's key with the phone's, while the
/// connection goes on with the one it was made with. Messages then go to a
/// key that nobody verified.
#[tokio::test]
async fn a_connection_with_another_key_is_not_verified() {
    for device in [1, 2] {
        let mut rig = Rig::new().await;
        let current = key(VECTOR_B);
        set_session(&rig.store, Alice, 1, &current).await;
        rig.verify(Alice).await;

        set_session(&rig.store, Alice, device, &new_key(9)).await;
        assert_eq!(rig.level(Alice).await, TrustedUnverified, "{device}");
        rig.trust(Alice, OUR_NUMBER).await.unwrap_err();

        phone_says(&mut rig.store, Alice, &current, State::Verified).await;
        assert_eq!(rig.level(Alice).await, TrustedUnverified, "{device}");
    }
}

/// Two accounts with one number share a chat, for example the old and the new
/// owner of a number. The chat can't be verified then.
#[tokio::test]
async fn two_accounts_with_one_number_are_not_verified() {
    let mut rig = Rig::new().await;
    rig.verify(Alice).await;
    // Someone whose key isn't known yet, then someone whose key is.
    for other in ["11111111-2222-4333-8444-555555555555", Carol.aci()] {
        let other = fx::contact(other, Alice.number(), "Alice", None);
        fx::save_contact(&mut rig.store, other).await;
        let info = rig.info(Alice).await;
        assert_eq!(info.trust_level, Untrusted);
        assert_eq!(info.safety_number, "", "there is no one number to compare");
        rig.trust(Alice, OUR_NUMBER).await.unwrap_err();
    }
}

// --- noticing a change ---

#[tokio::test]
async fn a_changed_key_makes_the_shown_list_outdated() {
    let rig = Rig::new().await;
    rig.verify(Alice).await;
    let (identities, store) = (&rig.identities, &rig.store);
    assert!(!identities.outdated(store).await);
    assert!(!identities.outdated_for(store, uuid(Alice)).await);

    set_key(store, Alice, &new_key(9)).await;
    assert!(identities.outdated(store).await);
    assert!(identities.outdated_for(store, uuid(Alice)).await);
    assert!(!identities.outdated_for(store, uuid(Carol)).await);

    rig.list().await;
    assert!(!identities.outdated(store).await, "the new list says so");
}
