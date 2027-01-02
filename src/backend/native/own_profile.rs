//! Our own profile (#999): to look at, and to change the about text and emoji.
//!
//! An update replaces the whole profile, so libsignal-service's
//! `AccountManager::update_about` reads it right before and sends everything
//! else back as it is, or changes nothing. If the phone changes the profile
//! between the two, its change is lost: Signal offers no check for that.
//!
//! The name can't be changed, see [`Backend::supports_profile_name_update`].
//! It is also in the storage service, which presage can't write to. An iPhone
//! takes the name only from there, and writes its old one back to the profile
//! if the two differ.
//!
//! [`Backend::supports_profile_name_update`]: crate::backend::Backend::supports_profile_name_update

use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Utc};
use presage::libsignal_service::Profile;
use presage::libsignal_service::prelude::{ProfileKey, Uuid};
use presage::store::ContentsStore;
use presage_store_sqlite::SqliteStore;
use tokio::sync::mpsc;

use super::guarded_store::Engine;
use super::send::{
    SEND_TIMEOUT, SilentAction, answered_within, drive_silent, emit, finish_action, without_ids,
};
use super::supervisor::EngineEvent;
use crate::debug_log;
use crate::handlers::profile::NAME_READ_ONLY;
use crate::signal::types::{ProfileChanges, ProfileFields, SendToken, SignalEvent};

/// What Signal has room for, in bytes.
const MAX_ABOUT: usize = 512;
const MAX_EMOJI: usize = 32;

/// The part of a profile that can be changed here. There is no place for a
/// name, so that none gets to the engine.
#[derive(Debug, PartialEq)]
pub struct AboutChange {
    /// `None` leaves it as it is, and an empty one clears it.
    pub(super) about: Option<String>,
    pub(super) emoji: Option<String>,
}

impl AboutChange {
    pub(super) fn from_changes(changes: ProfileChanges) -> Result<Self, &'static str> {
        let [None, None, about, emoji] = changes else {
            return Err(NAME_READ_ONLY);
        };
        if about.as_ref().is_some_and(|about| about.len() > MAX_ABOUT) {
            return Err("the about text is too long");
        }
        if emoji.as_ref().is_some_and(|emoji| emoji.len() > MAX_EMOJI) {
            return Err("the about emoji is too long");
        }
        Ok(Self { about, emoji })
    }
}

/// Have Signal change our profile. Tests must never get as far as the network.
pub(super) async fn write(mut manager: Engine, change: AboutChange) -> Result<(), String> {
    if cfg!(test) {
        panic!("a test tried to change a profile on Signal");
    }
    let written = manager.update_about(change.about, change.emoji).await;
    written.map_err(|e| without_ids(&e.to_string()))
}

/// Have our other devices fetch our profile.
pub(super) async fn tell_our_devices(mut manager: Engine) -> Result<(), String> {
    if cfg!(test) {
        panic!("a test tried to send to our devices");
    }
    let told = manager.send_profile_changed().await;
    told.map_err(|e| e.to_string())
}

/// Start to change our profile, and answer the request `token`. A function of
/// its own, because the send loop's future is almost too big for a test
/// thread's stack.
pub(super) fn start_change(
    manager: &Engine,
    change: AboutChange,
    token: SendToken,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
    on_its_way: Option<SilentAction>,
) {
    let (writer, teller) = (manager.clone(), manager.clone());
    let event_tx = event_tx.clone();
    tokio::task::spawn_local(async move {
        let (write, tell) = (write(writer, change), tell_our_devices(teller));
        save(write, tell, token, &event_tx, SEND_TIMEOUT).await;
        drop(on_its_way);
    });
}

/// Answer the request `token` with the outcome of `write`, and then `tell` our
/// other devices. If they aren't told, they find out later, so that is only
/// logged.
pub(super) async fn save(
    write: impl Future<Output = Result<(), String>> + 'static,
    tell: impl Future<Output = Result<(), String>>,
    token: SendToken,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
    timeout: Duration,
) {
    // In a task of its own, so that a panic is answered as well.
    let mut task = tokio::task::spawn_local(write);
    let error = match tokio::time::timeout(timeout, &mut task).await {
        Ok(Ok(written)) => written.err(),
        Ok(Err(_)) => Some("something went wrong in siggy".to_string()),
        // What was read is old by now, so it mustn't be written any more.
        Err(_) => {
            task.abort();
            let seconds = timeout.as_secs();
            Some(format!(
                "no answer after {seconds}s, so it may be saved or not"
            ))
        }
    };
    if let Some(why) = &error {
        debug_log::logf(format_args!("own profile: not changed: {why}"));
    }
    let is_saved = error.is_none();
    finish_action(event_tx, &token, error);
    if is_saved {
        drive_silent(tell, "profile sync", timeout).await;
    }
}

/// The store itself waits up to 30 s for another writer. That long the answer
/// shouldn't wait for a look at the stored profile.
const STORE_TIMEOUT: Duration = Duration::from_secs(1);

/// Ask Signal for our profile. Tests must never get as far as the network.
pub(super) async fn retrieve(mut manager: Engine) -> Result<Profile, String> {
    if cfg!(test) {
        panic!("a test tried to fetch a profile from Signal");
    }
    let profile = manager.retrieve_profile().await;
    profile.map_err(|e| without_ids(&e.to_string()))
}

fn fields(profile: Profile) -> ProfileFields {
    let (given, family) = match profile.name {
        Some(name) => (Some(name.given_name), name.family_name),
        None => (None, None),
    };
    [given, family, profile.about, profile.about_emoji].map(Option::unwrap_or_default)
}

/// Answer the request `token` for the profile of `whose`, which `fetch` gets
/// and stores. If that fails, the stored one is shown and called old.
///
/// presage's own lookup has a stored profile stand in for a day, and also,
/// without a word, when the fetch fails. So the stored one is marked as very
/// old first. If it still is afterwards, nothing was fetched.
pub(super) async fn answer<Fut>(
    mut store: SqliteStore,
    whose: (Uuid, ProfileKey),
    fetch: impl FnOnce() -> Fut + 'static,
    token: SendToken,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
    timeout: Duration,
) where
    Fut: Future<Output = Result<Profile, String>> + 'static,
{
    let (aci, key) = whose;
    let read = async { store.profile(aci, key).await.map_err(|e| e.to_string()) };
    let stored = answered_within(read, STORE_TIMEOUT)
        .await
        .unwrap_or_else(|e| {
            debug_log::logf(format_args!("own profile: store read failed: {e}"));
            None
        });
    if let Some(profile) = stored.clone() {
        let mark = store.save_profile(aci, key, profile, DateTime::UNIX_EPOCH);
        let mark = async { mark.await.map_err(|e| e.to_string()) };
        if let Err(e) = answered_within(mark, STORE_TIMEOUT).await {
            debug_log::logf(format_args!("own profile: store write failed: {e}"));
        }
    }
    let started = Utc::now().timestamp_millis();

    // In a task of its own, so that a panic is answered as well.
    let mut task = tokio::task::spawn_local(async move { fetch().await });
    let fetched = answered_within(
        async {
            (&mut task)
                .await
                .unwrap_or_else(|_| Err("it can't be read".to_string()))
        },
        timeout,
    )
    .await;
    task.abort();

    let shown = match fetched {
        Ok(profile) => {
            let at = async {
                let at = store.profile_fetched_at(aci, key).await;
                at.map_err(|e| e.to_string())
            };
            let at = answered_within(at, STORE_TIMEOUT).await;
            let is_new = matches!(at, Ok(Some(at)) if at.timestamp_millis() >= started);
            let old = (!is_new).then(|| "Signal didn't send it".to_string());
            Ok((profile, old))
        }
        Err(why) => match stored {
            Some(profile) => Ok((profile, Some(why))),
            None => Err(why),
        },
    };
    match shown {
        Ok((profile, old)) => {
            let fields = fields(profile);
            emit(event_tx, SignalEvent::OwnProfile { token, fields });
            if let Some(why) = old {
                debug_log::logf(format_args!("own profile: showing the stored one: {why}"));
                let text = format!("Your profile may be out of date: {why}");
                emit(event_tx, SignalEvent::Error(text));
            }
        }
        Err(why) => {
            debug_log::logf(format_args!("own profile: not loaded: {why}"));
            finish_action(event_tx, &token, Some(not_loaded(&why)));
        }
    }
}

pub(super) fn not_loaded(why: &str) -> String {
    format!("Profile not loaded: {why}")
}
