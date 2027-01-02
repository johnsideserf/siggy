//! Creating, changing and leaving groups with the native engine (#999): from
//! the user's keys to the group server, which is
//! [`fake_wire`](super::fake_wire)'s. What comes after leaving is in
//! [`leave_tests`](super::leave_tests).

use crossterm::event::KeyCode;

use super::fake_wire::{Groups, NEW_GROUP};
use super::hold_tests::Rig;
use super::receive::derive_group_id;
use super::receive_parity_tests::Who::Alice;
use super::receive_parity_tests::group_id;
use crate::app::{GroupMenuHint, SendRequest};
use crate::backend::Backend as _;
use crate::domain::GroupOp;
use presage::manager::Untold;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Create,
    Rename,
    Timer,
    Leave,
}

const ACTS: [Act; 4] = [Act::Create, Act::Rename, Act::Timer, Act::Leave];

impl Act {
    /// As the user does it, from the menu or the composer.
    fn request(self, rig: &mut Rig) -> SendRequest {
        let hint = match self {
            Self::Create => GroupMenuHint::Create,
            Self::Rename => GroupMenuHint::Rename,
            Self::Timer => {
                rig.app.input.buffer = "/disappearing 1h".to_string();
                return rig.app.handle_input().expect("a request");
            }
            Self::Leave => {
                rig.app.transition_group_menu(GroupMenuHint::Leave);
                let request = rig.app.handle_group_menu_key(KeyCode::Char('y'));
                return request.expect("a request");
            }
        };
        rig.app.transition_group_menu(hint);
        rig.app.group_menu.input = "Team".to_string();
        let request = rig.app.handle_group_menu_key(KeyCode::Enter);
        request.expect("a request")
    }

    fn asked(self) -> &'static str {
        match self {
            Self::Create => "create Team",
            Self::Rename => "rename Team",
            Self::Timer => "timer 3600",
            Self::Leave => "leave",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Create => "Created group \"Team\"",
            Self::Rename => "Renamed group to \"Team\"",
            Self::Timer => "Disappearing messages set to 1h",
            Self::Leave => "Left group \"Crew\"",
        }
    }

    fn failed(self) -> &'static str {
        match self {
            Self::Create => "Group \"Team\" not created",
            Self::Rename => "Group not renamed",
            Self::Timer => "Disappearing messages not changed",
            Self::Leave => "Group not left",
        }
    }

    fn is_done(self, rig: &Rig) -> bool {
        let chats = &rig.app.store.conversations;
        let crew = || &chats[&group_id()];
        match self {
            Self::Create => chats.get(&new_group()).is_some_and(|c| c.name == "Team"),
            Self::Rename => crew().name == "Team",
            Self::Timer => crew().expiration_timer == 3600,
            Self::Leave => !chats.contains_key(&group_id()),
        }
    }
}

fn new_group() -> String {
    derive_group_id(&NEW_GROUP).unwrap()
}

async fn rig() -> Rig {
    let mut rig = Rig::new(&group_id()).await;
    rig.app.group_menu.unsupported = rig.backend.unsupported_group_ops();
    rig
}

#[tokio::test]
async fn a_change_shows_once_the_server_has_it() {
    for act in ACTS {
        let mut rig = rig().await;
        let request = act.request(&mut rig);
        rig.dispatch(request).await;
        assert_eq!(rig.app.pending.undos.len(), 1, "{act:?}");
        assert!(rig.app.status_message.ends_with("..."), "{act:?}");
        assert!(!act.is_done(&rig), "{act:?}: nobody has answered");
        assert!(rig.backend.has_silent_requests(), "quitting waits");

        rig.run();
        assert_eq!(rig.groups.log, [act.asked(), "tell"]);
        assert_eq!(rig.app.status_message, act.done());
        assert!(act.is_done(&rig), "{act:?}");
        assert!(!rig.backend.has_silent_requests());
        assert!(rig.got(Alice).is_empty(), "no message beside the update");
    }
}

/// As with signal-cli: it is in the list, and the chat that was open stays
/// open. Its members are us.
#[tokio::test]
async fn a_created_group_is_a_chat_to_write_in() {
    let mut rig = rig().await;
    let request = Act::Create.request(&mut rig);
    rig.request(request).await;
    assert_eq!(rig.app.active_conversation, Some(group_id()));
    let id = new_group();
    assert!(rig.app.store.conversation_order.contains(&id));
    assert!(rig.app.store.conversations[&id].is_group);
    assert_eq!(rig.app.store.groups[&id].members.len(), 1);

    rig.app.active_conversation = Some(id.clone());
    rig.say("first").await;
    let sent = &rig.app.store.conversations[&id].messages;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, "first");
    assert!(!rig.app.status_message.contains("fail"));
}

#[tokio::test]
async fn a_refused_change_leaves_everything_as_it_was() {
    for act in ACTS {
        for (refuses, breaks, why) in [
            (
                Some("only administrators can"),
                false,
                "only administrators can",
            ),
            (None, true, "something went wrong in siggy"),
        ] {
            let mut rig = rig().await;
            rig.groups = Groups {
                refuses,
                breaks,
                ..Default::default()
            };
            let request = act.request(&mut rig);
            rig.request(request).await;
            assert_eq!(rig.groups.log, [act.asked()], "asked once, nobody told");
            let status = format!("{}: {why}", act.failed());
            assert_eq!(rig.app.status_message, status);
            assert!(!act.is_done(&rig), "{act:?}");
            assert!(!rig.backend.has_silent_requests());
        }
    }
}

#[tokio::test]
async fn a_change_that_few_were_told_of_is_done_and_says_so() {
    let untold = |members, devices| Untold { members, devices };
    for act in ACTS {
        for (untold, who) in [
            (untold(0, true), "your other devices were not told"),
            (untold(1, false), "one person was not told"),
            (untold(3, true), "3 people were not told"),
        ] {
            let mut rig = rig().await;
            rig.groups.untold = untold;
            let request = act.request(&mut rig);
            rig.request(request).await;
            assert!(act.is_done(&rig), "{act:?}");
            assert_eq!(rig.groups.log, [act.asked(), "tell"]);
            let done = match act {
                Act::Create => "The group is created",
                Act::Leave => "You have left the group",
                _ => "The group is changed",
            };
            let status = &rig.app.status_message;
            assert!(
                status.starts_with(&format!("{done}, but {who}")),
                "{status}"
            );
            assert!(!status.contains("error"), "{status}");
        }
    }
}

#[tokio::test]
async fn a_new_group_that_siggy_cannot_save_is_still_created() {
    let mut rig = rig().await;
    rig.groups.unsaved = true;
    let request = Act::Create.request(&mut rig);
    rig.request(request).await;
    // Our phone has to learn of it all the more.
    assert_eq!(rig.groups.log, ["create Team", "tell"]);
    let status = &rig.app.status_message;
    assert!(
        status.starts_with("The group is created, but siggy could not save it"),
        "{status}"
    );
}

#[tokio::test]
async fn nobody_is_told_of_what_was_so_already() {
    for act in [Act::Rename, Act::Timer] {
        let mut rig = rig().await;
        rig.groups.has_it = true;
        let request = act.request(&mut rig);
        rig.request(request).await;
        assert_eq!(rig.groups.log, [act.asked()]);
        assert_eq!(rig.app.status_message, act.done());
    }
}

/// The last one is what the user wants.
#[tokio::test]
async fn changes_are_made_in_the_order_they_were_asked_for() {
    let mut rig = rig().await;
    // Otherwise the others would get ahead of it.
    rig.groups.slow_start = std::time::Duration::from_secs(1);
    for name in ["One", "Two", "Three"] {
        rig.dispatch(SendRequest::RenameGroup {
            group_id: group_id(),
            name: name.to_string(),
        })
        .await;
    }
    rig.run();
    let asked = rig.groups.log.iter().filter(|what| *what != "tell");
    let asked: Vec<&String> = asked.collect();
    assert_eq!(asked, ["rename One", "rename Two", "rename Three"]);
    assert_eq!(rig.app.store.conversations[&group_id()].name, "Three");
    assert_eq!(rig.app.status_message, "Renamed group to \"Three\"");
}

#[tokio::test]
async fn a_group_that_siggy_does_not_know_is_not_asked_for() {
    let mut rig = rig().await;
    rig.request(SendRequest::RenameGroup {
        group_id: "AAAA".to_string(),
        name: "Team".to_string(),
    })
    .await;
    assert!(rig.groups.log.is_empty());
    let status = "Group not renamed: siggy doesn't know this group";
    assert_eq!(rig.app.status_message, status);
}

#[tokio::test]
async fn without_an_engine_a_change_has_failed() {
    for act in ACTS {
        let mut rig = rig().await;
        let request = act.request(&mut rig);
        rig.disconnect();
        rig.dispatch(request).await;
        let status = format!("{}: not connected", act.failed());
        assert_eq!(rig.app.status_message, status);
        assert!(rig.app.pending.undos.is_empty());
        assert!(!act.is_done(&rig));
    }
}

/// The menu offers what works, and says so of the rest.
#[tokio::test]
async fn the_menu_has_a_gate_for_each_change() {
    use GroupMenuHint::*;
    for (hint, works) in [
        (Members, true),
        (Create, true),
        (Rename, true),
        (AddMember, false),
        (RemoveMember, false),
        (Leave, true),
    ] {
        let mut rig = rig().await;
        rig.app.transition_group_menu(hint);
        assert_eq!(rig.app.group_menu.state.is_some(), works, "{hint:?}");
        let status = &rig.app.status_message;
        let says_no = status.contains("not supported by the native engine yet");
        assert_eq!(says_no, !works, "{hint:?}: {status}");
    }
}

/// Also if the menu let one through.
#[tokio::test]
async fn what_is_not_supported_never_gets_to_the_engine() {
    let members = || vec![Alice.key().to_string()];
    let group_id = group_id();
    for (request, op) in [
        (
            SendRequest::AddGroupMembers {
                group_id: group_id.clone(),
                members: members(),
            },
            GroupOp::AddMember,
        ),
        (
            SendRequest::RemoveGroupMembers {
                group_id: group_id.clone(),
                members: members(),
            },
            GroupOp::RemoveMember,
        ),
    ] {
        let mut rig = rig().await;
        assert_eq!(request.group_op(), Some(op));
        rig.dispatch(request).await;
        assert_eq!(rig.app.status_message, op.unsupported());
        assert!(rig.app.pending.undos.is_empty());
        assert!(!rig.backend.has_silent_requests());
        rig.run();
        assert!(rig.groups.log.is_empty() && rig.got(Alice).is_empty());
        assert!(rig.app.store.groups.contains_key(&group_id));
        assert_eq!(rig.app.store.groups[&group_id].members.len(), 3);
    }
}
