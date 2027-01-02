//! Our own profile key, which our phone changes when we block someone, say.
//! presage takes the new one while it receives; messages are sent with a
//! manager of their own (`send::run_send_loop`).

use std::sync::Arc;

use presage::libsignal_service::content::ContentBody;
use presage::libsignal_service::prelude::{ProfileKey, Uuid};
use tokio::sync::mpsc;

use super::action_tests::linked_store;
use super::fake_wire::server;
use super::guarded_store::{Use, open_engine};
use super::identities::Identities;
use super::identity_tests::set_keys;
use super::outgoing::RichBody;
use super::profiles::fixtures as fx;
use super::receive_parity_tests::Who::Alice;
use super::send::{SendCommand, run_send_loop};
use super::supervisor::EngineEvent;
use crate::signal::types::{SendToken, SignalEvent};

const LINKED_WITH: [u8; 32] = [0; 32];
const NEW: [u8; 32] = [7; 32];

fn message(ts: u64) -> SendCommand {
    SendCommand::Message {
        token: SendToken::new(ts.to_string()),
        recipient: Alice.key().to_string(),
        body: "hi".to_string(),
        timestamp_ms: ts,
        attachment: None,
        rich: RichBody::default(),
    }
}

/// The profile keys on what Alice got.
fn keys_sent() -> Vec<Vec<u8>> {
    let alice: Uuid = Alice.aci().parse().unwrap();
    server(|s| {
        let theirs = s.arrived.iter().filter(|(aci, _, _)| *aci == alice);
        let keys = theirs.filter_map(|(_, _, message)| match message {
            ContentBody::DataMessage(message) => message.profile_key.clone(),
            _ => None,
        });
        keys.collect()
    })
}

#[tokio::test]
async fn a_new_profile_key_is_sent_without_a_restart() {
    let dir = crate::test_support::test_tempdir();
    let file = linked_store(&dir).await;
    set_keys(&fx::open_store(&dir).await).await;
    let identities = Arc::new(Identities::open(&file));
    let engine = open_engine(&file, identities.clone(), Use::Receiving).await;
    let mut receiving = engine.unwrap();

    let (commands, command_rx) = mpsc::unbounded_channel();
    let (event_tx, mut events) = mpsc::unbounded_channel::<EngineEvent>();
    let talk = async {
        let mut say = async |ts: u64| {
            assert!(commands.send(message(ts)).is_ok());
            let answer = events.recv().await.expect("an answer").event;
            let sent = matches!(answer, SignalEvent::SendTimestamp { .. });
            assert!(sent, "{answer:?}");
        };
        say(1).await;
        assert_eq!(keys_sent(), [LINKED_WITH]);
        let new = ProfileKey::create(NEW);
        assert!(receiving.set_profile_key(new).await.unwrap());
        say(2).await;
        assert_eq!(keys_sent(), [LINKED_WITH, NEW]);
        drop(commands);
    };
    let sending = run_send_loop(file, command_rx, event_tx, identities, Default::default());
    let local = tokio::task::LocalSet::new();
    // Too big for the stack of a test in debug builds.
    let both = Box::pin(futures::future::join(sending, talk));
    local.run_until(both).await;
}
