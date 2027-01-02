//! After leaving a group, or being removed from it (#999): its chat, and
//! what can still be sent to it. Who says that we are out is presage, whose
//! own tests have the group server's answers.

use crossterm::event::KeyCode;
use presage::store::ContentsStore as _;

use super::hold_tests::{Rig, open};
use super::profiles::fixtures as fx;
use super::receive::map_received;
use super::receive_parity_tests::Who::{Alice, Carol, Me};
use super::receive_parity_tests::{Chat, MASTER_KEY, Store, T, group_id, item, text};
use super::supervisor;
use crate::app::{App, GroupMenuHint, SendRequest};
use crate::backend::Backend as _;
use crate::signal::types::{MessageStatus, SignalEvent};

const NOT_IN_GROUP: &str = "you are not a member of this group";

async fn rig() -> Rig {
    let mut rig = Rig::new(&group_id()).await;
    rig.say("before").await;
    assert_eq!(rig.got(Alice), ["before"]);
    rig
}

async fn leave(rig: &mut Rig) {
    rig.app.transition_group_menu(GroupMenuHint::Leave);
    let request = rig.app.handle_group_menu_key(KeyCode::Char('y'));
    rig.request(request.expect("a request")).await;
}

/// The engine reads the store and lists what is in it.
async fn list(rig: &mut Rig) {
    let number = Me.number().unwrap();
    supervisor::reload_directory(&rig.store, Me.aci(), number, &rig.events).await;
    rig.backend.drain_events(&mut rig.app);
}

/// siggy is closed and opened again, and the engine starts.
async fn restart(rig: &mut Rig) {
    rig.app = open(&rig.dir);
    rig.store = fx::open_store(&rig.dir).await;
    rig.backend.left_groups.clear();
    list(rig).await;
}

/// The server has us in the group again, and presage knows.
async fn added_again(rig: &Rig) {
    let members = [Me, Alice, Carol].map(|who| (who.aci(), [1; 32]));
    fx::save_group(&rig.store, MASTER_KEY, "Crew", &members).await;
}

fn bodies(app: &App) -> Vec<&str> {
    let messages = &app.store.conversations[&group_id()].messages;
    messages.iter().map(|m| m.body.as_str()).collect()
}

fn is_archived(app: &App) -> bool {
    app.store.conversations[&group_id()].archived
}

/// What we write in the chat goes nowhere.
async fn assert_closed(rig: &mut Rig) {
    let before = rig.got(Alice);
    rig.app.active_conversation = Some(group_id());
    rig.say("anybody?").await;
    assert_eq!(
        rig.app.status_message,
        format!("Message not sent: {NOT_IN_GROUP}")
    );
    let last = rig.app.store.conversations[&group_id()].messages.last();
    assert_eq!(last.unwrap().status, Some(MessageStatus::Failed));
    let sent = &rig.app.store.conversations[&group_id()].messages;
    let (index, sent) = sent.iter().enumerate().find(|(_, m)| !m.is_system).unwrap();
    let target_timestamp = sent.timestamp_ms;
    rig.app.scroll.focused_index = Some(index);
    let reaction = rig.app.prepare_reaction_send_emoji("\u{1F44D}").unwrap();
    for request in [
        reaction,
        SendRequest::Pin {
            recipient: group_id(),
            is_group: true,
            target_author: Me.key().to_string(),
            target_timestamp,
            pin_duration: -1,
        },
        SendRequest::RemoteDelete {
            recipient: group_id(),
            is_group: true,
            target_timestamp,
        },
    ] {
        rig.app.status_message.clear();
        rig.request(request).await;
        let status = &rig.app.status_message;
        assert!(status.ends_with(NOT_IN_GROUP), "{status}");
    }
    for stop in [false, true] {
        rig.request(SendRequest::Typing {
            recipient: group_id(),
            is_group: true,
            stop,
        })
        .await;
    }
    assert_eq!(rig.got(Alice), before);
}

#[tokio::test]
async fn a_left_group_stays_in_the_archive_with_its_messages() {
    let mut rig = rig().await;
    leave(&mut rig).await;
    assert_eq!(rig.groups.log, ["leave", "tell"]);
    assert_eq!(rig.app.status_message, "Left group \"Crew\"");
    for _ in 0..2 {
        list(&mut rig).await;
        assert!(!rig.app.store.conversations.contains_key(&group_id()));
        assert!(!rig.app.store.groups.contains_key(&group_id()));
    }
    for _ in 0..2 {
        restart(&mut rig).await;
        assert!(is_archived(&rig.app));
        assert_eq!(bodies(&rig.app), ["before"]);
        assert!(!rig.app.store.groups.contains_key(&group_id()));
    }
    assert_closed(&mut rig).await;
}

/// On the phone, or by an administrator.
#[tokio::test]
async fn a_group_left_elsewhere_goes_to_the_archive() {
    let mut rig = rig().await;
    rig.store.mark_group_left(MASTER_KEY).await.unwrap();
    list(&mut rig).await;
    assert!(is_archived(&rig.app));
    let status = "You are no longer in \"Crew\", chat archived";
    assert_eq!(rig.app.status_message, status);
    restart(&mut rig).await;
    assert!(is_archived(&rig.app));
    assert_eq!(bodies(&rig.app), ["before"]);
    assert_closed(&mut rig).await;
}

/// The request finds that out.
#[tokio::test]
async fn whoever_is_out_already_has_left() {
    let mut rig = rig().await;
    rig.groups.out = true;
    leave(&mut rig).await;
    assert_eq!(rig.groups.log, ["leave"], "nobody is told");
    assert_eq!(rig.app.status_message, "Left group \"Crew\"");
    assert!(!rig.app.store.conversations.contains_key(&group_id()));
    restart(&mut rig).await;
    assert!(is_archived(&rig.app));
}

#[tokio::test]
async fn a_change_to_a_group_we_are_out_of_fails_and_archives_it() {
    let mut rig = rig().await;
    rig.groups.out = true;
    rig.request(SendRequest::RenameGroup {
        group_id: group_id(),
        name: "Team".to_string(),
    })
    .await;
    assert_eq!(
        rig.app.status_message,
        format!("Group not renamed: {NOT_IN_GROUP}")
    );
    assert!(is_archived(&rig.app));
    assert_eq!(rig.app.store.conversations[&group_id()].name, "Crew");
}

#[tokio::test]
async fn being_added_again_brings_the_chat_back() {
    for restarts in [false, true] {
        let mut rig = rig().await;
        leave(&mut rig).await;
        if restarts {
            restart(&mut rig).await;
        }
        added_again(&rig).await;
        list(&mut rig).await;
        assert!(!is_archived(&rig.app), "{restarts}");
        assert!(rig.app.store.groups.contains_key(&group_id()));
        let id = group_id();
        assert!(rig.app.store.conversation_order.contains(&id));
        assert_eq!(rig.app.store.conversations[&id].name, "Crew");

        rig.app.active_conversation = Some(id);
        rig.say("hello again").await;
        assert_eq!(rig.got(Alice), ["before", "hello again"]);
        list(&mut rig).await;
        let updates = bodies(&rig.app);
        let updates = updates.iter().filter(|body| **body == "Group updated");
        assert_eq!(updates.count(), 1, "only the first list says so");

        restart(&mut rig).await;
        assert!(!is_archived(&rig.app));
        assert_eq!(bodies(&rig.app), ["before", "Group updated", "hello again"]);
    }
}

/// The user archived it, and we are still in it.
#[tokio::test]
async fn a_list_leaves_the_users_own_archive_alone() {
    let mut rig = rig().await;
    rig.app.active_conversation = Some(group_id());
    rig.app.input.buffer = "/archive".to_string();
    assert!(rig.app.handle_input().is_none());
    for _ in 0..2 {
        list(&mut rig).await;
        assert!(is_archived(&rig.app));
    }
    restart(&mut rig).await;
    assert!(is_archived(&rig.app));
}

/// As with signal-cli the message shows, but we are not in the group by it.
#[tokio::test]
async fn a_late_message_does_not_open_the_group() {
    let mut rig = rig().await;
    leave(&mut rig).await;
    let late = item(Alice, Chat::Group, T, text("late").0);
    for event in map_received(&late, Me.aci(), &Store::default()) {
        rig.app.handle_signal_event(event);
    }
    list(&mut rig).await;
    assert!(bodies(&rig.app).contains(&"late"));
    assert!(!rig.app.store.groups.contains_key(&group_id()));
    assert_closed(&mut rig).await;
}

/// Only what the server has confirmed shows.
#[tokio::test]
async fn nothing_is_left_while_the_server_says_nothing_or_no() {
    let mut rig = rig().await;
    rig.groups.refuses = Some("Signal did not answer, so it may have happened or not");
    leave(&mut rig).await;
    let status = &rig.app.status_message;
    assert!(status.starts_with("Group not left: "), "{status}");
    for _ in 0..2 {
        assert!(!is_archived(&rig.app));
        assert!(rig.app.store.groups.contains_key(&group_id()));
        restart(&mut rig).await;
    }
    rig.app.active_conversation = Some(group_id());
    rig.say("still here").await;
    assert_eq!(rig.got(Alice), ["before", "still here"]);
}

/// The chat is gone here all the same, and nobody is told twice.
#[tokio::test]
async fn a_mark_that_cannot_be_saved_is_said() {
    let mut rig = rig().await;
    rig.groups.unsaved = true;
    leave(&mut rig).await;
    assert_eq!(rig.groups.log, ["leave", "tell"]);
    let status = &rig.app.status_message;
    let expected = "You have left the group, but siggy could not save it";
    assert!(status.starts_with(expected), "{status}");
    assert!(!rig.app.store.conversations.contains_key(&group_id()));
}

/// Whoever is only invited isn't in the group, and neither is somebody whom
/// the stored member list doesn't have.
#[tokio::test]
async fn the_list_says_whether_we_are_a_member() {
    let rig = rig().await;
    let all = [Me, Alice].map(|who| (who.aci(), [1; 32]));
    for (members, mark, expected) in [
        (&all[..], false, true),
        (&all[..], true, false),
        (&all[1..], false, false),
    ] {
        fx::save_group(&rig.store, MASTER_KEY, "Crew", members).await;
        if mark {
            rig.store.mark_group_left(MASTER_KEY).await.unwrap();
        }
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        supervisor::reload_directory(&rig.store, Me.aci(), Me.number().unwrap(), &tx).await;
        drop(tx);
        let mut listed = Vec::new();
        while let Some(event) = events.recv().await {
            if let SignalEvent::GroupList(groups) = event.event {
                listed.extend(groups.iter().map(|group| group.is_member));
            }
        }
        assert_eq!(listed, [expected]);
    }
}
