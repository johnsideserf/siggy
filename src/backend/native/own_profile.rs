//! Our own profile, to look at (#999).
//!
//! Only to look at. A profile update replaces the whole profile, and the
//! pinned libsignal-service neither reads nor writes the payment address and
//! the phone number sharing, and can't name the badges to show
//! (`websocket/profile.rs`: `SignalServiceProfile`, `SignalServiceProfileWrite`).
//! Every update from here would lose them, so [`Backend::supports_profile_update`]
//! is false.
//!
//! [`Backend::supports_profile_update`]: crate::backend::Backend::supports_profile_update

use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Utc};
use presage::libsignal_service::Profile;
use presage::libsignal_service::prelude::{ProfileKey, Uuid};
use presage::manager::{Manager, Registered};
use presage::store::ContentsStore;
use presage_store_sqlite::SqliteStore;
use tokio::sync::mpsc;

use super::send::{answered_within, emit, finish_action, without_ids};
use super::supervisor::EngineEvent;
use crate::debug_log;
use crate::signal::types::{ProfileFields, SendToken, SignalEvent};

/// The store itself waits up to 30 s for another writer. That long the answer
/// shouldn't wait for a look at the stored profile.
const STORE_TIMEOUT: Duration = Duration::from_secs(1);

/// Ask Signal for our profile. Tests must never get as far as the network.
pub(super) async fn retrieve(
    mut manager: Manager<SqliteStore, Registered>,
) -> Result<Profile, String> {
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

    // In a task of its own, because libsignal-service panics on a field that
    // is too short (`ProfileCipher::decrypt_and_unpad`).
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
