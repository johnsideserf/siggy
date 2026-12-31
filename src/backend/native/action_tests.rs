//! Pins, unpins and polls that siggy sends (#999): from the user's keys to
//! the message on the wire, on to the other people's devices, and back
//! through every way a send can end.
//!
//! The engine's own code resolves the ids, against a store on disk that
//! looks linked. Nothing here gets as far as the network: where a message
//! would be sent, the test answers instead.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::KeyCode;
use presage::libsignal_service::prelude::{MessageSenderError, phonenumber};
use presage::libsignal_service::proto;
use presage::manager::RegistrationData;
use presage::store::StateStore as _;
use serde_json::json;
use tokio::sync::{mpsc, watch};

use super::NativeBackend;
use super::delivery::{Missed, Results, tests as delivery, to_anyone};
use super::identities::Identities;
use super::outgoing::{Action, with_group_context};
use super::profiles::fixtures as fx;
use super::receive::map_received;
use super::receive_parity_tests::Chat::{self, With};
use super::receive_parity_tests::Who::{self, Alice, Carol, Me};
use super::receive_parity_tests::{
    MASTER_KEY, Store, T, item, pin, pin_hours, poll, received, send_directory, sent_transcript,
    shown, text,
};
use super::runtime::EngineThread;
use super::send::{self, Destination, SendCommand};
use super::supervisor::{EngineEvent, EngineStatus, ReceiveEngine};
use crate::app::{ActionMenuHint, App, SendRequest};
use crate::backend::Backend as _;
use crate::conversation_store::DisplayMessage;
use crate::db::Database;
use crate::signal::types::{MessageStatus, ReceiptKind, SendToken, SignalEvent};

const CHATS: [Chat; 4] = [With(Alice), With(Carol), Chat::Group, With(Me)];

/// Where the messages of [`Rig::seed`] are.
const TEXT: i64 = T as i64 + 1000;
const PINNED: i64 = T as i64 + 2000;
const THEIR_POLL: i64 = T as i64 + 3000;
const OUR_POLL: i64 = T as i64 + 4000;

/// Someone who isn't in the store.
const STRANGER: &str = "+15559990404";

fn open_as(who: Who, dir: &Path) -> App {
    let db = Database::open(&dir.join("siggy.db")).unwrap();
    let mut app = App::new(who.key().to_string(), db, &dir.join("config.toml"));
    app.load_from_db().unwrap();
    app
}

/// Whoever writes to us in `chat`: we ourselves in Note to Self.
fn peer(chat: Chat) -> Who {
    match chat {
        With(who) => who,
        Chat::Group => Carol,
    }
}

/// A store as linking leaves it, that knows Alice's number and the group.
pub(super) async fn linked_store(dir: &Path) -> PathBuf {
    let number = phonenumber::parse(None, Me.key()).unwrap();
    let data = json!({
        "signal_servers": "Staging", "device_name": null, "phone_number": number,
        "uuid": Me.aci(), "pni": "00000000-0000-4000-8000-00000000000f", "password": "",
        "device_id": 2, "registration_id": 1,
        "profile_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    });
    let data: RegistrationData = serde_json::from_str(&data.to_string()).unwrap();
    let mut store = fx::open_store(dir).await;
    store.save_registration_data(&data).await.unwrap();
    fx::save_contact(
        &mut store,
        fx::contact(Alice.aci(), Alice.number(), "Alice", None),
    )
    .await;
    let members = [Me, Alice, Carol].map(|who| (who.aci(), [1; 32]));
    fx::save_group(&store, MASTER_KEY, "Crew", &members).await;
    dir.join("store.sqlite")
}

/// Our siggy, with the engine's end of the channels in the test's hands.
struct Rig {
    app: App,
    dir: PathBuf,
    backend: NativeBackend,
    events: Option<mpsc::UnboundedSender<EngineEvent>>,
    _status: watch::Sender<EngineStatus>,
    commands: Option<mpsc::UnboundedReceiver<SendCommand>>,
}

impl Rig {
    fn new() -> Self {
        let dir = crate::test_support::test_tempdir();
        let mut app = open_as(Me, &dir);
        send_directory(&mut app);
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (status, status_rx) = watch::channel(EngineStatus::Connected);
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let mut backend = NativeBackend::new();
        backend.engine = Some(ReceiveEngine::for_test(event_rx, status_rx, command_tx));
        Self {
            app,
            dir,
            backend,
            events: Some(event_tx),
            _status: status,
            commands: Some(command_rx),
        }
    }

    /// A rig whose `chat` has something for every [`Act`].
    fn seeded(chat: Chat) -> Self {
        let mut rig = Self::new();
        for (from, ts, message) in seed(chat) {
            rig.receive(&item(from, chat, ts, message));
        }
        rig.app.active_conversation = Some(chat.id());
        rig
    }

    fn receive(&mut self, item: &presage::model::messages::Received) {
        for event in map_received(item, Me.aci(), &Store::default()) {
            self.app.handle_signal_event(event);
        }
    }

    /// The engine says `event`.
    fn engine(&mut self, event: SignalEvent) {
        let journal_id = None;
        let events = self.events.as_ref().unwrap();
        events.send(EngineEvent { journal_id, event }).unwrap();
        assert!(self.backend.drain_events(&mut self.app));
    }

    async fn dispatch(&mut self, request: SendRequest) {
        self.backend.dispatch(&mut self.app, request).await;
    }

    /// The one command that is waiting for the engine.
    fn command(&mut self) -> Option<SendCommand> {
        self.commands.as_mut().unwrap().try_recv().ok()
    }

    async fn action(&mut self, request: SendRequest) -> send::OutgoingAction {
        self.dispatch(request).await;
        match self.command() {
            Some(SendCommand::Action(action)) => action,
            _ => panic!("no action for the engine: {}", self.app.status_message),
        }
    }

    async fn new_poll(&mut self, request: SendRequest) -> send::OutgoingPoll {
        self.dispatch(request).await;
        match self.command() {
            Some(SendCommand::PollCreate(poll)) => poll,
            _ => panic!("no poll for the engine: {}", self.app.status_message),
        }
    }

    /// What it shows now, and after a restart.
    fn state(&self) -> [Vec<String>; 2] {
        [shown(&self.app), shown(&open_as(Me, &self.dir))]
    }

    fn message(&self, chat: Chat, ts: i64) -> &DisplayMessage {
        let conv = &self.app.store.conversations[&chat.id()];
        &conv.messages[conv.find_msg_idx(ts).expect("the message")]
    }
}

fn seed(chat: Chat) -> Vec<(Who, u64, proto::DataMessage)> {
    let them = peer(chat);
    let options = ["Pizza", "Sushi", "Soup"];
    vec![
        (them, TEXT as u64, text("hello").0),
        (them, PINNED as u64, text("keep this").0),
        (them, T + 2500, pin(them, PINNED as u64, None).0),
        (them, THEIR_POLL as u64, poll("Lunch?", &options, true).0),
        (Me, OUR_POLL as u64, poll("Dinner?", &options, false).0),
    ]
}

/// What the user does, by the keys they use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    /// By the place of the duration in the list.
    Pin(i64, usize),
    Unpin(i64),
    Vote(i64, &'static [usize]),
    EndPoll(i64),
}
use Act::{EndPoll, Pin, Unpin, Vote};

const ACTS: [Act; 4] = [
    Pin(TEXT, 0),
    Unpin(PINNED),
    Vote(THEIR_POLL, &[0, 2]),
    EndPoll(OUR_POLL),
];

impl Act {
    fn request(self, app: &mut App) -> SendRequest {
        let (Pin(ts, _) | Unpin(ts) | Vote(ts, _) | EndPoll(ts)) = self;
        let conv = &app.store.conversations[app.active_conversation.as_ref().unwrap()];
        // Not the "pinned a message" of the same millisecond.
        let is_it = |m: &DisplayMessage| m.timestamp_ms == ts && !m.is_system;
        app.scroll.focused_index = conv.messages.iter().position(is_it);
        let request = match self {
            Pin(_, place) => {
                app.execute_action_by_hint(ActionMenuHint::PinToggle);
                app.pin_duration.index = place;
                app.handle_pin_duration_key(KeyCode::Enter)
            }
            Unpin(_) => app.execute_action_by_hint(ActionMenuHint::PinToggle),
            Vote(_, options) => {
                app.execute_action_by_hint(ActionMenuHint::Vote);
                let places = 0..app.poll_vote.selections.len();
                app.poll_vote.selections = places.map(|i| options.contains(&i)).collect();
                app.handle_poll_vote_key(KeyCode::Enter)
            }
            EndPoll(_) => app.execute_action_by_hint(ActionMenuHint::EndPoll),
        };
        request.unwrap_or_else(|| panic!("{self:?}: no request: {}", app.status_message))
    }

    /// How the status bar says that it didn't work, as with signal-cli.
    fn failed(self) -> &'static str {
        match self {
            Pin(..) => "Message not pinned",
            Unpin(_) => "Message not unpinned",
            Vote(..) => "Vote not sent, so it was undone",
            EndPoll(_) => "Poll not ended",
        }
    }
}

fn create_poll(app: &mut App) -> SendRequest {
    app.input.buffer = "/poll \"Where?\" \"Here\" \"There\" --single".to_string();
    app.input.cursor = app.input.buffer.len();
    app.handle_input().expect("a poll")
}

/// `check` runs with a manager on a store that looks linked.
async fn with_manager<T>(check: impl AsyncFnOnce(&super::guarded_store::Engine) -> T) -> T {
    let dir = tempfile::tempdir().unwrap();
    let store_file = linked_store(dir.path()).await;
    let identities = Arc::new(Identities::open(&store_file));
    let manager = send::load_manager(&store_file, identities).await.unwrap();
    let result = check(&manager).await;
    drop(manager);
    crate::instance_lock::release_for_process(&super::store::lock_file_for(&store_file));
    result
}

// --- the messages, and what others make of them ---

/// Who the message goes to, whose message it names, and the group it says
/// it is for, for people known by number, by uuid, and ourselves.
#[tokio::test]
async fn a_message_names_people_by_their_aci() {
    with_manager(async |manager| {
        for chat in CHATS {
            let mut rig = Rig::seeded(chat);
            for act in ACTS {
                let case = format!("{act:?} in {chat:?}");
                let request = act.request(&mut rig.app);
                let action = rig.action(request).await;
                let sent = send::prepare_action(manager, &action).await;
                let (to, message) = sent.unwrap_or_else(|e| panic!("{case}: {e}"));

                match (chat, to) {
                    (With(who), Destination::Person(id)) => {
                        assert_eq!(id.service_id_string(), who.aci(), "{case}");
                        assert_eq!(message.group_v2, None, "{case}");
                    }
                    (Chat::Group, Destination::Group(key)) => {
                        assert_eq!(key, MASTER_KEY, "{case}");
                        let context = message.group_v2.as_ref().unwrap();
                        assert_eq!(context.master_key.as_deref(), Some(&MASTER_KEY[..]));
                        assert_eq!(context.revision, Some(1), "{case}: the stored one");
                    }
                    other => panic!("{case}: {other:?}"),
                }
                let authors = [
                    message
                        .pin_message
                        .as_ref()
                        .map(|m| &m.target_author_aci_binary),
                    message
                        .unpin_message
                        .as_ref()
                        .map(|m| &m.target_author_aci_binary),
                    message
                        .poll_vote
                        .as_ref()
                        .map(|m| &m.target_author_aci_binary),
                ];
                let authors: Vec<_> = authors.into_iter().flatten().collect();
                match act {
                    EndPoll(_) => assert!(authors.is_empty() && message.poll_terminate.is_some()),
                    _ => assert_eq!(authors, [&Some(peer(chat).bytes())], "{case}"),
                }
                assert_eq!(message.timestamp, Some(action.timestamp_ms), "{case}");
            }
        }
    })
    .await;
}

/// A conversation as everyone in it should see it: its messages, and what
/// siggy says about pins, without the name of who did it.
fn conversation(app: &App, id: &str) -> (Vec<String>, Vec<String>) {
    let conv = &app.store.conversations[id];
    let (rows, messages): (Vec<_>, Vec<_>) = conv.messages.iter().partition(|m| m.is_system);
    let messages = messages.into_iter().map(|m| {
        let mut votes: Vec<_> = m.poll_votes.iter().collect();
        votes.sort_by(|a, b| a.voter.cmp(&b.voter));
        let votes: Vec<_> = votes
            .iter()
            .map(|v| (&v.voter, &v.option_indexes, v.vote_count))
            .collect();
        format!(
            "{} {:?} pinned={} poll={:?} votes={votes:?}",
            m.timestamp_ms, m.body, m.is_pinned, m.poll_data
        )
    });
    let what = |body: &str| body.split_once(' ').unwrap().1.to_string();
    (
        messages.collect(),
        rows.iter().map(|m| what(&m.body)).collect(),
    )
}

/// Everything siggy sends about pins and polls, as our contact, a group
/// member or (in Note to Self) our phone gets it: they see what we see, now
/// and after a restart.
#[tokio::test]
async fn others_see_what_we_did() {
    with_manager(async |manager| {
        for chat in CHATS {
            let case = format!("{chat:?}");
            let mut rig = Rig::seeded(chat);
            let them = peer(chat);
            let their_dir = crate::test_support::test_tempdir();
            let mut theirs = open_as(them, &their_dir);
            send_directory(&mut theirs);
            let their_chat = match chat {
                With(_) => With(Me),
                Chat::Group => Chat::Group,
            };
            // From us, what they sent themselves being their transcript.
            let deliver = |app: &mut App, from: Who, ts: u64, message: proto::DataMessage| {
                let to = (chat != Chat::Group).then_some(Me);
                let item = match from == them {
                    true => received(them, ts, sent_transcript(to, message)),
                    false => received(from, ts, message),
                };
                let events = map_received(&item, them.aci(), &Store::default());
                assert_eq!(events.len(), 1, "one message makes one event");
                for event in events {
                    app.handle_signal_event(event);
                }
            };
            for (from, ts, mut message) in seed(chat) {
                message.timestamp = Some(ts);
                if chat == Chat::Group {
                    message = with_group_context(message, &MASTER_KEY, 1);
                }
                deliver(&mut theirs, from, ts, message);
            }

            let request = create_poll(&mut rig.app);
            let poll = rig.new_poll(request).await;
            let (_, message) = send::prepare_poll(manager, &poll).await.unwrap();
            let new_poll = poll.timestamp_ms as i64;
            rig.engine(SignalEvent::SendTimestamp {
                token: poll.token,
                server_ts: new_poll,
            });
            deliver(&mut theirs, Me, poll.timestamp_ms, message);

            let acts = [
                Pin(TEXT, 0),
                Unpin(PINNED),
                Pin(PINNED, 1),
                Pin(new_poll, 2),
                Vote(THEIR_POLL, &[0, 2]),
                Vote(THEIR_POLL, &[1]),
                Vote(new_poll, &[1]),
                Vote(OUR_POLL, &[0]),
                EndPoll(OUR_POLL),
            ];
            for act in acts {
                let request = act.request(&mut rig.app);
                let action = rig.action(request).await;
                let (_, message) = send::prepare_action(manager, &action).await.unwrap();
                let (token, error) = (action.token, None);
                rig.engine(SignalEvent::RequestFinished { token, error });
                assert!(
                    rig.app.pending.undos.is_empty(),
                    "{case}: {act:?} is settled"
                );
                deliver(&mut theirs, Me, action.timestamp_ms, message);
            }

            let (ours, their_id) = (chat.id(), their_chat.id());
            let expected = conversation(&rig.app, &ours);
            assert_eq!(
                expected.1,
                ["pinned", "pinned", "unpinned", "pinned", "pinned"]
                    .map(|w| format!("{w} a message")),
                "{case}: the one in the seed and ours"
            );
            assert!(expected.0[0].contains("pinned=true"), "{case}");
            assert_eq!(conversation(&theirs, &their_id), expected, "{case}: live");
            assert_eq!(pin_hours(&rig.dir), pin_hours(&their_dir), "{case}: pins");
            let hours: Vec<_> = pin_hours(&rig.dir).into_iter().map(|(_, h)| h).collect();
            assert_eq!(hours, [-1, 24, 7 * 24], "{case}: as chosen from the list");
            drop(theirs);
            for (app, id) in [
                (open_as(Me, &rig.dir), &ours),
                (open_as(them, &their_dir), &their_id),
            ] {
                assert_eq!(conversation(&app, id), expected, "{case}: after a restart");
            }
        }
    })
    .await;
}

/// The server sends nothing back to the device that sent it. If our own
/// message came anyway, as a transcript, polls and votes stay as they are.
#[tokio::test]
async fn our_own_polls_and_votes_are_not_doubled_by_a_transcript() {
    with_manager(async |manager| {
        for chat in CHATS {
            let mut rig = Rig::seeded(chat);
            let request = create_poll(&mut rig.app);
            let poll = rig.new_poll(request).await;
            let (_, message) = send::prepare_poll(manager, &poll).await.unwrap();
            rig.engine(SignalEvent::SendTimestamp {
                token: poll.token,
                server_ts: poll.timestamp_ms as i64,
            });
            let mut echoes = vec![(poll.timestamp_ms, message)];
            for act in [Vote(THEIR_POLL, &[1]), EndPoll(OUR_POLL)] {
                let request = act.request(&mut rig.app);
                let action = rig.action(request).await;
                let (_, message) = send::prepare_action(manager, &action).await.unwrap();
                let (token, error) = (action.token, None);
                rig.engine(SignalEvent::RequestFinished { token, error });
                echoes.push((action.timestamp_ms, message));
            }
            let before = rig.state();
            for (ts, message) in echoes {
                rig.receive(&item(Me, chat, ts, message));
            }
            assert_eq!(rig.state(), before, "{chat:?}");
        }
    })
    .await;
}

// --- how a send ends ---

/// Undone and said so: no engine, an engine that has stopped, one that stops
/// before it answers, and one that says no.
#[tokio::test]
async fn a_failed_action_is_undone() {
    for chat in CHATS {
        for act in ACTS {
            for why in [
                "not connected",
                "native engine stopped",
                "the native engine stopped",
                "Signal said no",
            ] {
                let case = format!("{act:?} in {chat:?}: {why}");
                let mut rig = Rig::seeded(chat);
                let before = rig.state();
                let request = act.request(&mut rig.app);
                assert_ne!(rig.state()[0], before[0], "{case}: shows at once");
                match why {
                    "not connected" => rig.backend.engine = None,
                    "native engine stopped" => rig.commands = None,
                    _ => {}
                }
                rig.dispatch(request).await;
                match why {
                    "the native engine stopped" => {
                        rig.events = None;
                        rig.backend.drain_events(&mut rig.app);
                    }
                    "Signal said no" => {
                        let Some(SendCommand::Action(action)) = rig.command() else {
                            panic!("{case}: no command");
                        };
                        let error = Some(why.to_string());
                        let token = action.token;
                        rig.engine(SignalEvent::RequestFinished { token, error });
                    }
                    _ => {}
                }
                assert_eq!(rig.state(), before, "{case}");
                assert_eq!(rig.app.status_message, format!("{}: {why}", act.failed()));
                assert!(rig.app.pending.undos.is_empty(), "{case}");
            }
        }
    }
}

/// It shows at once, "you pinned a message" only once it is sent.
#[tokio::test]
async fn an_action_waits_for_its_answer() {
    for act in ACTS {
        let mut rig = Rig::seeded(With(Alice));
        let request = act.request(&mut rig.app);
        let shows = rig.state();
        let action = rig.action(request).await;
        assert_eq!(rig.state(), shows, "{act:?}: on its way");
        assert!(rig.app.pending.sends.is_empty(), "{act:?}: not a message");

        let (token, error) = (action.token, None);
        rig.engine(SignalEvent::RequestFinished { token, error });
        let rows = |state: &[Vec<String>; 2]| state.each_ref().map(Vec::len);
        let row = usize::from(matches!(act, Pin(..) | Unpin(_)));
        assert_eq!(rows(&rig.state()), rows(&shows).map(|n| n + row), "{act:?}");
        assert!(rig.app.pending.undos.is_empty());
    }
}

/// It went out after siggy had given up on it. Everyone has it, so it shows
/// again, as if another device of ours had done it.
#[tokio::test]
async fn a_late_success_shows_the_action_again() {
    for chat in CHATS {
        // One that ends as well, for its duration.
        for act in ACTS.into_iter().chain([Pin(TEXT, 1)]) {
            let finish = async |late: bool| {
                let mut rig = Rig::seeded(chat);
                let request = act.request(&mut rig.app);
                let action = rig.action(request).await;
                let token = action.token.clone();
                let error = late.then(|| "no answer".to_string());
                rig.engine(SignalEvent::RequestFinished { token, error });
                if late {
                    rig.engine(*action.again);
                }
                (rig.state(), pin_hours(&rig.dir))
            };
            assert_eq!(
                finish(true).await,
                finish(false).await,
                "{act:?} in {chat:?}"
            );
        }
    }
}

/// Run the real send loop on what the engine was asked.
fn run(rig: &mut Rig, store_file: PathBuf) {
    let commands = rig.commands.take().unwrap();
    let events = rig.events.clone().unwrap();
    // The loop ends once all it was asked has been taken.
    let engine = rig.backend.engine.as_mut().unwrap();
    engine.commands = mpsc::unbounded_channel().0;
    let silent = engine.silent.clone();
    // presage's futures need the engine thread's stack.
    let engine = EngineThread::spawn("test-send", move || async move {
        let (tx, mut answers) = mpsc::unbounded_channel();
        let identities = Arc::new(Identities::open(&store_file));
        send::run_send_loop(store_file, commands, tx, identities, silent).await;
        while let Some(answer) = answers.recv().await {
            events.send(answer).ok().unwrap();
        }
    });
    engine.unwrap().join().unwrap();
    rig.backend.drain_events(&mut rig.app);
}

/// The real send loop: people and groups that aren't in the store, and a
/// store that can't be read. Every request is answered, and undone.
#[tokio::test]
async fn what_the_engine_cannot_address_is_undone() {
    let dir = tempfile::tempdir().unwrap();
    let store_file = linked_store(dir.path()).await;
    let broken = dir.path().join("broken.sqlite");
    std::fs::write(&broken, b"this is not a sqlite database").unwrap();

    // Checked first, so that a mistake can't get as far as the network.
    let identities = Arc::new(Identities::open(&store_file));
    let manager = send::load_manager(&store_file, identities).await.unwrap();

    const NO_AUTHOR: &str = "no Signal identity for the message's author";
    const NO_PERSON: &str = "no Signal identity for this conversation";
    // How the request is spoiled, and what siggy then says.
    let unknown_group = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    for (file, chat, act, author, conv, why) in [
        (
            &store_file,
            With(Alice),
            Pin(TEXT, 0),
            STRANGER,
            "",
            NO_AUTHOR,
        ),
        (
            &store_file,
            Chat::Group,
            Unpin(PINNED),
            STRANGER,
            "",
            NO_AUTHOR,
        ),
        (
            &store_file,
            Chat::Group,
            Vote(THEIR_POLL, &[0]),
            STRANGER,
            "",
            NO_AUTHOR,
        ),
        (
            &store_file,
            With(Alice),
            Vote(THEIR_POLL, &[0]),
            "Alice",
            "",
            NO_AUTHOR,
        ),
        (
            &store_file,
            With(Alice),
            Pin(TEXT, 0),
            "",
            STRANGER,
            NO_PERSON,
        ),
        (
            &store_file,
            With(Alice),
            EndPoll(OUR_POLL),
            "",
            STRANGER,
            NO_PERSON,
        ),
        (
            &store_file,
            Chat::Group,
            EndPoll(OUR_POLL),
            "",
            unknown_group,
            "group not found",
        ),
        (&broken, With(Alice), Pin(TEXT, 0), "", "", ""),
        (&broken, With(Alice), Vote(THEIR_POLL, &[0]), "", "", ""),
    ] {
        let case = format!("{act:?} in {chat:?}: {why}");
        let mut rig = Rig::seeded(chat);
        let before = rig.state();
        let request = act.request(&mut rig.app);
        let mut action = rig.action(request).await;
        if !author.is_empty() {
            match &mut action.action {
                Action::Pin { author: a, .. }
                | Action::Unpin { author: a, .. }
                | Action::Vote { author: a, .. } => *a = author.to_string(),
                Action::EndPoll { .. } => unreachable!(),
            }
        }
        if !conv.is_empty() {
            action.conv_id = conv.to_string();
        }
        if !why.is_empty() {
            let prepared = send::prepare_action(&manager, &action).await;
            assert_eq!(prepared.map(drop), Err(why), "{case}");
        }
        let engine = rig.backend.engine.as_ref().unwrap();
        assert!(engine.commands.send(SendCommand::Action(action)).is_ok());
        run(&mut rig, file.clone());

        assert_eq!(rig.state(), before, "{case}");
        let status = &rig.app.status_message;
        assert!(status.starts_with(act.failed()), "{case}: {status}");
        assert!(status.contains(why), "{case}: {status}");
        assert!(rig.app.pending.undos.is_empty(), "{case}");
    }

    for (file, chat, conv, why) in [
        (&store_file, With(Alice), STRANGER, NO_PERSON),
        (&store_file, Chat::Group, unknown_group, "group not found"),
        (&broken, With(Alice), "", ""),
    ] {
        let mut rig = Rig::seeded(chat);
        let request = create_poll(&mut rig.app);
        let mut poll = rig.new_poll(request).await;
        if !conv.is_empty() {
            poll.recipient = conv.to_string();
        }
        if !why.is_empty() {
            let prepared = send::prepare_poll(&manager, &poll).await;
            assert_eq!(prepared.map(drop), Err(why));
        }
        let engine = rig.backend.engine.as_ref().unwrap();
        assert!(engine.commands.send(SendCommand::PollCreate(poll)).is_ok());
        run(&mut rig, file.clone());
        assert_new_poll(&rig, chat, MessageStatus::Failed);
        assert!(rig.app.status_message.contains(why));
    }
    drop(manager);
    for file in [&store_file, &broken] {
        crate::instance_lock::release_for_process(&super::store::lock_file_for(file));
    }
}

/// The same for a message and an edit, which say why (#1008).
#[tokio::test]
async fn a_message_the_engine_cannot_address_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let store_file = linked_store(dir.path()).await;
    for (chat, unknown, why) in [
        (
            With(Alice),
            STRANGER,
            "no Signal identity for this conversation",
        ),
        (Chat::Group, "AAAA", "group not found"),
    ] {
        for (kind, what) in [(Kind::Text, "Message"), (Kind::Edit, "Edit")] {
            let mut rig = Rig::seeded(chat);
            let mut command = kind.send(&mut rig, chat).await;
            match &mut command {
                SendCommand::Message { recipient, .. } => *recipient = unknown.to_string(),
                SendCommand::GroupMessage { group_id, .. } => *group_id = unknown.to_string(),
                SendCommand::Edit(edit) => edit.recipient = unknown.to_string(),
                _ => unreachable!(),
            }
            let engine = rig.backend.engine.as_ref().unwrap();
            assert!(engine.commands.send(command).is_ok());
            run(&mut rig, store_file.clone());
            assert_eq!(rig.app.status_message, format!("{what} not sent: {why}"));
            assert!(rig.app.pending.sends.is_empty());
        }
    }
    crate::instance_lock::release_for_process(&super::store::lock_file_for(&store_file));
}

// --- whom a send reached (#1008) ---

/// What is sent like a message, and tracked by its token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Poll,
    Edit,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Text, Kind::Poll, Kind::Edit];

    /// Send it from the composer. Returns what the engine is asked.
    async fn send(self, rig: &mut Rig, chat: Chat) -> SendCommand {
        let compose = |app: &mut App, text: &str| {
            app.active_conversation = Some(chat.id());
            app.input.buffer = text.to_string();
            app.input.cursor = text.len();
            app.handle_input().expect("a request")
        };
        let request = match self {
            Kind::Text => compose(&mut rig.app, "hi"),
            Kind::Poll => create_poll(&mut rig.app),
            Kind::Edit => {
                let first = compose(&mut rig.app, "helo");
                rig.dispatch(first).await;
                let (token, ts) = tracked(&rig.command().expect("a message"));
                rig.engine(SignalEvent::SendTimestamp {
                    token,
                    server_ts: ts as i64,
                });
                let conv = &rig.app.store.conversations[&chat.id()];
                rig.app.scroll.focused_index = conv.messages.iter().position(|m| m.body == "helo");
                rig.app.execute_action_by_hint(ActionMenuHint::Edit);
                compose(&mut rig.app, "hello")
            }
        };
        rig.dispatch(request).await;
        rig.command().expect("a command")
    }

    /// Check that it is on its way out, sent or failed: its status, or for
    /// an edit which text shows. Live, and after a restart.
    fn assert_shows(self, rig: &Rig, chat: Chat, status: MessageStatus, case: &str) {
        for (app, when) in [(&rig.app, "live"), (&open_as(Me, &rig.dir), "restarted")] {
            let row = app.store.conversations[&chat.id()].messages.last().unwrap();
            let shown = (row.body.as_str(), row.status);
            let failed = status == MessageStatus::Failed;
            match self {
                Kind::Text => assert_eq!(shown, ("hi", Some(status)), "{case}, {when}"),
                Kind::Poll => assert_eq!(row.status, Some(status), "{case}, {when}"),
                Kind::Edit if failed => assert_eq!(row.body, "helo", "{case}, {when}"),
                Kind::Edit => assert_eq!(shown, ("hello", Some(status)), "{case}, {when}"),
            }
        }
    }
}

fn tracked(command: &SendCommand) -> (SendToken, u64) {
    let (token, ts) = match command {
        SendCommand::Message {
            token,
            timestamp_ms,
            ..
        }
        | SendCommand::GroupMessage {
            token,
            timestamp_ms,
            ..
        } => (token, timestamp_ms),
        SendCommand::PollCreate(poll) => (&poll.token, &poll.timestamp_ms),
        SendCommand::Edit(edit) => (&edit.token, &edit.timestamp_ms),
        _ => panic!("not tracked"),
    };
    (token.clone(), *ts)
}

/// presage answers the send of `command`, maybe long after siggy asked.
async fn answer(rig: &mut Rig, command: &SendCommand, outcome: Result<(), Missed>, late: bool) {
    let (token, ts) = tracked(command);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let quick = Duration::from_millis(5);
    let send = async {
        if late {
            tokio::time::sleep(quick * 10).await;
        }
        outcome
    };
    send::drive_send_within(quick, send, token, ts, tx).await;
    let mut overdue = false;
    while let Some(answer) = rx.recv().await {
        overdue |= matches!(answer.event, SignalEvent::SendOverdue { .. });
        rig.engine(answer.event);
    }
    assert_eq!(overdue, late);
    assert!(rig.app.pending.sends.is_empty() && rig.app.pending.edits.is_empty());
}

/// Alice and Carol are the members, each with a result.
fn members(alice: Got, carol: Got) -> Results<()> {
    let result = |who, got| {
        let result = match got {
            Got::It => Ok(()),
            Got::Nothing => Err(delivery::offline()),
            Got::Left => Err(delivery::gone(who)),
        };
        (delivery::id(who), result)
    };
    vec![result(Alice, alice), result(Carol, carol)]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Got {
    It,
    Nothing,
    /// Has left Signal.
    Left,
}

/// Messages, polls and edits: in time and late.
#[tokio::test]
async fn a_group_message_that_missed_someone_is_sent_and_says_whom() {
    let carol = Carol.key();
    for kind in Kind::ALL {
        for (alice, carols, status) in [
            (Got::It, Got::It, String::new()),
            (Got::It, Got::Left, String::new()),
            (
                Got::Nothing,
                Got::It,
                "Not delivered to 1 of 2: Signal could not be reached for Alice".to_string(),
            ),
            (
                Got::It,
                Got::Nothing,
                format!("Not delivered to 1 of 2: Signal could not be reached for {carol}"),
            ),
        ] {
            for late in [false, true] {
                let case = format!("{kind:?}, {alice:?}, {carols:?}, late {late}");
                let mut rig = Rig::seeded(Chat::Group);
                let command = kind.send(&mut rig, Chat::Group).await;
                rig.app.status_message.clear();
                let outcome = delivery::outcome(Ok(members(alice, carols))).await;
                answer(&mut rig, &command, outcome, late).await;

                kind.assert_shows(&rig, Chat::Group, MessageStatus::Sent, &case);
                if !(late && status.is_empty()) {
                    assert_eq!(rig.app.status_message, status, "{case}");
                }

                // Those who have it say so, about an edit by its own time.
                let (_, ts) = tracked(&command);
                rig.engine(SignalEvent::ReceiptReceived {
                    sender: Alice.key().to_string(),
                    receipt_type: ReceiptKind::Delivery,
                    timestamps: vec![ts as i64],
                });
                kind.assert_shows(&rig, Chat::Group, MessageStatus::Delivered, &case);
            }
        }
    }
}

#[tokio::test]
async fn a_group_message_nobody_got_has_failed() {
    let everyone_left = format!("not on Signal any more: Alice and {}", Carol.key());
    for kind in Kind::ALL {
        for (sent, why) in [
            (Ok(members(Got::Left, Got::Left)), everyone_left.as_str()),
            (
                Err(delivery::offline().into()),
                "Signal could not be reached for them",
            ),
        ] {
            let mut rig = Rig::seeded(Chat::Group);
            let command = kind.send(&mut rig, Chat::Group).await;
            let outcome = delivery::outcome(sent).await;
            answer(&mut rig, &command, outcome, false).await;
            kind.assert_shows(&rig, Chat::Group, MessageStatus::Failed, why);
            let what = if kind == Kind::Edit {
                "Edit"
            } else {
                "Message"
            };
            assert_eq!(rig.app.status_message, format!("{what} not sent: {why}"));
        }
    }
}

/// Nobody is missed in a group without other members, or in Note to Self.
#[tokio::test]
async fn a_message_only_we_get_is_sent() {
    for kind in Kind::ALL {
        for chat in [Chat::Group, With(Me)] {
            let mut rig = Rig::seeded(chat);
            let command = kind.send(&mut rig, chat).await;
            rig.app.status_message.clear();
            let outcome = match chat {
                Chat::Group => delivery::outcome(Ok(Vec::new())).await,
                With(_) => super::delivery::to_person(Ok(()), Me.key()),
            };
            answer(&mut rig, &command, outcome, false).await;
            kind.assert_shows(&rig, chat, MessageStatus::Sent, "alone");
            assert_eq!(rig.app.status_message, "");
        }
    }
}

#[tokio::test]
async fn a_direct_message_says_why_it_failed() {
    for (error, why) in [
        (
            delivery::offline(),
            "Signal could not be reached for Alice".to_string(),
        ),
        (
            delivery::gone(Alice),
            "not on Signal any more: Alice".to_string(),
        ),
        (
            MessageSenderError::MaximumRetriesLimitExceeded,
            "libsignal-service sending error: Exceeded maximum number of retries".to_string(),
        ),
    ] {
        let mut rig = Rig::seeded(With(Alice));
        let command = Kind::Text.send(&mut rig, With(Alice)).await;
        let outcome = super::delivery::to_person::<()>(Err(error.into()), Alice.key());
        answer(&mut rig, &command, outcome, false).await;
        Kind::Text.assert_shows(&rig, With(Alice), MessageStatus::Failed, &why);
        assert_eq!(rig.app.status_message, format!("Message not sent: {why}"));
    }
}

/// This build can neither trust a safety number nor answer a captcha, and it
/// is not signal-cli that sends.
#[tokio::test]
async fn a_missed_member_is_not_blamed_on_signal_cli() {
    let token = String::new();
    let options = Vec::new();
    for (error, why) in [
        (
            MessageSenderError::UntrustedIdentity {
                address: delivery::id(Alice),
            },
            "the safety number of Alice changed. \
             Compare it in /verify, or choose there to send anyway",
        ),
        (
            MessageSenderError::ProofRequired { token, options },
            "Signal asks for a captcha",
        ),
        (
            MessageSenderError::MaximumRetriesLimitExceeded,
            "siggy could not send it to Alice",
        ),
    ] {
        let mut rig = Rig::seeded(Chat::Group);
        let command = Kind::Text.send(&mut rig, Chat::Group).await;
        let results = vec![
            (delivery::id(Alice), Err(error)),
            (delivery::id(Carol), Ok(())),
        ];
        let outcome = delivery::outcome(Ok(results)).await;
        answer(&mut rig, &command, outcome, false).await;
        let status = format!("Not delivered to 1 of 2: {why}");
        assert_eq!(rig.app.status_message, status);
    }
}

/// Pins, votes and poll ends stay as long as one person got them. As with
/// signal-cli, whose answer is then a success, nothing is said about it.
#[tokio::test]
async fn an_action_that_reached_someone_stays() {
    for act in ACTS {
        let finish = async |alice: Got, carol: Got, late: bool| {
            let mut rig = Rig::seeded(Chat::Group);
            let before = rig.state();
            let request = act.request(&mut rig.app);
            let action = rig.action(request).await;
            let outcome = delivery::outcome(Ok(members(alice, carol))).await;
            let (tx, mut rx) = mpsc::unbounded_channel();
            let quick = Duration::from_millis(5);
            let send = async {
                if late {
                    tokio::time::sleep(quick * 10).await;
                }
                to_anyone(outcome)
            };
            send::drive_action(send, action, &tx, quick).await;
            drop(tx);
            while let Some(answer) = rx.recv().await {
                rig.engine(answer.event);
            }
            assert!(rig.app.pending.undos.is_empty());
            (rig.state() == before, rig.state(), rig.app.status_message)
        };
        let (_, sent, said) = finish(Got::It, Got::It, false).await;
        for partly in [(Got::Nothing, Got::It), (Got::It, Got::Left)] {
            let (undone, state, status) = finish(partly.0, partly.1, false).await;
            assert!(!undone, "{act:?}, {partly:?}");
            assert_eq!((&state, &status), (&sent, &said), "{act:?}, {partly:?}");
            let (_, state, _) = finish(partly.0, partly.1, true).await;
            assert_eq!(state, sent, "{act:?}, {partly:?}, late");
        }
        let (undone, _, status) = finish(Got::Left, Got::Left, false).await;
        assert!(undone, "{act:?}: nobody got it");
        let why = "nobody else in the group could be reached";
        assert_eq!(status, format!("{}: {why}", act.failed()));
    }
}

// --- a new poll is a message ---

/// The newest message is our new poll, with `status`, also after a restart
/// (where one that was still being sent has failed).
fn assert_new_poll(rig: &Rig, chat: Chat, status: MessageStatus) {
    let reloaded = open_as(Me, &rig.dir);
    let after = match status {
        MessageStatus::Sending => MessageStatus::Failed,
        other => other,
    };
    for (app, status) in [(&rig.app, status), (&reloaded, after)] {
        let row = app.store.conversations[&chat.id()].messages.last().unwrap();
        assert_eq!(row.poll_data.as_ref().unwrap().question, "Where?");
        assert_eq!(row.status, Some(status), "{chat:?}");
    }
    if status != MessageStatus::Sending {
        assert!(rig.app.pending.sends.is_empty(), "{chat:?}: settled");
    }
}

#[tokio::test]
async fn a_new_poll_has_a_status_like_a_message() {
    for chat in CHATS {
        let mut rig = Rig::seeded(chat);
        let request = create_poll(&mut rig.app);
        let poll = rig.new_poll(request).await;
        assert_eq!(
            (&poll.recipient, poll.is_group),
            (&chat.id(), chat == Chat::Group)
        );
        assert_eq!(poll.token.to_string(), poll.timestamp_ms.to_string());
        assert_new_poll(&rig, chat, MessageStatus::Sending);

        let server_ts = poll.timestamp_ms as i64;
        let token = poll.token;
        rig.engine(SignalEvent::SendTimestamp { token, server_ts });
        assert_new_poll(&rig, chat, MessageStatus::Sent);
        rig.engine(SignalEvent::ReceiptReceived {
            sender: peer(chat).key().to_string(),
            receipt_type: ReceiptKind::Delivery,
            timestamps: vec![server_ts],
        });
        assert_new_poll(&rig, chat, MessageStatus::Delivered);
    }
}

#[tokio::test]
async fn a_new_poll_that_is_not_sent_has_failed() {
    for (how, status) in [
        ("no engine", "poll error: not connected"),
        ("stopped before", "poll error: native engine stopped"),
        (
            "stopped after",
            "Message not sent: the native engine stopped",
        ),
        ("refused", "Message not sent: Signal said no"),
    ] {
        let mut rig = Rig::seeded(With(Alice));
        let request = create_poll(&mut rig.app);
        match how {
            "no engine" => rig.backend.engine = None,
            "stopped before" => rig.commands = None,
            _ => {}
        }
        rig.dispatch(request).await;
        match how {
            "stopped after" => {
                assert_new_poll(&rig, With(Alice), MessageStatus::Sending);
                rig.events = None;
                rig.backend.drain_events(&mut rig.app);
            }
            "refused" => {
                let Some(SendCommand::PollCreate(poll)) = rig.command() else {
                    panic!("no command");
                };
                let token = poll.token;
                let error = Some("Signal said no".to_string());
                let why = crate::signal::types::SendFailure {
                    error,
                    ..Default::default()
                };
                rig.engine(SignalEvent::SendFailed { token, why });
            }
            _ => {}
        }
        assert_new_poll(&rig, With(Alice), MessageStatus::Failed);
        assert_eq!(rig.app.status_message, status, "{how}");
    }
}

// --- what is refused before it is sent ---

/// signal-cli's limits (SendPollCreateCommand), in its words.
#[tokio::test]
async fn a_poll_signal_cli_refuses_is_not_sent() {
    let options = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
    // Its lengths are in UTF-16 units: an emoji is two.
    let long = "\u{1F389}".repeat(50);
    let cases = [
        (
            " ".to_string(),
            options(2),
            Some("Poll question must not be empty"),
        ),
        (
            "?".repeat(201),
            options(2),
            Some("Poll question exceeds the maximum length of 200 characters"),
        ),
        ("?".repeat(200), options(10), None),
        (
            "?".into(),
            options(1),
            Some("Poll needs at least two options"),
        ),
        (
            "?".into(),
            options(11),
            Some("Poll cannot have more than 10 options"),
        ),
        (
            "?".into(),
            vec!["a".into(), String::new()],
            Some("Poll options must not be empty"),
        ),
        ("?".into(), vec!["a".into(), long.clone()], None),
        (
            "?".into(),
            vec!["a".into(), format!("{long}!")],
            Some("exceeds the maximum length of 100 characters"),
        ),
    ];
    for (new_question, new_options, refusal) in cases {
        let mut rig = Rig::seeded(With(Alice));
        let mut request = create_poll(&mut rig.app);
        if let SendRequest::PollCreate {
            question, options, ..
        } = &mut request
        {
            *question = new_question;
            *options = new_options;
        }
        rig.dispatch(request).await;
        assert_eq!(rig.command().is_none(), refusal.is_some(), "{refusal:?}");
        if let Some(refusal) = refusal {
            assert_new_poll(&rig, With(Alice), MessageStatus::Failed);
            let status = &rig.app.status_message;
            assert!(status.starts_with("Message not sent: Poll "), "{status}");
            assert!(status.ends_with(refusal), "{status}");
        }
    }
}

/// Numbers that the message has no place for, and options the poll doesn't
/// have.
#[tokio::test]
async fn an_action_the_wire_cannot_carry_is_undone() {
    type Spoil = fn(&mut SendRequest);
    let cases: [(Act, Spoil, &str); 8] = [
        (Pin(TEXT, 0), |r| target(r, 0), "invalid target message"),
        (Unpin(PINNED), |r| target(r, -1), "invalid target message"),
        (
            EndPoll(OUR_POLL),
            |r| target(r, 0),
            "invalid target message",
        ),
        (Pin(TEXT, 0), |r| duration(r, i64::MAX), "invalid duration"),
        (
            Vote(THEIR_POLL, &[0]),
            |r| vote(r, &[3], 1),
            "the poll has no such option",
        ),
        (
            Vote(THEIR_POLL, &[0]),
            |r| vote(r, &[0, -1], 1),
            "the poll has no such option",
        ),
        (
            Vote(THEIR_POLL, &[0]),
            |r| vote(r, &[0], -1),
            "invalid vote count",
        ),
        (
            Vote(THEIR_POLL, &[0]),
            |r| vote(r, &[0], 1 << 32),
            "invalid vote count",
        ),
    ];
    fn target(request: &mut SendRequest, ts: i64) {
        match request {
            SendRequest::Pin {
                target_timestamp, ..
            }
            | SendRequest::Unpin {
                target_timestamp, ..
            } => *target_timestamp = ts,
            SendRequest::PollTerminate { poll_timestamp, .. } => *poll_timestamp = ts,
            _ => unreachable!(),
        }
    }
    fn duration(request: &mut SendRequest, seconds: i64) {
        if let SendRequest::Pin { pin_duration, .. } = request {
            *pin_duration = seconds;
        }
    }
    fn vote(request: &mut SendRequest, options: &[i64], count: i64) {
        if let SendRequest::PollVote {
            option_indexes,
            vote_count,
            ..
        } = request
        {
            *option_indexes = options.to_vec();
            *vote_count = count;
        }
    }
    for (act, spoil, why) in cases {
        let mut rig = Rig::seeded(With(Alice));
        let before = rig.state();
        let mut request = act.request(&mut rig.app);
        spoil(&mut request);
        rig.dispatch(request).await;
        assert!(rig.command().is_none(), "{act:?}: {why}");
        assert_eq!(rig.app.status_message, format!("{}: {why}", act.failed()));
        // A pin or an end that names no message can't be found to undo it.
        if why != "invalid target message" {
            assert_eq!(rig.state(), before, "{act:?}: {why}");
        }
    }
}

// --- the count of a vote ---

/// As with signal-cli (`every_new_vote_raises_the_count`): one more than the
/// highest of ours, from here (failed ones too) or from the phone.
#[tokio::test]
async fn every_new_vote_raises_the_count() {
    let chat = With(Alice);
    let mut rig = Rig::seeded(chat);
    let mut counts = Vec::new();
    let mut cast = async |rig: &mut Rig, error: Option<&str>| {
        let request = Vote(THEIR_POLL, &[0]).request(&mut rig.app);
        let action = rig.action(request).await;
        let Action::Vote { count, .. } = action.action else {
            panic!("not a vote");
        };
        counts.push(count);
        let (token, error) = (action.token, error.map(str::to_string));
        rig.engine(SignalEvent::RequestFinished { token, error });
    };
    cast(&mut rig, None).await;
    cast(&mut rig, Some("no")).await;
    cast(&mut rig, None).await;
    let vote = proto::data_message::PollVote {
        target_author_aci_binary: Some(Alice.bytes()),
        target_sent_timestamp: Some(THEIR_POLL as u64),
        option_indexes: vec![1],
        vote_count: Some(7),
    };
    let phone = proto::DataMessage {
        poll_vote: Some(vote),
        ..Default::default()
    };
    rig.receive(&item(Me, chat, T + 9000, phone));
    cast(&mut rig, None).await;
    assert_eq!(counts, [1, 2, 3, 8]);
    assert_eq!(rig.message(chat, THEIR_POLL).poll_votes[0].vote_count, 8);
}
