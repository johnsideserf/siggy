use super::*;
use crate::db::{Database, PinChange, RowAuthor};
use crate::signal::types::{
    Attachment, Contact, Group, IdentityInfo, Mention, PollData, PollOption, ReceiptKind,
    SendToken, SignalEvent, SignalMessage, StyleType, TextStyle, TrustLevel, UserStatus,
};
use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use rstest::{fixture, rstest};

#[fixture]
fn app() -> App {
    let config_path = crate::test_support::test_tempdir().join("config.toml");
    let db = Database::open_in_memory().unwrap();
    let mut app = App::new("+10000000000".to_string(), db, &config_path);
    app.set_connected();
    app
}

// --- Contacts/groups only populate the name lookup, not the sidebar ---

#[rstest]
fn contact_list_does_not_create_conversations(mut app: App) {
    assert!(app.store.conversations.is_empty());

    app.handle_signal_event(SignalEvent::ContactList(vec![
        Contact {
            number: Some("+1".to_string()),
            name: Some("Alice".to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
        Contact {
            number: Some("+2".to_string()),
            name: Some("Bob".to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
    ]));

    // No conversations created — only name lookup populated
    assert!(app.store.conversations.is_empty());
    assert!(app.store.conversation_order.is_empty());
    assert_eq!(app.store.contact_names["+1"], "Alice");
    assert_eq!(app.store.contact_names["+2"], "Bob");
}

#[rstest]
fn group_list_creates_conversations(mut app: App) {
    app.handle_signal_event(SignalEvent::GroupList(vec![
        Group {
            id: "g1".to_string(),
            name: "Family".to_string(),
            members: vec![],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
        Group {
            id: "g2".to_string(),
            name: "Work".to_string(),
            members: vec![],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    ]));

    // Groups always create conversations (you're a member)
    assert_eq!(app.store.conversations.len(), 2);
    assert_eq!(app.store.conversations["g1"].name, "Family");
    assert_eq!(app.store.conversations["g2"].name, "Work");
    assert!(app.store.conversations["g1"].is_group);
    assert_eq!(app.store.contact_names["g1"], "Family");
}

fn listed_group(id: &str, name: &str) -> Group {
    Group {
        id: id.to_string(),
        name: name.to_string(),
        members: vec![],
        member_uuids: vec![],
        expiration_timer: None,
        is_member: true,
    }
}

/// The conversation row as the DB has it (what a restart would load).
fn db_conversation(app: &App, conv_id: &str) -> crate::conversation_store::Conversation {
    app.db
        .load_conversations(0)
        .unwrap()
        .into_iter()
        .find(|c| c.id == conv_id)
        .expect("conversation row")
}

/// #897: before #892 a group's timer or system event could create its
/// conversation as a 1:1. The group list corrects it, in memory and in
/// the DB.
#[rstest]
fn group_list_corrects_group_stored_as_one_to_one(mut app: App) {
    app.store
        .get_or_create_conversation("g1", "g1", false, &app.db);

    app.handle_signal_event(SignalEvent::GroupList(vec![listed_group("g1", "Family")]));

    assert!(app.store.conversations["g1"].is_group);
    assert!(db_conversation(&app, "g1").is_group);
    assert_eq!(app.store.conversations["g1"].name, "Family");
}

/// #897: a wrongly-typed row that some path left a message request is a
/// group, and groups are never requests: the correction accepts it.
#[rstest]
fn group_list_accepts_group_stored_as_one_to_one_request(mut app: App) {
    app.store
        .get_or_create_conversation("g1", "g1", false, &app.db);
    app.store.conversations.get_mut("g1").unwrap().accepted = false;
    app.db.update_accepted("g1", false).unwrap();

    app.handle_signal_event(SignalEvent::GroupList(vec![listed_group("g1", "Family")]));

    let conv = &app.store.conversations["g1"];
    assert!(conv.is_group && conv.accepted);
    let row = db_conversation(&app, "g1");
    assert!(row.is_group && row.accepted);
}

/// #897: the correction never touches a 1:1 the group list does not name.
#[rstest]
fn group_list_leaves_unlisted_one_to_one_alone(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store.conversations.get_mut("+1").unwrap().accepted = false;
    app.db.update_accepted("+1", false).unwrap();

    app.handle_signal_event(SignalEvent::GroupList(vec![listed_group("g1", "Family")]));

    let conv = &app.store.conversations["+1"];
    assert!(!conv.is_group && !conv.accepted);
    let row = db_conversation(&app, "+1");
    assert!(!row.is_group && !row.accepted);
}

/// #897 across a restart: a wrongly-typed row persisted by an older
/// siggy loads as a 1:1; once the group list names it, it is a group,
/// sends go out as group sends, and the next restart loads it as one.
#[test]
fn group_stored_as_one_to_one_is_corrected_across_restart() {
    let (app, db_path) = app_with_file_db();
    let config_path = db_path.parent().unwrap().join("config.toml");
    app.db.upsert_conversation("g1", "g1", false).unwrap();
    drop(app);

    let db = Database::open(&db_path).expect("reopen file db");
    let mut app = App::new("+10000000000".to_string(), db, &config_path);
    app.set_connected();
    app.load_from_db().unwrap();
    assert!(!app.store.conversations["g1"].is_group, "loads as stored");

    app.handle_signal_event(SignalEvent::GroupList(vec![listed_group("g1", "Family")]));
    assert!(app.store.conversations["g1"].is_group);

    app.active_conversation = Some("g1".to_string());
    app.input.buffer = "hi all".to_string();
    app.input.cursor = app.input.buffer.len();
    let Some(SendRequest::Message {
        recipient,
        is_group,
        ..
    }) = app.handle_input()
    else {
        panic!("expected SendRequest::Message");
    };
    assert_eq!(recipient, "g1");
    assert!(is_group, "a group send, not a 1:1 send to the group id");
    drop(app);

    let db = Database::open(&db_path).expect("reopen file db");
    let mut app = App::new("+10000000000".to_string(), db, &config_path);
    app.load_from_db().unwrap();
    let conv = &app.store.conversations["g1"];
    assert!(conv.is_group);
    assert_eq!(conv.name, "Family");
}

// --- Contact names enrich existing conversations ---

#[rstest]
fn contact_name_updates_existing_conversation(mut app: App) {
    // A message arrives first with just a phone number
    let msg = SignalMessage {
        source: "+15551234567".to_string(),
        timestamp: chrono::Utc::now(),
        body: Some("hey".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert_eq!(app.store.conversations["+15551234567"].name, "+15551234567");

    // Contact list arrives with a proper name — updates existing conv
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+15551234567".to_string()),
        name: Some("Alice".to_string()),
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));

    assert_eq!(app.store.conversations["+15551234567"].name, "Alice");
}

#[rstest]
fn contact_without_name_does_not_overwrite_existing_name(mut app: App) {
    // Create conversation with a name already
    let msg = SignalMessage {
        source: "+1".to_string(),
        source_name: Some("Alice".to_string()),
        timestamp: chrono::Utc::now(),
        body: Some("hi".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert_eq!(app.store.conversations["+1"].name, "Alice");

    // Contact arrives with no name — should NOT overwrite
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+1".to_string()),
        name: None,
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));

    assert_eq!(app.store.conversations["+1"].name, "Alice");
}

// --- Name lookup used when creating conversations from messages ---

#[rstest]
fn message_uses_contact_name_lookup(mut app: App) {
    // Contacts loaded first (no conversations created)
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+1".to_string()),
        name: Some("Alice".to_string()),
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));
    assert!(app.store.conversations.is_empty());

    // Message arrives with no source_name — should use lookup
    let msg = SignalMessage {
        source: "+1".to_string(),
        timestamp: chrono::Utc::now(),
        body: Some("hello!".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    assert_eq!(app.store.conversations.len(), 1);
    assert_eq!(app.store.conversations["+1"].name, "Alice");
    assert_eq!(app.store.conversations["+1"].messages[0].sender, "Alice");
}

#[rstest]
fn message_in_known_group_uses_name_lookup(mut app: App) {
    // Groups loaded — conversation created
    app.handle_signal_event(SignalEvent::GroupList(vec![Group {
        id: "g1".to_string(),
        name: "Family".to_string(),
        members: vec![],
        member_uuids: vec![],
        expiration_timer: None,
        is_member: true,
    }]));
    assert_eq!(app.store.conversations.len(), 1);

    // Message arrives in that group (no group_name in metadata)
    let msg = SignalMessage {
        source: "+1".to_string(),
        source_name: Some("Alice".to_string()),
        timestamp: chrono::Utc::now(),
        body: Some("hey family".to_string()),
        group_id: Some("g1".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    // Still 1 conversation, name preserved from group list
    assert_eq!(app.store.conversations.len(), 1);
    assert_eq!(app.store.conversations["g1"].name, "Family");
    assert_eq!(app.store.conversations["g1"].messages.len(), 1);
}

// --- No duplicate conversations ---

#[rstest]
fn no_duplicate_on_repeated_messages(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+1".to_string()),
        name: Some("Alice".to_string()),
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));

    for _ in 0..3 {
        let msg = SignalMessage {
            source_name: Some("Alice".to_string()),
            ..make_msg("+1", Some("msg"), None, false)
        };
        app.handle_signal_event(SignalEvent::MessageReceived(msg));
    }

    assert_eq!(app.store.conversations.len(), 1);
    assert_eq!(app.store.conversation_order.len(), 1);
    assert_eq!(app.store.conversations["+1"].messages.len(), 3);
}

// --- Autocomplete tests ---

#[rstest]
#[case("/", true, None)]
#[case("/jo", true, Some(1))]
#[case("hello", false, Some(0))]
#[case("/join ", false, None)]
#[case("/zzz", false, Some(0))]
fn autocomplete_visibility(
    mut app: App,
    #[case] input: &str,
    #[case] expected_visible: bool,
    #[case] expected_count: Option<usize>,
) {
    app.input.buffer = input.to_string();
    app.update_autocomplete();
    assert_eq!(
        app.is_overlay(OverlayKind::Autocomplete),
        expected_visible,
        "visibility for {input:?}"
    );
    if let Some(count) = expected_count {
        assert_eq!(
            app.autocomplete.command_candidates.len(),
            count,
            "count for {input:?}"
        );
    }
}

#[rstest]
fn apply_autocomplete_trailing_space_for_arg_command(mut app: App) {
    app.input.buffer = "/jo".to_string();
    app.update_autocomplete();
    app.apply_autocomplete();
    // /join takes args, so buffer should end with a space
    assert_eq!(app.input.buffer, "/join ");
    assert_eq!(app.input.cursor, 6);
}

#[rstest]
fn apply_autocomplete_no_space_for_no_arg_command(mut app: App) {
    app.input.buffer = "/pa".to_string();
    app.update_autocomplete();
    app.apply_autocomplete();
    // /part takes no args, no trailing space
    assert_eq!(app.input.buffer, "/part");
    assert_eq!(app.input.cursor, 5);
}

#[rstest]
fn apply_autocomplete_index_clamped(mut app: App) {
    app.input.buffer = "/".to_string();
    app.update_autocomplete();
    let len = app.autocomplete.command_candidates.len();
    app.autocomplete.index = len + 5; // way out of bounds
    app.update_autocomplete(); // should clamp
    assert!(app.autocomplete.index < app.autocomplete.command_candidates.len());
}

// --- Join autocomplete tests ---

#[rstest]
fn join_autocomplete_shows_contacts(mut app: App) {
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store
        .contact_names
        .insert("+2".to_string(), "Bob".to_string());
    app.input.buffer = "/join ".to_string();
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    assert_eq!(app.autocomplete.mode, AutocompleteMode::Join);
    assert_eq!(app.autocomplete.join_candidates.len(), 2);
}

#[rstest]
fn join_autocomplete_shows_groups(mut app: App) {
    app.store.groups.insert(
        "g1".to_string(),
        Group {
            id: "g1".to_string(),
            name: "Family".to_string(),
            members: vec![],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    );
    app.input.buffer = "/join ".to_string();
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    assert_eq!(app.autocomplete.mode, AutocompleteMode::Join);
    assert_eq!(app.autocomplete.join_candidates.len(), 1);
    assert!(app.autocomplete.join_candidates[0].0.starts_with('#'));
}

#[rstest]
fn join_autocomplete_filters_by_name(mut app: App) {
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store
        .contact_names
        .insert("+2".to_string(), "Bob".to_string());
    app.input.buffer = "/join al".to_string();
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    assert_eq!(app.autocomplete.join_candidates.len(), 1);
    assert!(app.autocomplete.join_candidates[0].0.contains("Alice"));
}

#[rstest]
fn join_autocomplete_filters_by_phone(mut app: App) {
    app.store
        .contact_names
        .insert("+1234".to_string(), "Alice".to_string());
    app.store
        .contact_names
        .insert("+5678".to_string(), "Bob".to_string());
    app.input.buffer = "/join +123".to_string();
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    assert_eq!(app.autocomplete.join_candidates.len(), 1);
    assert!(app.autocomplete.join_candidates[0].1 == "+1234");
}

#[rstest]
fn join_autocomplete_alias(mut app: App) {
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.input.buffer = "/j ".to_string();
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    assert_eq!(app.autocomplete.mode, AutocompleteMode::Join);
    assert_eq!(app.autocomplete.join_candidates.len(), 1);
}

#[rstest]
fn join_autocomplete_no_match_hides(mut app: App) {
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.input.buffer = "/join zzz".to_string();
    app.update_autocomplete();
    assert!(!app.is_overlay(OverlayKind::Autocomplete));
}

#[rstest]
fn apply_join_autocomplete(mut app: App) {
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.input.buffer = "/join al".to_string();
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    app.apply_autocomplete();
    assert_eq!(app.input.buffer, "/join +1");
    assert_eq!(app.input.cursor, 8);
    assert!(!app.is_overlay(OverlayKind::Autocomplete));
}

#[rstest]
fn apply_join_autocomplete_group(mut app: App) {
    app.store.groups.insert(
        "g1".to_string(),
        Group {
            id: "g1".to_string(),
            name: "Family".to_string(),
            members: vec![],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    );
    app.input.buffer = "/join fam".to_string();
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    app.apply_autocomplete();
    assert_eq!(app.input.buffer, "/join g1");
    assert_eq!(app.input.cursor, 8);
}

#[rstest]
fn join_autocomplete_includes_conversations(mut app: App) {
    // Create a conversation that isn't in contact_names
    app.store
        .get_or_create_conversation("+9999", "+9999", false, &app.db);
    app.input.buffer = "/join +999".to_string();
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    assert_eq!(app.autocomplete.join_candidates.len(), 1);
}

#[rstest]
fn join_autocomplete_skips_group_ids_in_contacts(mut app: App) {
    // group IDs in contact_names don't start with '+'
    app.store
        .contact_names
        .insert("g1".to_string(), "Family".to_string());
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.input.buffer = "/join ".to_string();
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    // Only Alice should appear from contact_names (g1 is skipped as non-phone)
    let contact_entries: Vec<_> = app
        .autocomplete
        .join_candidates
        .iter()
        .filter(|(_, v)| v == "+1")
        .collect();
    assert_eq!(contact_entries.len(), 1);
}

#[rstest]
fn join_autocomplete_index_clamped(mut app: App) {
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.input.buffer = "/join ".to_string();
    app.update_autocomplete();
    app.autocomplete.index = 100; // way out of bounds
    app.update_autocomplete(); // should clamp
    assert!(app.autocomplete.index < app.autocomplete.join_candidates.len());
}

// --- apply_input_edit tests ---

#[rstest]
fn input_edit_char_insert(mut app: App) {
    assert!(app.apply_input_edit(KeyCode::Char('a')));
    assert!(app.apply_input_edit(KeyCode::Char('b')));
    assert_eq!(app.input.buffer, "ab");
    assert_eq!(app.input.cursor, 2);
}

#[rstest]
fn ctrl_backspace_deletes_word_instead_of_inserting_h(mut app: App) {
    app.mode = InputMode::Insert;
    app.input.buffer = "hello world".to_string();
    app.input.cursor = app.input.buffer.len();

    // Ghostty and other Linux terminals send Ctrl+Backspace as 0x08, which
    // crossterm reports as Ctrl+H.
    app.handle_insert_key(KeyModifiers::CONTROL, KeyCode::Char('h'));
    assert_eq!(app.input.buffer, "hello ");
    assert_eq!(app.input.cursor, "hello ".len());

    // Kitty keyboard protocol reports the same chord as Backspace+Ctrl.
    app.handle_insert_key(KeyModifiers::CONTROL, KeyCode::Backspace);
    assert_eq!(app.input.buffer, "");
    assert_eq!(app.input.cursor, 0);

    app.handle_insert_key(KeyModifiers::NONE, KeyCode::Char('h'));
    assert_eq!(app.input.buffer, "h");
}

#[rstest]
fn input_edit_backspace(mut app: App) {
    app.input.buffer = "abc".to_string();
    app.input.cursor = 3;
    assert!(app.apply_input_edit(KeyCode::Backspace));
    assert_eq!(app.input.buffer, "ab");
    assert_eq!(app.input.cursor, 2);
}

#[rstest]
fn input_edit_delete(mut app: App) {
    app.input.buffer = "abc".to_string();
    app.input.cursor = 1;
    assert!(app.apply_input_edit(KeyCode::Delete));
    assert_eq!(app.input.buffer, "ac");
    assert_eq!(app.input.cursor, 1);
}

#[rstest]
fn input_edit_left_right(mut app: App) {
    app.input.buffer = "abc".to_string();
    app.input.cursor = 2;
    assert!(app.apply_input_edit(KeyCode::Left));
    assert_eq!(app.input.cursor, 1);
    assert!(app.apply_input_edit(KeyCode::Right));
    assert_eq!(app.input.cursor, 2);
}

#[rstest]
fn input_edit_home_end(mut app: App) {
    app.input.buffer = "abc".to_string();
    app.input.cursor = 1;
    assert!(app.apply_input_edit(KeyCode::Home));
    assert_eq!(app.input.cursor, 0);
    assert!(app.apply_input_edit(KeyCode::End));
    assert_eq!(app.input.cursor, 3);
}

#[rstest]
fn input_edit_unhandled_key(mut app: App) {
    assert!(!app.apply_input_edit(KeyCode::F(1)));
}

// --- Input history tests ---

#[rstest]
fn history_up_empty_is_noop(mut app: App) {
    app.input.buffer = "draft".to_string();
    app.history_up();
    assert_eq!(app.input.buffer, "draft");
    assert_eq!(app.input.history_index, None);
}

#[rstest]
fn history_down_without_browsing_is_noop(mut app: App) {
    app.input.buffer = "draft".to_string();
    app.history_down();
    assert_eq!(app.input.buffer, "draft");
    assert_eq!(app.input.history_index, None);
}

#[rstest]
fn history_up_recalls_last_entry(mut app: App) {
    app.input.history = vec!["hello".to_string(), "goodbye".to_string()];
    app.input.buffer = "draft".to_string();
    app.input.cursor = 5;

    app.history_up();
    assert_eq!(app.input.buffer, "goodbye");
    assert_eq!(app.input.history_index, Some(1));
    assert_eq!(app.input.history_draft, "draft");
    assert_eq!(app.input.cursor, 7); // cursor at end of "goodbye" (7 bytes, distinct from draft's 5)
}

#[rstest]
fn history_up_walks_to_oldest(mut app: App) {
    app.input.history = vec![
        "first".to_string(),
        "second".to_string(),
        "third".to_string(),
    ];
    app.input.buffer = String::new();

    app.history_up(); // -> "third"
    assert_eq!(app.input.buffer, "third");
    assert_eq!(app.input.history_index, Some(2));

    app.history_up(); // -> "second"
    assert_eq!(app.input.buffer, "second");
    assert_eq!(app.input.history_index, Some(1));

    app.history_up(); // -> "first"
    assert_eq!(app.input.buffer, "first");
    assert_eq!(app.input.history_index, Some(0));

    // At oldest — stays put
    app.history_up();
    assert_eq!(app.input.buffer, "first");
    assert_eq!(app.input.history_index, Some(0));
}

#[rstest]
fn history_down_walks_forward_and_restores_draft(mut app: App) {
    app.input.history = vec!["aaa".to_string(), "bbb".to_string()];
    app.input.buffer = "my draft".to_string();

    // Go to oldest
    app.history_up(); // -> "bbb"
    app.history_up(); // -> "aaa"
    assert_eq!(app.input.buffer, "aaa");
    assert_eq!(app.input.history_index, Some(0));

    // Walk forward
    app.history_down(); // -> "bbb"
    assert_eq!(app.input.buffer, "bbb");
    assert_eq!(app.input.history_index, Some(1));

    // Past newest restores draft
    app.history_down();
    assert_eq!(app.input.buffer, "my draft");
    assert_eq!(app.input.history_index, None);
}

#[rstest]
fn history_cursor_moves_to_end(mut app: App) {
    app.input.history = vec!["short".to_string(), "a longer entry".to_string()];
    app.input.buffer = String::new();
    app.input.cursor = 0;

    app.history_up(); // -> "a longer entry"
    assert_eq!(app.input.cursor, 14);

    app.history_up(); // -> "short"
    assert_eq!(app.input.cursor, 5);

    app.history_down(); // -> "a longer entry"
    assert_eq!(app.input.cursor, 14);

    app.history_down(); // -> draft ""
    assert_eq!(app.input.cursor, 0);
}

#[rstest]
fn handle_input_saves_to_history(mut app: App) {
    // Need an active conversation for SendText to work
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    app.input.buffer = "hello".to_string();
    app.input.cursor = 5;
    app.handle_input();
    assert_eq!(app.input.history, vec!["hello".to_string()]);
    assert_eq!(app.input.history_index, None);

    app.input.buffer = "world".to_string();
    app.input.cursor = 5;
    app.handle_input();
    assert_eq!(
        app.input.history,
        vec!["hello".to_string(), "world".to_string()]
    );
}

#[rstest]
fn handle_input_trims_and_skips_empty(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    // Whitespace-only input should not be saved
    app.input.buffer = "   ".to_string();
    app.handle_input();
    assert!(app.input.history.is_empty());

    // Input with surrounding whitespace should be trimmed
    app.input.buffer = "  hello  ".to_string();
    app.input.cursor = 9;
    app.handle_input();
    assert_eq!(app.input.history, vec!["hello".to_string()]);
}

#[rstest]
fn handle_input_resets_history_index(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    app.input.history = vec!["old".to_string()];
    app.input.history_index = Some(0);
    app.input.buffer = "new".to_string();
    app.input.cursor = 3;
    app.handle_input();

    assert_eq!(app.input.history_index, None);
}

#[rstest]
fn apply_input_edit_up_down_routes_to_history(mut app: App) {
    app.input.history = vec!["recalled".to_string()];
    app.input.buffer = "draft".to_string();

    assert!(app.apply_input_edit(KeyCode::Up));
    assert_eq!(app.input.buffer, "recalled");

    assert!(app.apply_input_edit(KeyCode::Down));
    assert_eq!(app.input.buffer, "draft");
}

// --- Multi-line input tests ---

#[rstest]
fn input_line_count_single_line(mut app: App) {
    app.input.buffer = "hello".to_string();
    assert_eq!(app.input_line_count(), 1);
}

#[rstest]
fn input_line_count_multi_line(mut app: App) {
    app.input.buffer = "hello\nworld\nfoo".to_string();
    assert_eq!(app.input_line_count(), 3);
}

#[rstest]
fn cursor_line_col_first_line(mut app: App) {
    app.input.buffer = "hello\nworld".to_string();
    app.input.cursor = 3;
    assert_eq!(app.cursor_line_col(), (0, 3));
}

#[rstest]
fn cursor_line_col_second_line(mut app: App) {
    app.input.buffer = "hello\nworld".to_string();
    app.input.cursor = 8; // "world" index 2
    assert_eq!(app.cursor_line_col(), (1, 2));
}

#[rstest]
fn cursor_line_col_at_newline(mut app: App) {
    app.input.buffer = "hello\nworld".to_string();
    app.input.cursor = 6; // start of "world"
    assert_eq!(app.cursor_line_col(), (1, 0));
}

#[rstest]
fn up_navigates_between_lines(mut app: App) {
    app.input.buffer = "hello\nworld".to_string();
    app.input.cursor = 8; // line 1, col 2
    app.apply_input_edit(KeyCode::Up);
    assert_eq!(app.input.cursor, 2); // line 0, col 2
}

#[rstest]
fn down_navigates_between_lines(mut app: App) {
    app.input.buffer = "hello\nworld".to_string();
    app.input.cursor = 2; // line 0, col 2
    app.apply_input_edit(KeyCode::Down);
    assert_eq!(app.input.cursor, 8); // line 1, col 2
}

#[rstest]
fn up_clamps_to_shorter_line(mut app: App) {
    app.input.buffer = "hi\nhello world".to_string();
    app.input.cursor = 12; // line 1, col 9
    app.apply_input_edit(KeyCode::Up);
    assert_eq!(app.input.cursor, 2); // line 0, col 2 (clamped to "hi" length)
}

#[rstest]
fn down_clamps_to_shorter_line(mut app: App) {
    app.input.buffer = "hello world\nhi".to_string();
    app.input.cursor = 9; // line 0, col 9
    app.apply_input_edit(KeyCode::Down);
    assert_eq!(app.input.cursor, 14); // line 1, col 2 (clamped to "hi" length)
}

#[rstest]
fn up_on_first_line_uses_history(mut app: App) {
    app.input.buffer = "hello\nworld".to_string();
    app.input.cursor = 3; // line 0, col 3
    app.input.history = vec!["recalled".to_string()];
    app.apply_input_edit(KeyCode::Up);
    assert_eq!(app.input.buffer, "recalled");
}

#[rstest]
fn down_on_last_line_falls_through_to_history(mut app: App) {
    // Single-line buffer on last line → Down should use history_down
    app.input.buffer = "current".to_string();
    app.input.cursor = 3;
    app.input.history = vec!["old".to_string()];
    app.input.history_index = Some(0);
    // history_down from index 0 with 1 item → restores draft
    // but we didn't save a draft via history_up, so draft is ""
    app.apply_input_edit(KeyCode::Down);
    assert_eq!(app.input.history_index, None); // exited history browsing
}

#[rstest]
fn home_end_line_aware(mut app: App) {
    app.input.buffer = "hello\nworld".to_string();
    app.input.cursor = 8; // line 1, col 2
    app.apply_input_edit(KeyCode::Home);
    assert_eq!(app.input.cursor, 6); // start of line 1
    app.apply_input_edit(KeyCode::End);
    assert_eq!(app.input.cursor, 11); // end of line 1
}

#[rstest]
fn alt_enter_inserts_newline(mut app: App) {
    app.mode = InputMode::Insert;
    app.input.buffer = "hello".to_string();
    app.input.cursor = 5;
    app.handle_insert_key(KeyModifiers::ALT, KeyCode::Enter);
    assert_eq!(app.input.buffer, "hello\n");
    assert_eq!(app.input.cursor, 6);
}

#[rstest]
fn enter_sends_multiline_message(mut app: App) {
    app.mode = InputMode::Insert;
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.input.buffer = "hello\nworld".to_string();
    app.input.cursor = 11;
    let result = app.handle_insert_key(KeyModifiers::NONE, KeyCode::Enter);
    assert!(result.is_some()); // should produce a SendRequest
    assert!(app.input.buffer.is_empty()); // buffer cleared after send
}

#[rstest]
fn paste_normalizes_line_endings(mut app: App) {
    app.mode = InputMode::Insert;
    app.handle_paste("hello\r\nworld\rfoo".to_string());
    assert_eq!(app.input.buffer, "hello\nworld\nfoo");
}

// --- Pagination tests ---

#[rstest]
fn load_from_db_marks_has_more(mut app: App) {
    // Insert exactly PAGE_SIZE messages
    let conv_id = "+pagination";
    app.db
        .upsert_conversation(conv_id, "PagTest", false)
        .unwrap();
    for i in 0..App::PAGE_SIZE {
        app.db
            .insert_message(
                conv_id,
                "Alice",
                &format!("2025-01-01T00:{:02}:{:02}Z", i / 60, i % 60),
                &format!("msg{i}"),
                false,
                None,
                i as i64 * 1000,
            )
            .unwrap();
    }
    app.load_from_db().unwrap();
    assert!(app.store.has_more_messages.contains(conv_id));
}

#[rstest]
fn load_from_db_no_more_when_under_page_size(mut app: App) {
    let conv_id = "+small";
    app.db.upsert_conversation(conv_id, "Small", false).unwrap();
    app.db
        .insert_message(
            conv_id,
            "Alice",
            "2025-01-01T00:00:00Z",
            "only one",
            false,
            None,
            0,
        )
        .unwrap();
    app.load_from_db().unwrap();
    assert!(!app.store.has_more_messages.contains(conv_id));
}

// Reproduces #486: a row stuck in Sending means no SendTimestamp ever
// confirmed it. Promoting it to Sent on restart displayed never-delivered
// messages as sent; it must come back as Failed.
#[rstest]
fn load_from_db_demotes_stale_sending_to_failed(mut app: App) {
    let conv_id = "+stale";
    app.db.upsert_conversation(conv_id, "Stale", false).unwrap();
    app.db
        .insert_message(
            conv_id,
            "you",
            "2025-01-01T00:00:00Z",
            "never confirmed",
            false,
            Some(MessageStatus::Sending),
            1000,
        )
        .unwrap();
    app.load_from_db().unwrap();
    assert_eq!(
        app.store.conversations[conv_id].messages[0].status,
        Some(MessageStatus::Failed)
    );
}

// --- Load-time 1:1 naming from message history ---

/// Store one incoming row in `conv_id`, as the receive path writes it.
fn insert_named_row(
    app: &App,
    conv_id: &str,
    sender: &str,
    sender_id: &str,
    is_system: bool,
    ts: i64,
) {
    app.db
        .insert_message_full(
            conv_id,
            sender,
            "2026-03-01T00:00:00Z",
            "body",
            is_system,
            None,
            ts,
            sender_id,
            None,
            None,
            None,
            0,
            0,
            0,
            &[],
            false,
        )
        .unwrap();
}

/// A stranger's missed call opens a request whose only row is a system
/// row, stored with an empty sender. A restart must not rename the chat
/// to that empty sender (it showed as a blank sidebar entry).
#[test]
fn system_row_only_request_keeps_its_name_across_restart() {
    let (mut app, db_path) = app_with_file_db();
    let config_path = db_path.parent().unwrap().join("config.toml");
    app.handle_signal_event(SignalEvent::SystemMessage {
        conv_id: "+15554440004".to_string(),
        is_group: false,
        body: "Missed voice call".to_string(),
        timestamp: chrono::DateTime::from_timestamp_millis(1_700_000_000_000).unwrap(),
        timestamp_ms: 1_700_000_000_000,
    });
    assert!(
        !app.store.conversations["+15554440004"].accepted,
        "a request"
    );
    drop(app);

    let db = Database::open(&db_path).expect("reopen file db");
    let mut app = App::new("+10000000000".to_string(), db, &config_path);
    app.load_from_db().unwrap();
    assert_eq!(app.store.conversations["+15554440004"].name, "+15554440004");
    assert_eq!(db_conversation(&app, "+15554440004").name, "+15554440004");
}

/// Rows that name no one never become a 1:1's name: system rows (empty
/// sender), #904's unknown-sender placeholder and pre-#904 "unknown" rows.
#[rstest]
#[case::system_row("", "", true)]
#[case::unknown_sender_placeholder(crate::conversation_store::UNKNOWN_SENDER, "", false)]
#[case::pre_904_unknown("unknown", crate::conversation_store::PRE_904_UNKNOWN_SENDER_ID, false)]
fn number_named_conversation_ignores_nameless_rows(
    mut app: App,
    #[case] sender: &str,
    #[case] sender_id: &str,
    #[case] is_system: bool,
) {
    app.db
        .upsert_conversation("+15550001111", "+15550001111", false)
        .unwrap();
    insert_named_row(&app, "+15550001111", sender, sender_id, is_system, 1000);
    app.load_from_db().unwrap();
    assert_eq!(app.store.conversations["+15550001111"].name, "+15550001111");
    assert_eq!(db_conversation(&app, "+15550001111").name, "+15550001111");
}

/// The rename still works: a chat named by its number takes the newest
/// real sender name, even when a system row is newer.
#[rstest]
fn number_named_conversation_takes_newest_sender_name(mut app: App) {
    app.db
        .upsert_conversation("+15550001111", "+15550001111", false)
        .unwrap();
    insert_named_row(
        &app,
        "+15550001111",
        "Old Name",
        "+15550001111",
        false,
        1000,
    );
    insert_named_row(&app, "+15550001111", "Sam", "+15550001111", false, 2000);
    insert_named_row(&app, "+15550001111", "", "", true, 3000);
    app.load_from_db().unwrap();
    assert_eq!(app.store.conversations["+15550001111"].name, "Sam");
    assert_eq!(db_conversation(&app, "+15550001111").name, "Sam");
}

/// Existing users: a 1:1 an earlier version already blanked (stored name
/// '') is repaired on load, to the newest real sender name, else its id
/// (which the contact sync and this pass can improve later). Uuid-keyed
/// chats (#612) are repaired too.
#[rstest]
#[case::system_rows_only("+15554440003", None, "+15554440003")]
#[case::with_named_message("+15554440001", Some("Stranger One"), "Stranger One")]
#[case::uuid_keyed(
    "44444444-0001-4000-8000-000000000001",
    None,
    "44444444-0001-4000-8000-000000000001"
)]
fn blanked_one_to_one_name_is_repaired(
    mut app: App,
    #[case] conv_id: &str,
    #[case] sender_name: Option<&str>,
    #[case] expected: &str,
) {
    app.db.upsert_conversation(conv_id, "", false).unwrap();
    if let Some(name) = sender_name {
        insert_named_row(&app, conv_id, name, conv_id, false, 1000);
    }
    insert_named_row(&app, conv_id, "", "", true, 2000);
    app.load_from_db().unwrap();
    assert_eq!(app.store.conversations[conv_id].name, expected);
    assert_eq!(db_conversation(&app, conv_id).name, expected);
}

// Reproduces #486: when backend dispatch fails locally (stdin channel closed),
// no SendFailed event will ever arrive, so the dispatcher calls
// mark_send_failed directly. It must update memory and the DB.
#[rstest]
fn mark_send_failed_updates_memory_and_db(mut app: App) {
    let conv_id = "+1";
    let local_ts = 1700000000000_i64;
    app.db.upsert_conversation(conv_id, "Alice", false).unwrap();
    app.db
        .insert_message(
            conv_id,
            "you",
            "2025-01-01T00:00:00Z",
            "doomed",
            false,
            Some(MessageStatus::Sending),
            local_ts,
        )
        .unwrap();
    app.load_from_db().unwrap();
    // load_from_db demotes stale Sending; restore an in-flight send state
    app.store.conversations.get_mut(conv_id).unwrap().messages[0].status =
        Some(MessageStatus::Sending);
    app.db
        .update_message_status(conv_id, local_ts, MessageStatus::Sending.to_i32())
        .unwrap();

    assert_eq!(app.store.conversations[conv_id].messages.len(), 1);
    assert_eq!(
        app.store.conversations[conv_id].messages[0].timestamp_ms,
        local_ts
    );

    crate::handlers::signal::mark_send_failed(&mut app, conv_id, local_ts);

    assert_eq!(
        app.store.conversations[conv_id].messages[0].status,
        Some(MessageStatus::Failed)
    );
    let reloaded = app.db.load_messages_page(conv_id, 10, 0).unwrap();
    assert_eq!(reloaded[0].status, Some(MessageStatus::Failed));
}

// --- #488: scrollback extension ---
//
// Hitting the window top must make the render window strictly larger
// each time (over memory first, then DB pages), so the at_top flag
// cannot re-fire without further user scrolling. The old behavior
// (load_more_messages on every 50ms tick while at_top stayed true)
// streamed the entire history into RAM with the loaded messages
// unreachable behind a tail-anchored window.

#[rstest]
fn extend_scrollback_widens_window_over_memory_without_db_load(mut app: App) {
    let conv_id = "+ext";
    app.db.upsert_conversation(conv_id, "Ext", false).unwrap();
    for i in 0..150 {
        app.db
            .insert_message(
                conv_id,
                "Alice",
                &format!("2025-01-01T{:02}:{:02}:00Z", i / 60, i % 60),
                &format!("msg{i}"),
                false,
                None,
                i as i64 * 1000,
            )
            .unwrap();
    }
    app.load_from_db().unwrap();
    app.active_conversation = Some(conv_id.to_string());
    let loaded = app.store.conversations[conv_id].messages.len();

    app.scroll.at_top = true;
    app.scroll.can_extend_in_memory = true;
    app.extend_scrollback();

    assert_eq!(app.scroll.window_extra, App::SCROLLBACK_EXTEND_CHUNK);
    assert!(!app.scroll.at_top, "at_top must be consumed");
    assert_eq!(
        app.store.conversations[conv_id].messages.len(),
        loaded,
        "in-memory extension must not page from the DB"
    );
}

#[rstest]
fn extend_scrollback_pages_from_db_and_makes_new_messages_reachable(mut app: App) {
    let conv_id = "+ext2";
    app.db.upsert_conversation(conv_id, "Ext2", false).unwrap();
    for i in 0..150 {
        app.db
            .insert_message(
                conv_id,
                "Alice",
                &format!("2025-01-01T{:02}:{:02}:00Z", i / 60, i % 60),
                &format!("msg{i}"),
                false,
                None,
                i as i64 * 1000,
            )
            .unwrap();
    }
    app.load_from_db().unwrap();
    app.active_conversation = Some(conv_id.to_string());
    let loaded = app.store.conversations[conv_id].messages.len();
    assert_eq!(loaded, App::PAGE_SIZE);

    app.scroll.at_top = true;
    app.scroll.can_extend_in_memory = false; // window already reaches msg 0
    app.extend_scrollback();

    let after = app.store.conversations[conv_id].messages.len();
    assert_eq!(after, 150, "remaining DB page must load");
    assert_eq!(
        app.scroll.window_extra,
        after - loaded,
        "window must widen by exactly what arrived, keeping it reachable"
    );
    assert!(!app.scroll.at_top);
}

#[rstest]
fn conversation_switch_resets_window_extra(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.scroll.window_extra = 250;
    app.scroll.can_extend_in_memory = true;
    app.next_conversation();
    assert_eq!(app.scroll.window_extra, 0);
    assert!(!app.scroll.can_extend_in_memory);
}

// --- #483: expiry sweep must fix positional indices ---
//
// last_read_index, scroll.focused_index, and saved scroll positions are
// positions into conv.messages. Removing expired messages without
// shifting them leaves focus (and the delete-confirm target) pointing
// at the WRONG message and misplaces the unread divider.

/// A message with disappearing-message fields set. `expired` backdates
/// the expiration so the next sweep removes it.
fn expiring_msg(ts_ms: i64, body: &str, expired: bool) -> DisplayMessage {
    let mut m = outgoing_sending_msg(ts_ms, body);
    m.status = None;
    m.sender = "Alice".to_string();
    m.expires_in_seconds = 1;
    m.expiration_start_ms = if expired { 1 } else { i64::MAX / 2 };
    m
}

#[rstest]
fn sweep_shifts_focused_index_when_older_message_expires(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(expiring_msg(1000, "oldest", true));
        conv.messages.push(expiring_msg(2000, "middle", false));
        conv.messages.push(expiring_msg(3000, "newest", false));
    }
    app.active_conversation = Some(conv_id.to_string());
    app.scroll.focused_index = Some(2); // focused on "newest"
    app.expiring_msg_count = 3;

    app.sweep_expired_messages();

    let conv = &app.store.conversations[conv_id];
    assert_eq!(conv.messages.len(), 2);
    assert_eq!(
        app.scroll.focused_index,
        Some(1),
        "focus must follow the same message after the shift"
    );
    assert_eq!(conv.messages[1].body, "newest");
}

#[rstest]
fn ensure_active_images_scan_is_gated_by_signature(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        // Plain (non-image) message: the scan finds no work and spawns
        // nothing, so no tokio runtime is needed for this test.
        conv.messages.push(outgoing_sending_msg(1000, "hi"));
    }
    app.active_conversation = Some(conv_id.to_string());
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    app.image.show_link_previews = true;
    app.scroll.offset = 0;

    // First scan records the signature of its inputs.
    assert!(app.image.scan_signature.is_none());
    app.ensure_active_images();
    assert_eq!(
        app.image.scan_signature,
        Some((
            conv_id.to_string(),
            0,
            1,
            crate::domain::ImageMode::Halfblock,
            true,
            0
        ))
    );

    // Scrolling changes the signature on the next scan.
    app.scroll.offset = 3;
    app.ensure_active_images();
    assert_eq!(
        app.image.scan_signature,
        Some((
            conv_id.to_string(),
            3,
            1,
            crate::domain::ImageMode::Halfblock,
            true,
            0
        ))
    );

    // None mode short-circuits before the signature is touched, so a
    // subsequent scroll while disabled does not update it.
    app.image.image_mode = crate::domain::ImageMode::None;
    app.scroll.offset = 9;
    app.ensure_active_images();
    assert_eq!(
        app.image.scan_signature,
        Some((
            conv_id.to_string(),
            3,
            1,
            crate::domain::ImageMode::Halfblock,
            true,
            0
        )),
        "None mode returns before recording a new signature"
    );
}

#[rstest]
fn ensure_active_images_evicts_pre_window_image_lines(mut app: App) {
    // #492: image_lines for messages before the render window are evicted to
    // bound memory; messages within it are retained.
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        for i in 0..80 {
            let mut m = outgoing_sending_msg(1000 + i as i64, "hi");
            m.image_lines = Some(Vec::new());
            conv.messages.push(m);
        }
    }
    app.active_conversation = Some(conv_id.to_string());
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    app.scroll.offset = 0; // ensure_active_images window starts at 80 - 60 = 20
    app.scroll.render_window_start = 10; // render window [10, 80)

    app.ensure_active_images();

    let conv = &app.store.conversations[conv_id];
    // Evicted before min(render_window_start = 10, ensure_start = 20) = 10.
    assert!(conv.messages[0].image_lines.is_none());
    assert!(conv.messages[9].image_lines.is_none());
    assert!(
        conv.messages[10].image_lines.is_some(),
        "messages in the render window keep their lines"
    );
    assert!(conv.messages[79].image_lines.is_some());
}

#[rstest]
#[tokio::test]
async fn ensure_active_images_queues_newest_first(mut app: App) {
    // #767: with more image messages in the scan window than the in-flight
    // cap, the slots go to the newest (bottom, nearest the viewport) ones,
    // not the oldest messages at the top of the scan window.
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        for i in 0..20i64 {
            let mut m = outgoing_sending_msg(1000 + i, "[image: x.png]");
            // Nonexistent path: the background decode fails fast, so no file
            // is needed. Only the queueing order is under test.
            m.image_path = Some(format!("/nonexistent/siggy-767-{i}.png"));
            conv.messages.push(m);
        }
    }
    app.active_conversation = Some(conv_id.to_string());
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    app.scroll.offset = 0;

    app.ensure_active_images();

    let cap = crate::image_render::max_render_concurrency();
    let expected: std::collections::HashSet<(String, String, bool)> = (0..cap as i64)
        .map(|k| format!("/nonexistent/siggy-767-{}.png", 19 - k))
        .map(|path| (conv_id.to_string(), path, false))
        .collect();
    let in_flight: std::collections::HashSet<(String, String, bool)> =
        app.image.image_render_in_flight.iter().cloned().collect();
    assert_eq!(in_flight, expected, "newest {cap} images queued first");
}

// --- #767: reserve space for images that haven't rendered yet ---

/// Write a `w`×`h` PNG into a tempdir that outlives the test, return its path.
fn write_sized_png(name: &str, w: u32, h: u32) -> String {
    let path = crate::test_support::test_tempdir().join(name);
    image::RgbImage::from_pixel(w, h, image::Rgb([40, 160, 90]))
        .save(&path)
        .expect("write png");
    path.to_string_lossy().into_owned()
}

/// An image message showing `path` (dims unknown, not rendered), followed by
/// a plain "MARKER" message, in the active conversation "+1".
fn setup_image_then_marker(app: &mut App, path: &str) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    let conv = app.store.conversations.get_mut("+1").unwrap();
    let mut img = outgoing_sending_msg(1000, "[image: pic.png]");
    img.image_path = Some(path.to_string());
    conv.messages.push(img);
    conv.messages.push(outgoing_sending_msg(2000, "MARKER"));
    app.active_conversation = Some("+1".to_string());
    app.scroll.offset = 0;
}

/// The renders of `app`, held back until [`Renders::settle`] lets them land.
struct Renders {
    done: std::sync::mpsc::Receiver<ImageRenderResult>,
    land: std::sync::mpsc::Sender<ImageRenderResult>,
}

impl Renders {
    fn of(app: &mut App) -> Self {
        let (tx, done) = std::sync::mpsc::channel();
        let land = std::mem::replace(&mut app.image.image_render_tx, tx);
        Self { done, land }
    }

    /// Let them land, and those that `app` starts then, until there are no
    /// more. Returns how many there were.
    fn settle(self, app: &mut App) -> usize {
        for renders in 0..50 {
            app.ensure_active_images();
            if app.image.image_render_in_flight.is_empty() {
                // One that nobody waits for counts too. This ends when every
                // render has dropped its sender.
                app.image.image_render_tx = self.land;
                return renders + self.done.iter().count();
            }
            let timeout = std::time::Duration::from_secs(20);
            let result = self.done.recv_timeout(timeout).expect("a render");
            self.land.send(result).unwrap();
        }
        panic!("it renders the same again and again");
    }
}

/// Pictures that are deleted while they render make room for the others.
#[rstest]
#[tokio::test]
async fn pictures_deleted_while_they_render_make_room(mut app: App) {
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    let slots = crate::image_render::max_render_concurrency();
    let conv = app.store.conversations.get_mut("+1").unwrap();
    for i in 0..slots as i64 + 3 {
        let mut m = outgoing_sending_msg(1000 + i, "[image: x.png]");
        // The render fails, but it runs, and no size arrives in between.
        m.image_path = Some(format!("/nonexistent/siggy-deleted-{i}.png"));
        conv.messages.push(m);
    }
    app.active_conversation = Some("+1".to_string());
    let renders = Renders::of(&mut app);
    app.ensure_active_images();
    assert_eq!(app.image.image_render_in_flight.len(), slots);

    // The newest ones render first.
    let messages = &mut app.store.conversations.get_mut("+1").unwrap().messages;
    for msg in messages.iter_mut().skip(3) {
        msg.tombstone();
    }
    assert_eq!(renders.settle(&mut app), slots + 3);
    let messages = &app.store.conversations["+1"].messages;
    assert!(messages[..3].iter().all(|msg| msg.image_lines.is_some()));
}

/// Several pictures in one millisecond, of one message or of several people,
/// and a link's. Each is rendered once and shown where it belongs.
#[rstest]
#[case::halfblock(crate::domain::ImageMode::Halfblock, ImageProtocol::Halfblock)]
#[case::kitty(crate::domain::ImageMode::Native, ImageProtocol::Kitty)]
#[case::sixel(crate::domain::ImageMode::Native, ImageProtocol::Sixel)]
#[tokio::test]
async fn every_picture_of_a_millisecond_is_rendered_once(
    mut app: App,
    #[case] mode: crate::domain::ImageMode,
    #[case] protocol: ImageProtocol,
) {
    app.image.image_mode = mode;
    app.image.image_protocol = protocol;
    let dir = crate::test_support::test_tempdir();
    app.image.thumbs.dir = Some(dir.join("thumbs"));
    // Their heights tell them apart.
    let paths = [64, 16, 32, 48].map(|h| write_sized_png(&format!("{h}.png"), 64, h));
    let mut rows = vec![outgoing_sending_msg(1000, "see https://example.com")];
    rows[0].preview = Some(crate::signal::types::LinkPreview {
        url: "https://example.com".to_string(),
        title: None,
        description: None,
        image_path: Some(paths[0].clone()),
        image_created_by_siggy: false,
    });
    for path in &paths[1..] {
        let mut m = outgoing_sending_msg(1000, "[image: x.png]");
        m.image_path = Some(path.clone());
        rows.push(m);
    }
    rows.push(outgoing_sending_msg(1000, "last"));
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db)
        .messages = rows;
    app.active_conversation = Some("+1".to_string());

    let renders = Renders::of(&mut app);
    assert_eq!(renders.settle(&mut app), 4);
    let messages = &app.store.conversations["+1"].messages;
    let height = |lines: &Option<Vec<_>>| lines.as_ref().map(Vec::len);
    let pictures: Vec<_> = messages.iter().map(|m| height(&m.image_lines)).collect();
    assert_eq!(pictures, [None, Some(5), Some(10), Some(15), None]);
    let links: Vec<_> = messages
        .iter()
        .map(|m| height(&m.preview_image_lines))
        .collect();
    assert_eq!(links, [Some(15), None, None, None, None]);
    let indexed = app.db.thumb_rows_lru().unwrap().len();
    assert_eq!(indexed, 4, "thumbnails");
}

fn rows_of_1(app: &mut App) -> &mut Vec<DisplayMessage> {
    &mut app.store.conversations.get_mut("+1").unwrap().messages
}

/// The messages change while a picture renders. It lands on its own, and only
/// there. Its thumbnail is dropped if the picture is gone (#788).
#[rstest]
#[case::another_came(|app: &mut App| rows_of_1(app).push(outgoing_sending_msg(1000, "new")), 1)]
#[case::older_were_loaded(|app: &mut App| {
    rows_of_1(app).insert(0, outgoing_sending_msg(1000, "[image: old.png]"));
    rows_of_1(app).insert(0, outgoing_sending_msg(900, "old"));
}, 1)]
#[case::the_other_went(|app: &mut App| rows_of_1(app).truncate(1), 1)]
#[case::it_was_sent(|app: &mut App| rows_of_1(app)[0].timestamp_ms = 1001, 1)]
#[case::it_was_deleted(|app: &mut App| rows_of_1(app)[0].tombstone(), 0)]
#[case::it_expired(|app: &mut App| { rows_of_1(app).remove(0); }, 0)]
#[tokio::test]
async fn a_picture_lands_on_its_message_whatever_happened_meanwhile(
    mut app: App,
    #[case] meanwhile: fn(&mut App),
    #[case] shown: usize,
) {
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    let dir = crate::test_support::test_tempdir();
    app.image.thumbs.dir = Some(dir.join("thumbs"));
    let path = write_sized_png("mine.png", 64, 32);
    setup_image_then_marker(&mut app, &path);
    rows_of_1(&mut app)[1].timestamp_ms = 1000;
    let renders = Renders::of(&mut app);
    app.ensure_active_images();
    assert_eq!(app.image.image_render_in_flight.len(), 1);
    meanwhile(&mut app);

    assert_eq!(renders.settle(&mut app), 1);
    let rendered = |m: &&mut DisplayMessage| m.image_lines.is_some();
    let rendered: Vec<_> = rows_of_1(&mut app).iter_mut().filter(rendered).collect();
    assert_eq!(rendered.len(), shown);
    assert!(
        rendered
            .iter()
            .all(|m| m.image_path.as_ref() == Some(&path))
    );
    assert_eq!(app.db.thumb_rows_lru().unwrap().len(), shown);
}

/// A file that two messages show is rendered once for both.
#[rstest]
#[tokio::test]
async fn a_file_shown_twice_is_rendered_once(mut app: App) {
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    let path = write_sized_png("twice.png", 64, 32);
    setup_image_then_marker(&mut app, &path);
    let mut again = rows_of_1(&mut app)[0].clone();
    again.timestamp_ms = 3000;
    rows_of_1(&mut app).push(again);
    assert_eq!(Renders::of(&mut app).settle(&mut app), 1);
    let rendered = rows_of_1(&mut app)
        .iter()
        .filter(|m| m.image_lines.is_some());
    assert_eq!(rendered.count(), 2);
}

/// Draw the whole UI and return how many screen rows lie between the first
/// row containing `a` and the first row containing `b`.
fn rows_between(app: &mut App, a: &str, b: &str) -> usize {
    let backend = ratatui::backend::TestBackend::new(90, 50);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal.draw(|f| crate::ui::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer().clone();
    let rows: Vec<String> = (0..buf.area.height)
        .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
        .collect();
    let ra = rows
        .iter()
        .position(|r| r.contains(a))
        .unwrap_or_else(|| panic!("{a:?} not on screen:\n{}", rows.join("\n")));
    let rb = rows
        .iter()
        .position(|r| r.contains(b))
        .unwrap_or_else(|| panic!("{b:?} not on screen:\n{}", rows.join("\n")));
    rb - ra
}

#[rstest]
#[case::halfblock(crate::domain::ImageMode::Halfblock, ImageProtocol::Halfblock)]
#[case::native_kitty(crate::domain::ImageMode::Native, ImageProtocol::Kitty)]
#[case::native_sixel(crate::domain::ImageMode::Native, ImageProtocol::Sixel)]
fn image_placeholder_reserves_rendered_height(
    mut app: App,
    #[case] mode: crate::domain::ImageMode,
    #[case] protocol: ImageProtocol,
) {
    // #767: before the background render lands, an image message with known
    // dims must take exactly the rows its rendered lines will take, so the
    // layout doesn't jump when they arrive.
    app.image.image_mode = mode;
    app.image.image_protocol = protocol;
    let (w, h) = (100, 37);
    let path = write_sized_png("placeholder.png", w, h);
    setup_image_then_marker(&mut app, &path);

    let bare = rows_between(&mut app, "pic.png", "MARKER");

    app.store.conversations.get_mut("+1").unwrap().messages[0].image_dims = Some((w, h));
    let placeholder = rows_between(&mut app, "pic.png", "MARKER");

    let img = crate::image_render::decode_image_limited(std::path::Path::new(&path)).unwrap();
    let lines = crate::image_render::render_halfblock_from_image(
        &img,
        app.image.effective_max_width(false),
        app.image.image_max_height,
    )
    .unwrap();
    let image_rows = lines.len();
    app.store.conversations.get_mut("+1").unwrap().messages[0].image_lines = Some(lines);
    let rendered = rows_between(&mut app, "pic.png", "MARKER");

    assert!(
        rendered >= bare + image_rows,
        "rendered image grows the message (bare {bare}, rendered {rendered})"
    );
    assert_eq!(
        placeholder, rendered,
        "placeholder height must equal rendered height"
    );
}

#[rstest]
fn link_preview_placeholder_reserves_rendered_height(mut app: App) {
    // #767: same as image_placeholder_reserves_rendered_height, for a link
    // preview thumbnail (its own, narrower width cap).
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    app.image.show_link_previews = true;
    let (w, h) = (300, 120);
    let path = write_sized_png("preview-placeholder.png", w, h);
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    let conv = app.store.conversations.get_mut("+1").unwrap();
    let mut m = outgoing_sending_msg(1000, "see https://example.com");
    m.preview = Some(crate::signal::types::LinkPreview {
        url: "https://example.com".to_string(),
        title: Some("Example".to_string()),
        description: None,
        image_path: Some(path.clone()),
        image_created_by_siggy: false,
    });
    m.preview_image_path = Some(path.clone());
    conv.messages.push(m);
    conv.messages.push(outgoing_sending_msg(2000, "MARKER"));
    app.active_conversation = Some("+1".to_string());

    let bare = rows_between(&mut app, "see https", "MARKER");
    app.store.conversations.get_mut("+1").unwrap().messages[0].preview_image_dims = Some((w, h));
    let placeholder = rows_between(&mut app, "see https", "MARKER");

    let img = crate::image_render::decode_image_limited(std::path::Path::new(&path)).unwrap();
    let lines = crate::image_render::render_halfblock_from_image(
        &img,
        app.image.effective_max_width(true),
        app.image.image_max_height,
    )
    .unwrap();
    let image_rows = lines.len();
    app.store.conversations.get_mut("+1").unwrap().messages[0].preview_image_lines = Some(lines);
    let rendered = rows_between(&mut app, "see https", "MARKER");

    assert_eq!(rendered, bare + image_rows);
    assert_eq!(placeholder, rendered);
}

#[rstest]
fn image_over_decode_cap_gets_no_placeholder(mut app: App) {
    // #767: decode_image_limited refuses anything over 8192px, so the image
    // will never render; reserving space for it would leave a permanent gap.
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    setup_image_then_marker(&mut app, "/nonexistent/siggy-767-huge.png");
    let bare = rows_between(&mut app, "pic.png", "MARKER");
    app.store.conversations.get_mut("+1").unwrap().messages[0].image_dims = Some((9000, 300));
    assert_eq!(rows_between(&mut app, "pic.png", "MARKER"), bare);
}

#[rstest]
fn deleted_or_disabled_image_gets_no_placeholder(mut app: App) {
    // Guard: the placeholder follows the same gates as the rendered image.
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    setup_image_then_marker(&mut app, "/nonexistent/siggy-767-gate.png");
    let bare = rows_between(&mut app, "pic.png", "MARKER");
    app.store.conversations.get_mut("+1").unwrap().messages[0].image_dims = Some((100, 100));
    assert!(rows_between(&mut app, "pic.png", "MARKER") > bare);

    app.image.image_mode = crate::domain::ImageMode::None;
    assert_eq!(rows_between(&mut app, "pic.png", "MARKER"), bare);
}

#[rstest]
#[tokio::test]
async fn dims_probe_result_fills_dims_and_is_not_reprobed(mut app: App) {
    // #767: a probe result arriving over the channel fills image_dims, frees
    // the path, and the next scan doesn't probe it again.
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    let path = "/nonexistent/siggy-767-probe.png".to_string();
    setup_image_then_marker(&mut app, &path);
    // As if a scan had already sent the probe off.
    app.image.image_dims_probed.insert(path.clone());
    app.image
        .image_dims_tx
        .send(crate::domain::ImageDimsResult {
            conv_id: "+1".to_string(),
            path: path.clone(),
            dims: Some((640, 480)),
        })
        .unwrap();

    assert!(
        app.ensure_active_images(),
        "a landed probe asks for a redraw"
    );
    let msg = &app.store.conversations["+1"].messages[0];
    assert_eq!(msg.image_dims, Some((640, 480)));
    assert!(
        !app.image.image_dims_probed.contains(&path),
        "the scan after the drain must not probe a path that has dims"
    );

    // And a later scan (signature changed) still leaves it alone.
    app.scroll.offset = 1;
    app.ensure_active_images();
    assert!(!app.image.image_dims_probed.contains(&path));
}

#[rstest]
#[tokio::test]
async fn failed_dims_probe_is_not_retried(mut app: App) {
    // A failed probe keeps its path in image_dims_probed so an unreadable
    // file isn't re-probed every scan, and asks for no redraw.
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    let path = "/nonexistent/siggy-767-badprobe.png".to_string();
    setup_image_then_marker(&mut app, &path);
    app.image.image_dims_probed.insert(path.clone());
    app.image.scan_signature = None;
    app.image
        .image_dims_tx
        .send(crate::domain::ImageDimsResult {
            conv_id: "+1".to_string(),
            path: path.clone(),
            dims: None,
        })
        .unwrap();
    app.ensure_active_images();
    assert!(app.image.image_dims_probed.contains(&path));
    assert_eq!(app.store.conversations["+1"].messages[0].image_dims, None);
}

#[rstest]
#[tokio::test]
async fn dims_probe_runs_off_thread_and_ignores_render_cap(mut app: App) {
    // #767: every image in the scan window is probed (one blocking task),
    // even past the render in-flight cap, and the real header lands on the
    // message.
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    let real = write_sized_png("probe-real.png", 123, 45);
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    let conv = app.store.conversations.get_mut("+1").unwrap();
    for i in 0..20i64 {
        let mut m = outgoing_sending_msg(1000 + i, "[image: x.png]");
        m.image_path = Some(if i == 0 {
            real.clone()
        } else {
            format!("/nonexistent/siggy-767-cap-{i}.png")
        });
        conv.messages.push(m);
    }
    app.active_conversation = Some("+1".to_string());

    app.ensure_active_images();
    assert_eq!(
        app.image.image_dims_probed.len(),
        20,
        "all 20 paths probed, not just the render cap"
    );

    // The oldest message is the real file; its dims arrive asynchronously.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.ensure_active_images();
        if app.store.conversations["+1"].messages[0]
            .image_dims
            .is_some()
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "probe did not land");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        app.store.conversations["+1"].messages[0].image_dims,
        Some((123, 45))
    );
}

#[rstest]
fn render_result_fills_missing_dims(mut app: App) {
    // #767: a finished render carries the decoded size, so a message whose
    // probe hasn't landed still gets dims (and keeps them after eviction).
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    setup_image_then_marker(&mut app, "/nonexistent/siggy-767-render.png");
    app.image
        .image_render_tx
        .send(ImageRenderResult {
            conv_id: "+1".to_string(),
            timestamp_ms: 1000,
            is_preview: false,
            lines: Some(Vec::new()),
            path: "/nonexistent/siggy-767-render.png".to_string(),
            pre_native_png: None,
            pre_sixel: None,
            dims: Some((10, 20)),
            from_cache: false,
            thumb: None,
        })
        .unwrap();
    // Images off: drain only, no scan, no spawn.
    app.image.image_mode = crate::domain::ImageMode::None;
    assert!(app.ensure_active_images());
    assert_eq!(
        app.store.conversations["+1"].messages[0].image_dims,
        Some((10, 20))
    );
}

// --- list_overlay nav adoption (#499) ---

fn ident(number: &str, safety: &str) -> crate::signal::types::IdentityInfo {
    crate::signal::types::IdentityInfo {
        number: Some(number.to_string()),
        uuid: None,
        fingerprint: String::new(),
        safety_number: safety.to_string(),
        trust_level: TrustLevel::Untrusted,
        added_timestamp: 0,
        held: false,
    }
}

fn poll_opt(id: i64, text: &str) -> crate::signal::types::PollOption {
    crate::signal::types::PollOption {
        id,
        text: text.to_string(),
    }
}

#[rstest]
fn verify_nav_clamps_and_cancels_confirming(mut app: App) {
    app.verify.identities = vec![ident("+1", "aaa"), ident("+2", "bbb")];
    app.verify.index = 0;

    app.handle_verify_key(KeyCode::Char('j'));
    assert_eq!(app.verify.index, 1);
    app.handle_verify_key(KeyCode::Char('j'));
    assert_eq!(app.verify.index, 1, "must clamp at len - 1");

    // 'v' arms confirmation; a nav key must cancel it (preserved side effect).
    app.handle_verify_key(KeyCode::Char('v'));
    assert!(app.verify.confirming);
    app.handle_verify_key(KeyCode::Char('k'));
    assert!(
        !app.verify.confirming,
        "navigation cancels a pending confirm"
    );
    assert_eq!(app.verify.index, 0);
}

#[rstest]
fn verify_nav_on_empty_list_is_safe_noop(mut app: App) {
    app.verify.identities.clear();
    app.verify.index = 0;
    // The old hand-rolled Down arm guarded against an empty list; apply_nav
    // must preserve that (no panic, no movement).
    assert!(app.handle_verify_key(KeyCode::Char('j')).is_none());
    assert_eq!(app.verify.index, 0);
}

#[rstest]
fn verify_second_press_emits_trust_identity(mut app: App) {
    app.verify.identities = vec![ident("+15551234567", "safety-1")];
    app.verify.index = 0;

    assert!(app.handle_verify_key(KeyCode::Enter).is_none());
    assert!(app.verify.confirming, "first press arms confirmation");

    match app.handle_verify_key(KeyCode::Enter) {
        Some(SendRequest::TrustIdentity {
            recipient,
            safety_number,
        }) => {
            assert_eq!(recipient, "+15551234567");
            assert_eq!(safety_number, "safety-1");
        }
        Some(_) => panic!("expected TrustIdentity, got a different SendRequest"),
        None => panic!("expected TrustIdentity, got None"),
    }
}

fn seed_poll_vote(app: &mut App, allow_multiple: bool) {
    app.poll_vote.pending = Some(PollVotePending {
        conv_id: "+1".to_string(),
        is_group: false,
        poll_author: "+1".to_string(),
        poll_timestamp: 1,
        allow_multiple,
        options: vec![poll_opt(0, "a"), poll_opt(1, "b")],
    });
    app.poll_vote.selections = vec![false, false];
    app.poll_vote.index = 0;
}

#[rstest]
fn poll_vote_nav_clamps_within_options(mut app: App) {
    seed_poll_vote(&mut app, false);

    app.handle_poll_vote_key(KeyCode::Char('j'));
    assert_eq!(app.poll_vote.index, 1);
    app.handle_poll_vote_key(KeyCode::Char('j'));
    assert_eq!(app.poll_vote.index, 1, "clamp at the last option");
    app.handle_poll_vote_key(KeyCode::Char('k'));
    assert_eq!(app.poll_vote.index, 0);
    app.handle_poll_vote_key(KeyCode::Char('k'));
    assert_eq!(app.poll_vote.index, 0, "saturate at the first option");
}

#[rstest]
fn poll_vote_space_single_select_replaces(mut app: App) {
    // The borrow restructure must not break the Space toggle behavior.
    seed_poll_vote(&mut app, false);
    app.handle_poll_vote_key(KeyCode::Char(' '));
    assert_eq!(app.poll_vote.selections, vec![true, false]);
    app.poll_vote.index = 1;
    app.handle_poll_vote_key(KeyCode::Char(' '));
    assert_eq!(
        app.poll_vote.selections,
        vec![false, true],
        "single-select replaces the prior choice"
    );
}

#[rstest]
fn profile_nav_clamps_to_save_button(mut app: App) {
    app.profile.editing = false;
    app.profile.index = 0;
    // Four editable fields plus the Save button: indices 0..=4.
    for _ in 0..10 {
        app.handle_profile_key(KeyCode::Char('j'));
    }
    assert_eq!(app.profile.index, 4, "clamp at the Save button");
    for _ in 0..10 {
        app.handle_profile_key(KeyCode::Char('k'));
    }
    assert_eq!(app.profile.index, 0, "saturate at the first field");
}

#[rstest]
fn sweep_clears_focus_when_the_focused_message_expires(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(expiring_msg(1000, "doomed", true));
        conv.messages.push(expiring_msg(2000, "keep", false));
    }
    app.active_conversation = Some(conv_id.to_string());
    app.scroll.focused_index = Some(0);
    app.expiring_msg_count = 2;

    app.sweep_expired_messages();

    assert_eq!(app.scroll.focused_index, None);
}

#[rstest]
fn sweep_shifts_and_clamps_last_read_index(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(expiring_msg(1000, "read+expired", true));
        conv.messages.push(expiring_msg(2000, "read", false));
        conv.messages.push(expiring_msg(3000, "unread", false));
    }
    app.store.last_read_index.insert(conv_id.to_string(), 2);
    app.expiring_msg_count = 3;

    app.sweep_expired_messages();

    assert_eq!(
        app.store.last_read_index.get(conv_id).copied(),
        Some(1),
        "marker shifts with the removal below it"
    );

    // Now expire everything; the marker must clamp to the new length.
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        for m in &mut conv.messages {
            m.expiration_start_ms = 1;
        }
    }
    app.expiring_msg_count = 2;
    app.sweep_expired_messages();
    assert_eq!(app.store.conversations[conv_id].messages.len(), 0);
    assert_eq!(app.store.last_read_index.get(conv_id).copied(), Some(0));
}

#[rstest]
fn load_more_messages_prepends(mut app: App) {
    let conv_id = "+paginate";
    app.db.upsert_conversation(conv_id, "Test", false).unwrap();
    // Insert 150 messages (more than PAGE_SIZE=100)
    for i in 0..150 {
        app.db
            .insert_message(
                conv_id,
                "Alice",
                &format!("2025-01-01T{:02}:{:02}:00Z", i / 60, i % 60),
                &format!("msg{i}"),
                false,
                None,
                i as i64 * 1000,
            )
            .unwrap();
    }
    app.load_from_db().unwrap();
    app.active_conversation = Some(conv_id.to_string());

    // Should have 100 messages loaded, has_more set
    assert_eq!(app.store.conversations[conv_id].messages.len(), 100);
    assert!(app.store.has_more_messages.contains(conv_id));

    // The loaded messages should be the 100 most recent (msg50..msg149)
    assert_eq!(app.store.conversations[conv_id].messages[0].body, "msg50");
    assert_eq!(app.store.conversations[conv_id].messages[99].body, "msg149");

    // Set last_read_index and scroll.focused_index to verify they shift
    app.store.last_read_index.insert(conv_id.to_string(), 90);
    app.scroll.focused_index = Some(95);

    // Trigger load_more
    app.load_more_messages();

    // Should now have 150 messages, oldest first
    assert_eq!(app.store.conversations[conv_id].messages.len(), 150);
    assert_eq!(app.store.conversations[conv_id].messages[0].body, "msg0");
    assert_eq!(
        app.store.conversations[conv_id].messages[149].body,
        "msg149"
    );

    // Indexes should have shifted by 50 (the prepend count)
    assert_eq!(app.store.last_read_index[conv_id], 140);
    assert_eq!(app.scroll.focused_index, Some(145));

    // No more messages to load
    assert!(!app.store.has_more_messages.contains(conv_id));
}

// --- Receipt handling tests ---

#[rstest]
fn receipt_upgrades_outgoing_message_status(mut app: App) {
    // Create a conversation with an outgoing message
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let ts_ms = 1700000000000_i64;
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(DisplayMessage {
            sender: "you".to_string(),
            timestamp: chrono::Utc::now(),
            body: "hello".to_string(),
            is_system: false,
            image_lines: None,
            image_path: None,
            status: Some(MessageStatus::Sent),
            timestamp_ms: ts_ms,
            reactions: Vec::new(),
            mention_ranges: Vec::new(),
            style_ranges: Vec::new(),
            body_raw: None,
            mentions: Vec::new(),
            quote: None,
            is_edited: false,
            is_deleted: false,
            is_pinned: false,
            sender_id: String::new(),
            is_attachment: false,
            expires_in_seconds: 0,
            expiration_start_ms: 0,
            poll_data: None,
            poll_votes: Vec::new(),
            preview: None,
            preview_image_lines: None,
            preview_image_path: None,
            image_dims: None,
            preview_image_dims: None,
        });
    }

    // Delivery receipt
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: conv_id.to_string(),
        receipt_type: ReceiptKind::Delivery,
        timestamps: vec![ts_ms],
    });
    assert_eq!(
        app.store.conversations[conv_id].messages[0].status,
        Some(MessageStatus::Delivered)
    );

    // Read receipt — should upgrade
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: conv_id.to_string(),
        receipt_type: ReceiptKind::Read,
        timestamps: vec![ts_ms],
    });
    assert_eq!(
        app.store.conversations[conv_id].messages[0].status,
        Some(MessageStatus::Read)
    );
}

#[rstest]
fn receipt_does_not_downgrade_status(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let ts_ms = 1700000000000_i64;
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(DisplayMessage {
            sender: "you".to_string(),
            timestamp: chrono::Utc::now(),
            body: "hello".to_string(),
            is_system: false,
            image_lines: None,
            image_path: None,
            status: Some(MessageStatus::Read),
            timestamp_ms: ts_ms,
            reactions: Vec::new(),
            mention_ranges: Vec::new(),
            style_ranges: Vec::new(),
            body_raw: None,
            mentions: Vec::new(),
            quote: None,
            is_edited: false,
            is_deleted: false,
            is_pinned: false,
            sender_id: String::new(),
            is_attachment: false,
            expires_in_seconds: 0,
            expiration_start_ms: 0,
            poll_data: None,
            poll_votes: Vec::new(),
            preview: None,
            preview_image_lines: None,
            preview_image_path: None,
            image_dims: None,
            preview_image_dims: None,
        });
    }

    // Delivery receipt after Read — should NOT downgrade
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: conv_id.to_string(),
        receipt_type: ReceiptKind::Delivery,
        timestamps: vec![ts_ms],
    });
    assert_eq!(
        app.store.conversations[conv_id].messages[0].status,
        Some(MessageStatus::Read)
    );
}

/// Build an outgoing message in the Sending state, as send_text's
/// optimistic insert would (appended with the local clock).
fn outgoing_sending_msg(ts_ms: i64, body: &str) -> DisplayMessage {
    DisplayMessage {
        sender: "you".to_string(),
        timestamp: chrono::Utc::now(),
        body: body.to_string(),
        is_system: false,
        image_lines: None,
        image_path: None,
        status: Some(MessageStatus::Sending),
        timestamp_ms: ts_ms,
        reactions: Vec::new(),
        mention_ranges: Vec::new(),
        style_ranges: Vec::new(),
        body_raw: None,
        mentions: Vec::new(),
        quote: None,
        is_edited: false,
        is_deleted: false,
        is_pinned: false,
        sender_id: String::new(),
        is_attachment: false,
        expires_in_seconds: 0,
        expiration_start_ms: 0,
        poll_data: None,
        poll_votes: Vec::new(),
        preview: None,
        preview_image_lines: None,
        preview_image_path: None,
        image_dims: None,
        preview_image_dims: None,
    }
}

// Reproduces #480: two quick consecutive sends. msg1's SendTimestamp
// rewrites its timestamp PAST msg2's local timestamp; if the rewrite
// happens in place the vec is no longer sorted, msg2's SendTimestamp
// misses in find_msg_idx's binary search, and msg2 (plus every later
// receipt/reaction/edit targeting it) is stuck in Sending forever.
#[rstest]
fn rapid_consecutive_sends_both_get_confirmed(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let t = 1700000000000_i64;

    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(outgoing_sending_msg(t, "first"));
        conv.messages.push(outgoing_sending_msg(t + 200, "second"));
    }
    app.pending
        .sends
        .insert(SendToken::new("rpc-1"), (conv_id.to_string(), t));
    app.pending
        .sends
        .insert(SendToken::new("rpc-2"), (conv_id.to_string(), t + 200));

    // Server confirms msg1 with a timestamp LATER than msg2's local one
    app.handle_signal_event(SignalEvent::SendTimestamp {
        token: SendToken::new("rpc-1"),
        server_ts: t + 450,
    });
    // The vec must still be sorted, or msg2's confirmation below misses
    let msgs = &app.store.conversations[conv_id].messages;
    assert!(
        msgs.windows(2)
            .all(|w| w[0].timestamp_ms <= w[1].timestamp_ms),
        "messages out of order after server-timestamp rewrite: {:?}",
        msgs.iter().map(|m| m.timestamp_ms).collect::<Vec<_>>()
    );

    app.handle_signal_event(SignalEvent::SendTimestamp {
        token: SendToken::new("rpc-2"),
        server_ts: t + 500,
    });

    let msgs = &app.store.conversations[conv_id].messages;
    assert!(
        msgs.iter().all(|m| m.status == Some(MessageStatus::Sent)),
        "a send was never confirmed: {:?}",
        msgs.iter()
            .map(|m| (m.body.clone(), m.status))
            .collect::<Vec<_>>()
    );
    assert!(
        msgs.windows(2)
            .all(|w| w[0].timestamp_ms <= w[1].timestamp_ms)
    );
}

#[rstest]
fn send_timestamp_upgrades_sending_to_sent(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let local_ts = 1700000000000_i64;
    let server_ts = 1700000000123_i64;

    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(DisplayMessage {
            sender: "you".to_string(),
            timestamp: chrono::Utc::now(),
            body: "hello".to_string(),
            is_system: false,
            image_lines: None,
            image_path: None,
            status: Some(MessageStatus::Sending),
            timestamp_ms: local_ts,
            reactions: Vec::new(),
            mention_ranges: Vec::new(),
            style_ranges: Vec::new(),
            body_raw: None,
            mentions: Vec::new(),
            quote: None,
            is_edited: false,
            is_deleted: false,
            is_pinned: false,
            sender_id: String::new(),
            is_attachment: false,
            expires_in_seconds: 0,
            expiration_start_ms: 0,
            poll_data: None,
            poll_votes: Vec::new(),
            preview: None,
            preview_image_lines: None,
            preview_image_path: None,
            image_dims: None,
            preview_image_dims: None,
        });
    }

    // Register pending send
    app.pending
        .sends
        .insert(SendToken::new("rpc-1"), (conv_id.to_string(), local_ts));

    app.handle_signal_event(SignalEvent::SendTimestamp {
        token: SendToken::new("rpc-1"),
        server_ts,
    });

    let msg = &app.store.conversations[conv_id].messages[0];
    assert_eq!(msg.status, Some(MessageStatus::Sent));
    assert_eq!(msg.timestamp_ms, server_ts);
}

#[rstest]
fn send_failed_sets_failed_status(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let local_ts = 1700000000000_i64;

    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(DisplayMessage {
            sender: "you".to_string(),
            timestamp: chrono::Utc::now(),
            body: "hello".to_string(),
            is_system: false,
            image_lines: None,
            image_path: None,
            status: Some(MessageStatus::Sending),
            timestamp_ms: local_ts,
            reactions: Vec::new(),
            mention_ranges: Vec::new(),
            style_ranges: Vec::new(),
            body_raw: None,
            mentions: Vec::new(),
            quote: None,
            is_edited: false,
            is_deleted: false,
            is_pinned: false,
            sender_id: String::new(),
            is_attachment: false,
            expires_in_seconds: 0,
            expiration_start_ms: 0,
            poll_data: None,
            poll_votes: Vec::new(),
            preview: None,
            preview_image_lines: None,
            preview_image_path: None,
            image_dims: None,
            preview_image_dims: None,
        });
    }

    app.pending
        .sends
        .insert(SendToken::new("rpc-1"), (conv_id.to_string(), local_ts));

    app.handle_signal_event(SignalEvent::SendFailed {
        token: SendToken::new("rpc-1"),
        why: Default::default(),
    });

    assert_eq!(
        app.store.conversations[conv_id].messages[0].status,
        Some(MessageStatus::Failed)
    );
}

// --- Paste cleanup tests ---

#[rstest]
fn send_timestamp_resets_paste_cleanup_deadline(mut app: App) {
    // Set up a sentinel entry (far-future deadline = awaiting confirmation)
    let tmp = std::env::temp_dir().join("test-paste-dummy.png");
    let sentinel = Instant::now() + std::time::Duration::from_secs(PASTE_CLEANUP_SENTINEL_SECS);
    app.pending_paste_cleanups
        .insert(SendToken::new("rpc-1"), (tmp.clone(), sentinel));

    app.handle_signal_event(SignalEvent::SendTimestamp {
        token: SendToken::new("rpc-1"),
        server_ts: 0,
    });

    // Deadline should now be ~10s from now, well under the sentinel
    let (_, deadline) = app
        .pending_paste_cleanups
        .get(&SendToken::new("rpc-1"))
        .expect("entry should still exist");
    let remaining = deadline.saturating_duration_since(Instant::now());
    assert!(
        remaining <= std::time::Duration::from_secs(PASTE_CLEANUP_DELAY_SECS),
        "deadline should be reset to ~{PASTE_CLEANUP_DELAY_SECS}s, got {remaining:?}"
    );
}

#[rstest]
fn a_failed_send_keeps_its_pasted_image(mut app: App) {
    let token = SendToken::new("rpc-2");
    let sentinel = Instant::now() + std::time::Duration::from_secs(PASTE_CLEANUP_SENTINEL_SECS);
    app.pending_paste_cleanups
        .insert(token.clone(), (PathBuf::from("pasted.png"), sentinel));
    app.handle_signal_event(SignalEvent::SendFailed {
        token,
        why: Default::default(),
    });
    assert!(app.pending_paste_cleanups.is_empty(), "nothing deletes it");
}

#[rstest]
fn cleanup_paste_files_removes_file_after_deadline(mut app: App) {
    // Create a real temp file
    let tmp = std::env::temp_dir().join(format!("test-paste-cleanup-{}.png", std::process::id()));
    std::fs::write(&tmp, b"fake image data").expect("write temp file");
    assert!(tmp.exists());

    // Insert with a deadline already in the past
    let past = Instant::now() - std::time::Duration::from_secs(1);
    app.pending_paste_cleanups
        .insert(SendToken::new("rpc-3"), (tmp.clone(), past));

    app.cleanup_paste_files();

    assert!(!tmp.exists(), "temp file should have been deleted");
    assert!(
        app.pending_paste_cleanups.is_empty(),
        "entry should be removed"
    );
}

#[rstest]
fn cleanup_paste_files_keeps_file_before_deadline(mut app: App) {
    let tmp = std::env::temp_dir().join(format!("test-paste-keep-{}.png", std::process::id()));
    std::fs::write(&tmp, b"fake image data").expect("write temp file");

    // Insert with a future deadline
    let future = Instant::now() + std::time::Duration::from_secs(60);
    app.pending_paste_cleanups
        .insert(SendToken::new("rpc-4"), (tmp.clone(), future));

    app.cleanup_paste_files();

    // File should still exist; clean it up manually
    assert!(tmp.exists(), "temp file should not have been deleted yet");
    let _ = std::fs::remove_file(&tmp);
    assert!(
        !app.pending_paste_cleanups.is_empty(),
        "entry should still be present"
    );
}

#[rstest]
fn incoming_messages_have_no_status(mut app: App) {
    let msg = SignalMessage {
        source: "+1".to_string(),
        source_name: Some("Alice".to_string()),
        timestamp: chrono::Utc::now(),
        body: Some("hello".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    assert_eq!(app.store.conversations["+1"].messages[0].status, None);
}

#[rstest]
fn receipt_before_send_timestamp_is_buffered_and_replayed(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let local_ts = 1700000000000_i64;
    let server_ts = 1700000000123_i64;

    // Create outgoing message with local timestamp (Sending state)
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(DisplayMessage {
            sender: "you".to_string(),
            timestamp: chrono::Utc::now(),
            body: "hello".to_string(),
            is_system: false,
            image_lines: None,
            image_path: None,
            status: Some(MessageStatus::Sending),
            timestamp_ms: local_ts,
            reactions: Vec::new(),
            mention_ranges: Vec::new(),
            style_ranges: Vec::new(),
            body_raw: None,
            mentions: Vec::new(),
            quote: None,
            is_edited: false,
            is_deleted: false,
            is_pinned: false,
            sender_id: String::new(),
            is_attachment: false,
            expires_in_seconds: 0,
            expiration_start_ms: 0,
            poll_data: None,
            poll_votes: Vec::new(),
            preview: None,
            preview_image_lines: None,
            preview_image_path: None,
            image_dims: None,
            preview_image_dims: None,
        });
    }

    app.pending
        .sends
        .insert(SendToken::new("rpc-1"), (conv_id.to_string(), local_ts));

    // Receipt arrives BEFORE SendTimestamp (references server_ts which we don't know yet)
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: conv_id.to_string(),
        receipt_type: ReceiptKind::Delivery,
        timestamps: vec![server_ts],
    });

    // Receipt should be buffered, message still Sending
    assert_eq!(
        app.store.conversations[conv_id].messages[0].status,
        Some(MessageStatus::Sending)
    );
    assert_eq!(app.pending.receipts.len(), 1);

    // Now SendTimestamp arrives — updates timestamp_ms and replays buffered receipts
    app.handle_signal_event(SignalEvent::SendTimestamp {
        token: SendToken::new("rpc-1"),
        server_ts,
    });

    // Message should now be Delivered (Sending → Sent by SendTimestamp, then → Delivered by replayed receipt)
    assert_eq!(
        app.store.conversations[conv_id].messages[0].status,
        Some(MessageStatus::Delivered)
    );
    assert!(app.pending.receipts.is_empty());
}

// --- #484: receipt buffer integrity ---

#[rstest]
fn partial_receipt_match_buffers_only_unmatched_timestamps(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        let mut m = outgoing_sending_msg(1000, "delivered one");
        m.status = Some(MessageStatus::Sent);
        conv.messages.push(m);
    }

    // One timestamp matches, the sibling does not. The old per-event
    // flag dropped the unmatched sibling outright.
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: conv_id.to_string(),
        receipt_type: ReceiptKind::Delivery,
        timestamps: vec![1000, 2000],
    });

    assert_eq!(
        app.store.conversations[conv_id].messages[0].status,
        Some(MessageStatus::Delivered)
    );
    assert_eq!(app.pending.receipts.len(), 1);
    assert_eq!(app.pending.receipts[0].timestamps, vec![2000]);
}

/// The page in memory ends before this message, so only the database has it
/// (#484). It is updated at once, not after more messages were sent (#928).
#[rstest]
fn a_receipt_updates_a_message_that_is_not_loaded(mut app: App) {
    app.db.upsert_conversation("+page", "Pg", false).unwrap();
    for (ts, sender, status) in [(5000, "you", Some(MessageStatus::Sent)), (6000, "Pg", None)] {
        let time = "2025-01-01T00:00:00Z";
        app.db
            .insert_message("+page", sender, time, "old", false, status, ts)
            .unwrap();
    }
    // The second read receipt changes nothing, but its message is known.
    for (kind, ts, kept) in [
        (ReceiptKind::Read, 5000, 0),
        (ReceiptKind::Read, 5000, 0),
        (ReceiptKind::Delivery, 5000, 0),
        (ReceiptKind::Read, 6000, 1),
    ] {
        app.handle_signal_event(SignalEvent::ReceiptReceived {
            sender: "+page".to_string(),
            receipt_type: kind,
            timestamps: vec![ts],
        });
        assert_eq!(app.pending.receipts.len(), kept);
    }
    let rows = app.db.load_messages_page("+page", 10, 0).unwrap();
    let status: Vec<_> = rows.iter().map(|m| m.status).collect();
    assert_eq!(status, [Some(MessageStatus::Read), None]);
}

/// Receipts for a message sent on the phone can come before the message. They
/// wait for it, also while other messages are sent from here.
#[test]
fn a_receipt_waits_for_a_message_sent_on_the_phone() {
    let (mut app, db_path) = app_914();
    receipt_915(&mut app, ReceiptKind::Read, T0_913);
    for i in 0..20 {
        let token = SendToken::new(format!("rpc-{i}"));
        let sent = ("+other".to_string(), 1_000_000 + i);
        app.pending.sends.insert(token.clone(), sent);
        app.handle_signal_event(SignalEvent::SendTimestamp {
            token,
            server_ts: 2_000_000 + i,
        });
    }
    OURS_915.message(&mut app);
    assert_status_915(&app, &db_path, OURS_915, MessageStatus::Read);
    assert!(app.pending.receipts.is_empty());
}

#[rstest]
fn mid_sync_message_does_not_persist_read_marker(mut app: App) {
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    app.active_conversation = Some(conv_id.to_string());
    app.sync.active = true;

    let m = make_msg_with_ts(conv_id, Some("seen never"), None, false, 1000);
    app.handle_signal_event(SignalEvent::MessageReceived(m));

    assert_eq!(
        app.db.unread_count(conv_id).unwrap(),
        1,
        "a crash mid-sync must not leave unseen messages marked read on disk"
    );
}

// --- Reaction tests ---

#[rstest]
fn handle_reaction_adds_to_message(mut app: App) {
    let msg = SignalMessage {
        source: "+1".to_string(),
        source_name: Some("Alice".to_string()),
        timestamp: chrono::Utc::now(),
        body: Some("hello".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let ts_ms = app.store.conversations["+1"].messages[0].timestamp_ms;

    // React with thumbs up
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: "+1".to_string(),
        emoji: "\u{1f44d}".to_string(),
        sender: "+2".to_string(),
        sender_name: Some("Bob".to_string()),
        target_author: "+1".to_string(),
        target_timestamp: ts_ms,
        is_remove: false,
    });

    let reactions = &app.store.conversations["+1"].messages[0].reactions;
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "\u{1f44d}");
    // Sender should be resolved to display name
    assert_eq!(reactions[0].sender, "Bob");
}

#[rstest]
fn handle_reaction_replaces_existing_from_same_sender(mut app: App) {
    let msg = SignalMessage {
        source: "+1".to_string(),
        source_name: Some("Alice".to_string()),
        timestamp: chrono::Utc::now(),
        body: Some("hello".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let ts_ms = app.store.conversations["+1"].messages[0].timestamp_ms;

    // First reaction
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: "+1".to_string(),
        emoji: "\u{1f44d}".to_string(),
        sender: "+2".to_string(),
        sender_name: Some("Bob".to_string()),
        target_author: "+1".to_string(),
        target_timestamp: ts_ms,
        is_remove: false,
    });
    // Replace with different emoji
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: "+1".to_string(),
        emoji: "\u{2764}\u{fe0f}".to_string(),
        sender: "+2".to_string(),
        sender_name: Some("Bob".to_string()),
        target_author: "+1".to_string(),
        target_timestamp: ts_ms,
        is_remove: false,
    });

    let reactions = &app.store.conversations["+1"].messages[0].reactions;
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].emoji, "\u{2764}\u{fe0f}");
}

#[rstest]
fn handle_reaction_remove(mut app: App) {
    let msg = SignalMessage {
        source: "+1".to_string(),
        source_name: Some("Alice".to_string()),
        timestamp: chrono::Utc::now(),
        body: Some("hello".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let ts_ms = app.store.conversations["+1"].messages[0].timestamp_ms;

    // Add reaction
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: "+1".to_string(),
        emoji: "\u{1f44d}".to_string(),
        sender: "+2".to_string(),
        sender_name: Some("Bob".to_string()),
        target_author: "+1".to_string(),
        target_timestamp: ts_ms,
        is_remove: false,
    });
    assert_eq!(app.store.conversations["+1"].messages[0].reactions.len(), 1);

    // Remove it
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: "+1".to_string(),
        emoji: "\u{1f44d}".to_string(),
        sender: "+2".to_string(),
        sender_name: Some("Bob".to_string()),
        target_author: "+1".to_string(),
        target_timestamp: ts_ms,
        is_remove: true,
    });
    assert_eq!(app.store.conversations["+1"].messages[0].reactions.len(), 0);
}

#[rstest]
fn handle_reaction_on_own_message(mut app: App) {
    // Send a message (outgoing) — simulate by creating conversation and pushing directly
    let conv_id = "+1";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let ts_ms = 1700000000000_i64;
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        conv.messages.push(DisplayMessage {
            sender: "you".to_string(),
            timestamp: chrono::Utc::now(),
            body: "hello".to_string(),
            is_system: false,
            image_lines: None,
            image_path: None,
            status: Some(MessageStatus::Sent),
            timestamp_ms: ts_ms,
            reactions: Vec::new(),
            mention_ranges: Vec::new(),
            style_ranges: Vec::new(),
            body_raw: None,
            mentions: Vec::new(),
            quote: None,
            is_edited: false,
            is_deleted: false,
            is_pinned: false,
            sender_id: String::new(),
            is_attachment: false,
            expires_in_seconds: 0,
            expiration_start_ms: 0,
            poll_data: None,
            poll_votes: Vec::new(),
            preview: None,
            preview_image_lines: None,
            preview_image_path: None,
            image_dims: None,
            preview_image_dims: None,
        });
    }

    // Someone reacts to our message — target_author is our account number
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: conv_id.to_string(),
        emoji: "\u{1f44d}".to_string(),
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        target_author: "+10000000000".to_string(), // test_app account
        target_timestamp: ts_ms,
        is_remove: false,
    });

    let reactions = &app.store.conversations[conv_id].messages[0].reactions;
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].sender, "Alice");
}

#[rstest]
fn handle_reaction_unknown_message_persists_to_db(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);

    // Reaction for a message not in memory (timestamp doesn't match any)
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: "+1".to_string(),
        emoji: "\u{1f44d}".to_string(),
        sender: "+2".to_string(),
        sender_name: None,
        target_author: "+1".to_string(),
        target_timestamp: 9999999999999,
        is_remove: false,
    });

    // No reactions on any message (none matched)
    assert!(app.store.conversations["+1"].messages.is_empty());
    // But it was persisted to DB
    let db_reactions = app.db.load_reactions("+1").unwrap();
    assert_eq!(db_reactions.len(), 1);
}

// --- Reaction target author (#854) ---
//
// A reaction's targetAuthor must be the wire id of the message's author,
// never a reverse lookup of its display name.

const GROUP_854: &str = "group854";

/// Focus the message at `ts_ms` in `conv_id` and react to it with `emoji`,
/// returning the reaction's target author.
fn react_to(app: &mut App, conv_id: &str, ts_ms: i64, emoji: &str) -> String {
    app.active_conversation = Some(conv_id.to_string());
    let idx = app.store.conversations[conv_id]
        .find_msg_idx(ts_ms)
        .expect("message in memory");
    app.scroll.focused_index = Some(idx);
    match app.prepare_reaction_send_emoji(emoji) {
        Some(SendRequest::Reaction { target_author, .. }) => target_author,
        _ => panic!("expected a reaction send"),
    }
}

/// Receive an incoming group message from `source` (with an optional
/// profile name) at `ts_ms`.
fn receive_group_msg(app: &mut App, source: &str, name: Option<&str>, ts_ms: i64) {
    let mut m = make_msg_with_ts(source, Some("hi"), Some(GROUP_854), false, ts_ms);
    m.source_name = name.map(str::to_string);
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

#[rstest]
fn reaction_targets_sender_id_when_two_contacts_share_a_name(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![
        Contact {
            number: Some("+15550000001".to_string()),
            name: Some("Alice".to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
        Contact {
            number: Some("+15550000002".to_string()),
            name: Some("Alice".to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
    ]));
    receive_group_msg(&mut app, "+15550000001", Some("Alice"), 1_000);
    receive_group_msg(&mut app, "+15550000002", Some("Alice"), 2_000);

    // Both directions: whichever Alice a name lookup lands on, one of these
    // would target the wrong author.
    assert_eq!(react_to(&mut app, GROUP_854, 1_000, "👍"), "+15550000001");
    assert_eq!(react_to(&mut app, GROUP_854, 2_000, "👍"), "+15550000002");
}

#[rstest]
fn reaction_targets_sender_id_for_group_member_without_contact(mut app: App) {
    // No contact entry and no profile name: the display name is the masked
    // short form of the number, which is not a valid recipient.
    receive_group_msg(&mut app, "+15557654321", None, 1_000);
    assert!(!app.store.contact_names.contains_key("+15557654321"));

    assert_eq!(react_to(&mut app, GROUP_854, 1_000, "👍"), "+15557654321");

    // Same for a uuid-only member (username contact, #612).
    let uuid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    receive_group_msg(&mut app, uuid, None, 2_000);
    assert_eq!(react_to(&mut app, GROUP_854, 2_000, "👍"), uuid);
}

/// A group message whose envelope named nobody (empty `source`) is kept in
/// its group, shown from an unknown sender. The empty id never becomes a
/// conversation, a contact or a cached name (#896 follow-up, KTD-2).
#[rstest]
fn group_message_without_sender_lands_in_group_as_unknown_sender(mut app: App) {
    use crate::conversation_store::UNKNOWN_SENDER;
    receive_group_msg(&mut app, "", None, 1_000);

    let conv = &app.store.conversations[GROUP_854];
    let msg = &conv.messages[conv.find_msg_idx(1_000).expect("message kept")];
    assert_eq!(msg.body, "hi");
    assert_eq!(msg.sender, UNKNOWN_SENDER);
    assert_eq!(msg.sender_id, "", "no made-up author id");

    assert_eq!(
        app.store.conversations.keys().collect::<Vec<_>>(),
        vec![GROUP_854],
        "no 1:1 conversation for the missing sender"
    );
    assert!(!app.store.contact_names.contains_key(""));
    assert!(!app.store.profile_names.contains_key(""));
    assert!(!app.store.contact_names.contains_key(UNKNOWN_SENDER));
    assert!(!app.store.profile_names.contains_key(UNKNOWN_SENDER));

    // The placeholder is what a restart reloads too.
    let rows = app.db.load_messages_page(GROUP_854, 50, 0).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sender, UNKNOWN_SENDER);
}

/// Nobody can prove they wrote an unknown-sender message, so nobody may
/// edit or delete it: not even a member whose profile name is the
/// placeholder itself (the empty-id rows' legacy name match).
#[rstest]
fn unknown_sender_message_cannot_be_edited_or_deleted_by_name(mut app: App) {
    use crate::conversation_store::UNKNOWN_SENDER;
    const IMPOSTOR: &str = "+15550000009";
    receive_group_msg(&mut app, IMPOSTOR, Some(UNKNOWN_SENDER), 500);
    receive_group_msg(&mut app, "", None, 1_000);

    app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: GROUP_854.to_string(),
        sender: IMPOSTOR.to_string(),
        sender_name: Some(UNKNOWN_SENDER.to_string()),
        target_timestamp: 1_000,
        new_body: "rewritten".to_string(),
        mentions: vec![],
        text_styles: vec![],
        new_timestamp: 2_000,
        is_outgoing: false,
    });
    app.handle_signal_event(SignalEvent::RemoteDeleteReceived {
        conv_id: GROUP_854.to_string(),
        sender: IMPOSTOR.to_string(),
        target_timestamp: 1_000,
    });

    let conv = &app.store.conversations[GROUP_854];
    let msg = &conv.messages[conv.find_msg_idx(1_000).expect("message kept")];
    assert_eq!(msg.body, "hi");
    assert!(!msg.is_edited && !msg.is_deleted);
}

/// Focus a fresh unknown-sender group message (a poll, so Vote is offered
/// too) and return its timestamp.
fn focus_unknown_sender_row(app: &mut App) -> i64 {
    let ts = 1_000;
    receive_group_msg(app, "", None, ts);
    app.active_conversation = Some(GROUP_854.to_string());
    let conv = app.store.conversations.get_mut(GROUP_854).unwrap();
    let idx = conv.find_msg_idx(ts).expect("message kept");
    conv.messages[idx].poll_data = Some(PollData {
        question: "Lunch?".to_string(),
        options: vec![PollOption {
            id: 0,
            text: "yes".to_string(),
        }],
        allow_multiple: false,
        closed: false,
    });
    app.scroll.focused_index = Some(idx);
    ts
}

const UNKNOWN_SENDER_REFUSAL_REACT: &str = "can't react: this message's sender is unknown";

/// Every action that targets a message's author refuses an unknown-sender
/// row with a status line, instead of sending a made-up target. (An empty
/// sender_id would otherwise route to our own account, or to the
/// placeholder name.)
#[rstest]
#[case::reply(ActionMenuHint::Reply, "can't reply: this message's sender is unknown")]
#[case::react(ActionMenuHint::React, UNKNOWN_SENDER_REFUSAL_REACT)]
#[case::edit(ActionMenuHint::Edit, "can't edit: this message's sender is unknown")]
#[case::pin(
    ActionMenuHint::PinToggle,
    "can't pin: this message's sender is unknown"
)]
#[case::vote(ActionMenuHint::Vote, "can't vote: this message's sender is unknown")]
fn unknown_sender_row_refuses_targeted_actions(
    mut app: App,
    #[case] hint: ActionMenuHint,
    #[case] status: &str,
) {
    let ts = focus_unknown_sender_row(&mut app);

    let send = app.execute_action_by_hint(hint);

    assert!(send.is_none(), "nothing sent");
    assert_eq!(app.status_message, status);
    assert!(!app.has_overlay(), "no picker opened");
    assert!(app.reply_target.is_none());
    assert!(app.editing_message.is_none());
    assert!(app.poll_vote.pending.is_none());
    let conv = &app.store.conversations[GROUP_854];
    let msg = &conv.messages[conv.find_msg_idx(ts).unwrap()];
    assert!(!msg.is_pinned);
    assert!(msg.reactions.is_empty());
}

/// The reaction send itself is refused too, for every way to pick an emoji
/// (quick react, emoji picker), not only the picker's open.
#[rstest]
fn unknown_sender_row_refuses_reaction_send(mut app: App) {
    let ts = focus_unknown_sender_row(&mut app);

    assert!(app.prepare_reaction_send_emoji("👍").is_none());

    assert_eq!(app.status_message, UNKNOWN_SENDER_REFUSAL_REACT);
    let conv = &app.store.conversations[GROUP_854];
    assert!(
        conv.messages[conv.find_msg_idx(ts).unwrap()]
            .reactions
            .is_empty()
    );
}

/// An incoming 1:1 message with no sender has no conversation to land in
/// and nobody to answer: nothing is created (defence behind the parser,
/// which already drops it).
#[rstest]
fn one_to_one_message_without_sender_creates_nothing(mut app: App) {
    let m = make_msg_with_ts("", Some("hi"), None, false, 1_000);
    app.handle_signal_event(SignalEvent::MessageReceived(m));
    assert!(
        app.store.conversations.is_empty(),
        "got {:?}",
        app.store.conversations.keys().collect::<Vec<_>>()
    );
}

// --- Legacy rows: no sender_id (before schema v6) ---
//
// Rows written by v0.1.0-v0.5.0 carry the author's display name but an
// empty sender_id. Nothing addressed to the author of someone else's
// message may name our own account (#904 follow-up).

const LEGACY_PEER: &str = "+15550000001";

/// Store a pre-v6 row (display name `sender`, no sender_id) as a v0.5.0
/// database holds it, load the conversation back from the DB, mark it a
/// poll so Vote is offered, and focus it. Returns its timestamp.
fn focus_legacy_row(app: &mut App, conv_id: &str, is_group: bool, sender: &str) -> i64 {
    focus_stored_row(app, conv_id, is_group, sender, "")
}

/// [`focus_legacy_row`] for a row stored with `sender_id` (no status: an
/// incoming row, or a legacy `you` row).
fn focus_stored_row(
    app: &mut App,
    conv_id: &str,
    is_group: bool,
    sender: &str,
    sender_id: &str,
) -> i64 {
    let ts = 1_000;
    app.store
        .get_or_create_conversation(conv_id, "Chat", is_group, &app.db);
    app.db
        .insert_message_full(
            conv_id,
            sender,
            "2026-03-01T00:00:00Z",
            "hi",
            false,
            None,
            ts,
            sender_id,
            None,
            None,
            None,
            0,
            0,
            0,
            &[],
            false,
        )
        .unwrap();
    let rows = app.db.load_messages_page(conv_id, 50, 0).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sender_id, sender_id);
    let conv = app.store.conversations.get_mut(conv_id).unwrap();
    conv.messages = rows;
    conv.messages[0].poll_data = Some(PollData {
        question: "Lunch?".to_string(),
        options: vec![PollOption {
            id: 0,
            text: "yes".to_string(),
        }],
        allow_multiple: false,
        closed: false,
    });
    app.active_conversation = Some(conv_id.to_string());
    app.scroll.focused_index = Some(0);
    ts
}

/// The author id `hint` addresses on the focused message, or `None` when
/// the action was refused.
fn targeted_author(app: &mut App, hint: ActionMenuHint) -> Option<String> {
    let send = app.execute_action_by_hint(hint);
    match hint {
        ActionMenuHint::Reply => app.reply_target.as_ref().map(|t| t.0.clone()),
        ActionMenuHint::React => {
            assert!(send.is_none());
            // The picker opens; the send itself carries the target.
            if !app.has_overlay() {
                return None;
            }
            app.close_overlay();
            match app.prepare_reaction_send_emoji("👍") {
                Some(SendRequest::Reaction { target_author, .. }) => Some(target_author),
                _ => None,
            }
        }
        ActionMenuHint::PinToggle => {
            if !app.has_overlay() {
                return None;
            }
            match app.handle_pin_duration_key(KeyCode::Enter) {
                Some(SendRequest::Pin { target_author, .. }) => Some(target_author),
                _ => None,
            }
        }
        ActionMenuHint::Vote => app
            .poll_vote
            .pending
            .as_ref()
            .map(|p| p.poll_author.clone()),
        _ => unreachable!("not an author-targeted action"),
    }
}

fn two_contacts(app: &mut App, second_name: &str) {
    app.handle_signal_event(SignalEvent::ContactList(vec![
        Contact {
            number: Some(LEGACY_PEER.to_string()),
            name: Some("Alice".to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
        Contact {
            number: Some("+15550000002".to_string()),
            name: Some(second_name.to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
    ]));
}

/// In a 1:1 every incoming message is the peer's: the conversation id
/// names the author, whatever the stored display name says (here none of
/// the contacts' names, which no lookup could resolve).
#[rstest]
fn legacy_row_in_one_to_one_targets_the_peer(
    mut app: App,
    #[values(
        ActionMenuHint::Reply,
        ActionMenuHint::React,
        ActionMenuHint::PinToggle,
        ActionMenuHint::Vote
    )]
    hint: ActionMenuHint,
) {
    two_contacts(&mut app, "Alice");
    focus_legacy_row(&mut app, LEGACY_PEER, false, "Ally");

    assert_eq!(
        targeted_author(&mut app, hint).as_deref(),
        Some(LEGACY_PEER),
        "status: {}",
        app.status_message
    );
}

/// In a group, a display name only one known person has names that
/// person. A group whose name is the same string is not a person.
#[rstest]
fn legacy_row_in_group_with_unique_name_targets_that_contact(
    mut app: App,
    #[values(
        ActionMenuHint::Reply,
        ActionMenuHint::React,
        ActionMenuHint::PinToggle,
        ActionMenuHint::Vote
    )]
    hint: ActionMenuHint,
) {
    two_contacts(&mut app, "Bob");
    app.handle_signal_event(SignalEvent::GroupList(vec![Group {
        id: "group-named-alice".to_string(),
        name: "Alice".to_string(),
        members: vec![],
        member_uuids: vec![],
        expiration_timer: None,
        is_member: true,
    }]));
    focus_legacy_row(&mut app, GROUP_854, true, "Alice");

    assert_eq!(
        targeted_author(&mut app, hint).as_deref(),
        Some(LEGACY_PEER),
        "status: {}",
        app.status_message
    );
}

/// A display name two people share, or one nobody has (e.g. the masked
/// number pre-v6 builds stored for a member with no name), names nobody:
/// the action is refused, never aimed at our own account or a name.
#[rstest]
fn legacy_row_in_group_with_ambiguous_or_unknown_name_is_refused(
    mut app: App,
    #[values("Alice", "+1***4321")] sender: &str,
    #[values(
        (ActionMenuHint::Reply, "reply"),
        (ActionMenuHint::React, "react"),
        (ActionMenuHint::PinToggle, "pin"),
        (ActionMenuHint::Vote, "vote")
    )]
    case: (ActionMenuHint, &str),
) {
    let (hint, action) = case;
    two_contacts(&mut app, "Alice");
    let ts = focus_legacy_row(&mut app, GROUP_854, true, sender);

    assert_eq!(targeted_author(&mut app, hint), None);
    assert_eq!(
        app.status_message,
        format!("can't {action}: this message's sender is unknown")
    );
    assert!(!app.has_overlay(), "no picker opened");
    let conv = &app.store.conversations[GROUP_854];
    let msg = &conv.messages[conv.find_msg_idx(ts).unwrap()];
    assert!(!msg.is_pinned);
    assert!(msg.reactions.is_empty());
}

/// The reaction send refuses on its own too (quick react skips the picker).
#[rstest]
fn legacy_row_with_ambiguous_name_refuses_reaction_send(mut app: App) {
    two_contacts(&mut app, "Alice");
    focus_legacy_row(&mut app, GROUP_854, true, "Alice");

    assert!(app.prepare_reaction_send_emoji("👍").is_none());
    assert_eq!(
        app.status_message,
        "can't react: this message's sender is unknown"
    );
}

/// Our own legacy rows (sender "you", no sender_id) still target our
/// account, in a 1:1 and in a group.
#[rstest]
fn outgoing_legacy_row_targets_own_account(
    mut app: App,
    #[values(false, true)] is_group: bool,
    #[values(
        ActionMenuHint::Reply,
        ActionMenuHint::React,
        ActionMenuHint::PinToggle,
        ActionMenuHint::Vote
    )]
    hint: ActionMenuHint,
) {
    two_contacts(&mut app, "Alice");
    let conv_id = if is_group { GROUP_854 } else { LEGACY_PEER };
    focus_legacy_row(&mut app, conv_id, is_group, "you");

    assert_eq!(
        targeted_author(&mut app, hint).as_deref(),
        Some("+10000000000"),
        "status: {}",
        app.status_message
    );
}

// --- Rows stored before #904: sender_id "unknown" ---
//
// Until #904 the signal-cli parser gave an envelope that named nobody the
// made-up id "unknown", and a group message from it was stored under that
// id (display name `short_name("unknown")`). Such a row is an
// unknown-sender row: no action addresses it, and nobody may mutate it.

/// What `short_name("unknown")` stored as the display name.
const PRE_904_UNKNOWN_NAME: &str = "un***nown";

#[rstest]
#[case::reply(ActionMenuHint::Reply, "reply")]
#[case::react(ActionMenuHint::React, "react")]
#[case::pin(ActionMenuHint::PinToggle, "pin")]
#[case::vote(ActionMenuHint::Vote, "vote")]
fn pre_904_unknown_id_row_refuses_targeted_actions(
    mut app: App,
    #[case] hint: ActionMenuHint,
    #[case] action: &str,
) {
    let ts = focus_stored_row(&mut app, GROUP_854, true, PRE_904_UNKNOWN_NAME, "unknown");

    assert_eq!(targeted_author(&mut app, hint), None);
    assert_eq!(
        app.status_message,
        format!("can't {action}: this message's sender is unknown")
    );
    assert!(!app.has_overlay(), "no picker opened");
    let conv = &app.store.conversations[GROUP_854];
    let msg = &conv.messages[conv.find_msg_idx(ts).unwrap()];
    assert!(!msg.is_pinned);
    assert!(msg.reactions.is_empty());
}

#[rstest]
fn pre_904_unknown_id_row_refuses_reaction_send(mut app: App) {
    focus_stored_row(&mut app, GROUP_854, true, PRE_904_UNKNOWN_NAME, "unknown");

    assert!(app.prepare_reaction_send_emoji("👍").is_none());
    assert_eq!(
        app.status_message,
        "can't react: this message's sender is unknown"
    );
}

/// Nobody can prove they wrote it, not even a sender whose id or name is
/// the old placeholder, whether the row is in memory or only in the DB.
#[rstest]
fn pre_904_unknown_id_row_cannot_be_remote_deleted_or_edited(
    mut app: App,
    #[values("+15550000009", "unknown", PRE_904_UNKNOWN_NAME)] sender: &str,
    #[values(true, false)] in_memory: bool,
) {
    let ts = focus_stored_row(&mut app, GROUP_854, true, PRE_904_UNKNOWN_NAME, "unknown");
    if !in_memory {
        app.store
            .conversations
            .get_mut(GROUP_854)
            .unwrap()
            .messages
            .clear();
    }

    app.handle_signal_event(SignalEvent::RemoteDeleteReceived {
        conv_id: GROUP_854.to_string(),
        sender: sender.to_string(),
        target_timestamp: ts,
    });
    app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: GROUP_854.to_string(),
        sender: sender.to_string(),
        sender_name: None,
        target_timestamp: ts,
        new_body: "rewritten".to_string(),
        mentions: vec![],
        text_styles: vec![],
        new_timestamp: ts + 1,
        is_outgoing: false,
    });

    let rows = app.db.load_messages_page(GROUP_854, 50, 0).unwrap();
    let row = rows.iter().find(|m| m.timestamp_ms == ts).unwrap();
    assert!(!row.is_deleted && !row.is_edited, "db row untouched");
    assert_eq!(row.body, "hi");
    if in_memory {
        let conv = &app.store.conversations[GROUP_854];
        let msg = &conv.messages[conv.find_msg_idx(ts).unwrap()];
        assert!(!msg.is_deleted && !msg.is_edited, "memory row untouched");
        assert_eq!(msg.body, "hi");
    }
}

#[rstest]
fn reaction_to_outgoing_message_targets_own_account(mut app: App) {
    let mut m = make_msg_with_ts("+10000000000", Some("mine"), Some(GROUP_854), true, 1_000);
    m.destination = None;
    app.handle_signal_event(SignalEvent::MessageReceived(m));
    assert!(app.store.conversations[GROUP_854].messages[0].is_outgoing());

    assert_eq!(react_to(&mut app, GROUP_854, 1_000, "👍"), "+10000000000");
}

#[rstest]
fn reaction_to_legacy_row_without_sender_id_falls_back_to_contact_lookup(mut app: App) {
    // Rows written before the sender_id column (schema v6) load with an
    // empty sender_id: the display-name lookup is all there is to go on.
    app.store
        .contact_names
        .insert("+15550000002".to_string(), "Bob".to_string());
    receive_group_msg(&mut app, "+15550000002", Some("Bob"), 1_000);
    app.store.conversations.get_mut(GROUP_854).unwrap().messages[0]
        .sender_id
        .clear();

    assert_eq!(react_to(&mut app, GROUP_854, 1_000, "👍"), "+15550000002");
}

#[rstest]
fn local_reaction_shares_db_key_with_received_reactions(mut app: App) {
    let author = "+15557654321";
    receive_group_msg(&mut app, author, None, 1_000);

    // React locally, then our other device changes it (sync echo, sender is
    // our own account), then another member reacts to the same message.
    assert_eq!(react_to(&mut app, GROUP_854, 1_000, "👍"), author);
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: GROUP_854.to_string(),
        emoji: "❤️".to_string(),
        sender: "+10000000000".to_string(),
        sender_name: None,
        target_author: author.to_string(),
        target_timestamp: 1_000,
        is_remove: false,
    });
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: GROUP_854.to_string(),
        emoji: "😂".to_string(),
        sender: "+15550000003".to_string(),
        sender_name: Some("Carol".to_string()),
        target_author: author.to_string(),
        target_timestamp: 1_000,
        is_remove: false,
    });

    // One row per reactor, all keyed on the author's wire id.
    let mut rows = app.db.load_reactions(GROUP_854).unwrap();
    rows.sort();
    assert_eq!(
        rows,
        vec![
            (
                1_000,
                author.to_string(),
                "❤️".to_string(),
                "you".to_string()
            ),
            (
                1_000,
                author.to_string(),
                "😂".to_string(),
                "+15550000003".to_string()
            ),
        ]
    );

    // The live message shows both, with ours updated in place.
    let reactions = &app.store.conversations[GROUP_854].messages[0].reactions;
    assert_eq!(reactions.len(), 2, "{reactions:?}");
    assert!(reactions.iter().any(|r| r.is_from_me() && r.emoji == "❤️"));
    assert!(
        reactions
            .iter()
            .any(|r| r.sender == "Carol" && r.emoji == "😂")
    );

    // Toggling ours off locally removes the synced row too: no orphan.
    assert_eq!(react_to(&mut app, GROUP_854, 1_000, "❤️"), author);
    let rows = app.db.load_reactions(GROUP_854).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].3, "+15550000003");
}

#[rstest]
fn synced_own_reaction_replaces_legacy_account_keyed_row(mut app: App) {
    // Before #854 a reaction synced from our other device was stored under
    // our account number; the next one must not leave that row behind.
    let author = "+15557654321";
    receive_group_msg(&mut app, author, None, 1_000);
    app.db
        .upsert_reaction(GROUP_854, 1_000, author, "+10000000000", "👍")
        .unwrap();

    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: GROUP_854.to_string(),
        emoji: "❤️".to_string(),
        sender: "+10000000000".to_string(),
        sender_name: None,
        target_author: author.to_string(),
        target_timestamp: 1_000,
        is_remove: false,
    });

    assert_eq!(
        app.db.load_reactions(GROUP_854).unwrap(),
        vec![(
            1_000,
            author.to_string(),
            "❤️".to_string(),
            "you".to_string()
        )]
    );
}

#[rstest]
fn local_reaction_replaces_legacy_account_keyed_row(mut app: App) {
    let author = "+15557654321";
    receive_group_msg(&mut app, author, None, 1_000);
    app.db
        .upsert_reaction(GROUP_854, 1_000, author, "+10000000000", "👍")
        .unwrap();

    react_to(&mut app, GROUP_854, 1_000, "❤️");

    assert_eq!(
        app.db.load_reactions(GROUP_854).unwrap(),
        vec![(
            1_000,
            author.to_string(),
            "❤️".to_string(),
            "you".to_string()
        )]
    );
}

#[test]
fn reaction_to_db_loaded_message_targets_sender_id() {
    let (mut app, db_path) = app_with_file_db();
    let author = "+15557654321";
    receive_group_msg(&mut app, author, None, 1_000);
    let config_path = db_path.parent().unwrap().join("config.toml");
    drop(app);

    let db = Database::open(&db_path).expect("reopen file db");
    let mut fresh = App::new("+10000000000".to_string(), db, &config_path);
    fresh.load_from_db().unwrap();
    assert_eq!(
        fresh.store.conversations[GROUP_854].messages[0].sender_id,
        author
    );

    assert_eq!(react_to(&mut fresh, GROUP_854, 1_000, "👍"), author);
}

#[test]
fn reloaded_reaction_attaches_to_its_author_on_shared_timestamp() {
    // Two members' messages can share a millisecond; a stored reaction
    // must come back on the message whose author it targets.
    let (mut app, db_path) = app_with_file_db();
    receive_group_msg(&mut app, "+15550000001", Some("Alice"), 1_000);
    receive_group_msg(&mut app, "+15550000002", Some("Bob"), 1_000);
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: GROUP_854.to_string(),
        emoji: "👍".to_string(),
        sender: "+15550000003".to_string(),
        sender_name: None,
        target_author: "+15550000002".to_string(),
        target_timestamp: 1_000,
        is_remove: false,
    });
    drop(app);

    let msgs = reload_messages(&db_path, GROUP_854);
    let bob = msgs.iter().find(|m| m.sender_id == "+15550000002").unwrap();
    let alice = msgs.iter().find(|m| m.sender_id == "+15550000001").unwrap();
    assert_eq!(bob.reactions.len(), 1);
    assert!(alice.reactions.is_empty());
}

#[rstest]
fn contact_list_resolves_reactions_and_quotes(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "+1", false, &app.db);

    // Simulate DB-loaded messages: one from a contact (+2=Bob), one from
    // a non-contact (+3=Charlie, known only from sender_id on a message)
    let conv = app.store.conversations.get_mut("+1").unwrap();
    conv.messages.push(DisplayMessage {
        sender: "Charlie".to_string(),
        body: "hey".to_string(),
        timestamp: chrono::Utc::now(),
        is_system: false,
        image_lines: None,
        image_path: None,
        status: None,
        timestamp_ms: 900,
        reactions: Vec::new(),
        mention_ranges: Vec::new(),
        style_ranges: Vec::new(),
        body_raw: None,
        mentions: Vec::new(),
        quote: None,
        is_edited: false,
        is_deleted: false,
        is_pinned: false,
        sender_id: "+3".to_string(), // Charlie's phone — not in contacts
        is_attachment: false,
        expires_in_seconds: 0,
        expiration_start_ms: 0,
        poll_data: None,
        poll_votes: Vec::new(),
        preview: None,
        preview_image_lines: None,
        preview_image_path: None,
        image_dims: None,
        preview_image_dims: None,
    });
    conv.messages.push(DisplayMessage {
        sender: "Alice".to_string(),
        body: "hello".to_string(),
        timestamp: chrono::Utc::now(),
        is_system: false,
        image_lines: None,
        image_path: None,
        status: None,
        timestamp_ms: 1000,
        reactions: vec![
            Reaction {
                emoji: "\u{1f44d}".to_string(),
                sender: "+2".to_string(),
                sender_id: "+2".to_string(),
            }, // contact
            Reaction {
                emoji: "\u{2764}".to_string(),
                sender: "+10000000000".to_string(),
                sender_id: "+10000000000".to_string(),
            }, // own account
            Reaction {
                emoji: "\u{1f602}".to_string(),
                sender: "+3".to_string(),
                sender_id: "+3".to_string(),
            }, // non-contact
        ],
        mention_ranges: Vec::new(),
        style_ranges: Vec::new(),
        body_raw: None,
        mentions: Vec::new(),
        // Quote from own account (should become "you")
        quote: Some(Quote {
            author: "+10000000000".to_string(),
            body: "quoted".to_string(),
            timestamp_ms: 500,
            author_id: "+10000000000".to_string(),
        }),
        is_edited: false,
        is_deleted: false,
        is_pinned: false,
        sender_id: "+1".to_string(),
        is_attachment: false,
        expires_in_seconds: 0,
        expiration_start_ms: 0,
        poll_data: None,
        poll_votes: Vec::new(),
        preview: None,
        preview_image_lines: None,
        preview_image_path: None,
        image_dims: None,
        preview_image_dims: None,
    });
    // A message with a quote from a non-contact
    conv.messages.push(DisplayMessage {
        sender: "you".to_string(),
        body: "reply".to_string(),
        timestamp: chrono::Utc::now(),
        is_system: false,
        image_lines: None,
        image_path: None,
        status: None,
        timestamp_ms: 1100,
        reactions: Vec::new(),
        mention_ranges: Vec::new(),
        style_ranges: Vec::new(),
        body_raw: None,
        mentions: Vec::new(),
        quote: Some(Quote {
            author: "+3".to_string(),
            body: "hey".to_string(),
            timestamp_ms: 900,
            author_id: "+3".to_string(),
        }),
        is_edited: false,
        is_deleted: false,
        is_pinned: false,
        sender_id: "+10000000000".to_string(),
        is_attachment: false,
        expires_in_seconds: 0,
        expiration_start_ms: 0,
        poll_data: None,
        poll_votes: Vec::new(),
        preview: None,
        preview_image_lines: None,
        preview_image_path: None,
        image_dims: None,
        preview_image_dims: None,
    });

    // Contact list arrives — only +2 is a formal contact
    app.handle_signal_event(SignalEvent::ContactList(vec![
        Contact {
            number: Some("+1".to_string()),
            name: Some("Alice".to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
        Contact {
            number: Some("+2".to_string()),
            name: Some("Bob".to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
    ]));

    let msgs = &app.store.conversations["+1"].messages;

    // Reactions resolved: +2→Bob (contact), own→you, +3→Charlie (from sender_id)
    assert_eq!(msgs[1].reactions[0].sender, "Bob");
    assert_eq!(msgs[1].reactions[1].sender, "you");
    assert_eq!(msgs[1].reactions[2].sender, "Charlie");

    // Quote authors resolved: own→you, +3→Charlie (from sender_id)
    assert_eq!(msgs[1].quote.as_ref().unwrap().author, "you");
    assert_eq!(msgs[2].quote.as_ref().unwrap().author, "Charlie");
}

// --- @Mention tests ---

#[rstest]
#[case("basic", &[("uuid-alice", "Alice")], "\u{FFFC} check this out",
        &[(0, 1, "uuid-alice")], "@Alice check this out", &["@Alice"])]
#[case("multiple", &[("uuid-alice", "Alice"), ("uuid-bob", "Bob")],
        "\u{FFFC} and \u{FFFC} should join",
        &[(0, 1, "uuid-alice"), (6, 1, "uuid-bob")],
        "@Alice and @Bob should join", &["@Alice", "@Bob"])]
#[case("unknown_uuid", &[], "\u{FFFC} said hi",
        &[(0, 1, "abcdef12-3456")], "@abcdef12 said hi", &["@abcdef12"])]
#[case("empty", &[], "no mentions here", &[], "no mentions here", &[])]
fn resolve_mentions_variants(
    mut app: App,
    #[case] _label: &str,
    #[case] uuid_names: &[(&str, &str)],
    #[case] body: &str,
    #[case] mention_data: &[(usize, usize, &str)],
    #[case] expected_body: &str,
    #[case] expected_tags: &[&str],
) {
    for (uuid, name) in uuid_names {
        app.store
            .uuid_to_name
            .insert(uuid.to_string(), name.to_string());
    }
    let mentions: Vec<Mention> = mention_data
        .iter()
        .map(|(start, length, uuid)| Mention {
            start: *start,
            length: *length,
            uuid: uuid.to_string(),
        })
        .collect();
    let (resolved, ranges) = app.store.resolve_mentions(body, &mentions);
    assert_eq!(resolved, expected_body);
    assert_eq!(ranges.len(), expected_tags.len());
    for (range, tag) in ranges.iter().zip(expected_tags.iter()) {
        assert_eq!(&resolved[range.0..range.1], *tag);
    }
}

#[rstest]
fn mention_reresolves_when_contact_arrives_after_message(mut app: App) {
    // Regression test for #283: message with mention arrives before
    // contact list is processed, so the mention initially falls back
    // to a truncated UUID. When the contact list arrives, the mention
    // should update to the real name.
    let msg = SignalMessage {
        source: "+15550001111".to_string(),
        source_name: None,
        source_uuid: Some("aaaaaaaa-1111-1111-1111-111111111111".to_string()),
        timestamp: chrono::Utc::now(),
        body: Some("hi \u{FFFC} welcome".to_string()),
        attachments: vec![],
        group_id: None,
        group_name: None,
        is_outgoing: false,
        destination: None,
        mentions: vec![Mention {
            start: 3,
            length: 1,
            uuid: "bbbbbbbb-2222-2222-2222-222222222222".to_string(),
        }],
        text_styles: vec![],
        quote: None,
        expires_in_seconds: 0,
        previews: Vec::new(),
        missing_sticker: None,
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    // Initial resolution falls back to truncated UUID.
    let body = &app.store.conversations["+15550001111"].messages[0].body;
    assert!(
        body.contains("@bbbbbbbb"),
        "expected truncated UUID fallback, got {body:?}"
    );

    // Contact list arrives with the mentioned user.
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+15550002222".to_string()),
        name: Some("Bob".to_string()),
        uuid: Some("bbbbbbbb-2222-2222-2222-222222222222".to_string()),
        username: None,
        expiration_timer: None,
    }]));

    // Mention should now resolve to the real name.
    let body = &app.store.conversations["+15550001111"].messages[0].body;
    assert_eq!(body, "hi @Bob welcome");
}

#[rstest]
fn mention_autocomplete_in_direct_chat(mut app: App) {
    // Create a 1:1 conversation with a known contact
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.active_conversation = Some("+1".to_string());
    app.input.buffer = "@Al".to_string();
    app.input.cursor = 3;
    app.update_autocomplete();

    // Should trigger mention autocomplete in 1:1 with the contact
    assert!(app.is_overlay(OverlayKind::Autocomplete));
    assert_eq!(app.autocomplete.mode, AutocompleteMode::Mention);
    assert_eq!(app.autocomplete.mention_candidates.len(), 1);
    assert_eq!(app.autocomplete.mention_candidates[0].1, "Alice");
}

#[rstest]
fn mention_autocomplete_in_group(mut app: App) {
    // Set up group with members
    app.store.groups.insert(
        "g1".to_string(),
        Group {
            id: "g1".to_string(),
            name: "Test Group".to_string(),
            members: vec!["+1".to_string(), "+2".to_string()],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    );
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store
        .contact_names
        .insert("+2".to_string(), "Bob".to_string());
    app.store
        .get_or_create_conversation("g1", "Test Group", true, &app.db);
    app.active_conversation = Some("g1".to_string());

    app.input.buffer = "@Al".to_string();
    app.input.cursor = 3;
    app.update_autocomplete();

    assert!(app.is_overlay(OverlayKind::Autocomplete));
    assert_eq!(app.autocomplete.mode, AutocompleteMode::Mention);
    assert_eq!(app.autocomplete.mention_candidates.len(), 1);
    assert_eq!(app.autocomplete.mention_candidates[0].1, "Alice");
}

#[rstest]
fn apply_mention_autocomplete(mut app: App) {
    // Set up group with members
    app.store.groups.insert(
        "g1".to_string(),
        Group {
            id: "g1".to_string(),
            name: "Test Group".to_string(),
            members: vec!["+1".to_string()],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    );
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store
        .number_to_uuid
        .insert("+1".to_string(), "uuid-alice".to_string());
    app.store
        .get_or_create_conversation("g1", "Test Group", true, &app.db);
    app.active_conversation = Some("g1".to_string());

    app.input.buffer = "Hey @Al".to_string();
    app.input.cursor = 7;
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));

    app.apply_autocomplete();
    assert_eq!(app.input.buffer, "Hey @Alice ");
    assert_eq!(app.autocomplete.pending_mentions.len(), 1);
    assert_eq!(app.autocomplete.pending_mentions[0].0, "Alice");
    assert_eq!(
        app.autocomplete.pending_mentions[0].1.as_deref(),
        Some("uuid-alice")
    );
}

#[rstest]
fn emoji_shortcode_autocomplete(mut app: App) {
    app.input.buffer = "hi :jo".to_string();
    app.input.cursor = app.input.buffer.len();
    app.update_autocomplete();

    assert!(app.is_overlay(OverlayKind::Autocomplete));
    assert_eq!(app.autocomplete.mode, AutocompleteMode::Emoji);
    assert_eq!(app.autocomplete.emoji_candidates[0].1, "joy");
    assert_eq!(app.autocomplete.emoji_candidates[0].0, "😂");

    app.apply_autocomplete();
    assert_eq!(app.input.buffer, "hi 😂");
    assert_eq!(app.input.cursor, "hi 😂".len());
    assert!(!app.is_overlay(OverlayKind::Autocomplete));
}

#[rstest]
fn emoji_shortcode_keeps_text_after_cursor(mut app: App) {
    app.input.buffer = "hi :joy there".to_string();
    app.input.cursor = "hi :jo".len();
    app.update_autocomplete();
    assert_eq!(app.autocomplete.mode, AutocompleteMode::Emoji);

    app.apply_autocomplete();
    assert_eq!(app.input.buffer, "hi 😂y there");
}

#[rstest]
fn emoji_popup_stays_closed_inside_a_finished_shortcode(mut app: App) {
    app.input.buffer = "x :heart: y".to_string();
    for cursor in ["x :he".len(), "x :heart".len()] {
        app.input.cursor = cursor;
        app.update_autocomplete();
        assert!(!app.is_overlay(OverlayKind::Autocomplete));
    }
}

/// Enter inserts from the popup, so a smiley must not open it.
#[rstest]
#[case::smiley("nice :DD", None)]
#[case::smiley_pp("nice :pp", None)]
#[case::two_letters("nice :ok", Some("ok"))]
#[case::inside_a_name("nice :bear", Some("bear"))]
#[case::only_inside_a_name("nice :eddy", Some("teddy_bear"))]
fn emoji_shortcodes_and_smileys(mut app: App, #[case] text: &str, #[case] first: Option<&str>) {
    app.input.buffer = text.to_string();
    app.input.cursor = text.len();
    app.update_autocomplete();
    let found = app.autocomplete.emoji_candidates.first();
    assert_eq!(found.map(|(_, code)| code.as_str()), first);
    assert_eq!(app.is_overlay(OverlayKind::Autocomplete), first.is_some());
}

#[rstest]
fn emoji_shortcode_does_not_trigger_on_url_or_short_prefix(mut app: App) {
    app.input.buffer = "see https://example.com".to_string();
    app.input.cursor = app.input.buffer.len();
    app.update_autocomplete();
    assert!(!app.is_overlay(OverlayKind::Autocomplete));

    app.input.buffer = "hi :j".to_string();
    app.input.cursor = app.input.buffer.len();
    app.update_autocomplete();
    assert!(!app.is_overlay(OverlayKind::Autocomplete));

    app.input.buffer = "hi :not_a_real_emoji_xyz".to_string();
    app.input.cursor = app.input.buffer.len();
    app.update_autocomplete();
    assert!(!app.is_overlay(OverlayKind::Autocomplete));
}

#[rstest]
fn prepare_outgoing_mentions(mut app: App) {
    app.autocomplete.pending_mentions = vec![("Alice".to_string(), Some("uuid-alice".to_string()))];

    let wire = crate::handlers::input::compose_text(&app, "Hey @Alice what's up").wire(&app);
    assert_eq!(wire.body, "Hey \u{FFFC} what's up");
    assert_eq!(wire.mentions.len(), 1);
    assert_eq!(wire.mentions[0].0, 4); // UTF-16 offset of U+FFFC
    assert_eq!(wire.mentions[0].1, "uuid-alice");
}

#[rstest]
fn prepare_outgoing_no_pending_mentions(app: App) {
    let wire = crate::handlers::input::compose_text(&app, "Hello world").wire(&app);
    assert_eq!(wire.body, "Hello world");
    assert!(wire.mentions.is_empty());
}

#[rstest]
fn send_text_parses_style_markup(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    app.input.buffer = "*bold* and _it_".to_string();
    app.input.cursor = app.input.buffer.len();
    let req = app.handle_input();

    let Some(SendRequest::Message {
        body, text_styles, ..
    }) = req
    else {
        panic!("expected SendRequest::Message");
    };
    assert_eq!(body, "bold and it");
    assert_eq!(
        text_styles,
        vec![(0, 4, StyleType::Bold), (9, 2, StyleType::Italic)]
    );

    // Local echo shows the stripped body with byte style ranges.
    let msg = app.store.conversations["+1"].messages.last().unwrap();
    assert_eq!(msg.body, "bold and it");
    assert_eq!(
        msg.style_ranges,
        vec![(0, 4, StyleType::Bold), (9, 11, StyleType::Italic)]
    );
}

#[rstest]
fn send_text_styles_shift_mention_offsets(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.autocomplete.pending_mentions = vec![("Alice".to_string(), Some("uuid-alice".to_string()))];

    app.input.buffer = "*hey* @Alice".to_string();
    app.input.cursor = app.input.buffer.len();
    let req = app.handle_input();

    let Some(SendRequest::Message {
        body,
        mentions,
        text_styles,
        ..
    }) = req
    else {
        panic!("expected SendRequest::Message");
    };
    assert_eq!(body, "hey \u{FFFC}");
    // "@Alice" replaced at UTF-16 offset 6 in "*hey* \u{FFFC}"; stripping the
    // two markers before it shifts the mention to offset 4.
    assert_eq!(mentions, vec![(4, "uuid-alice".to_string())]);
    assert_eq!(text_styles, vec![(0, 3, StyleType::Bold)]);
}

#[rstest]
fn send_text_without_markup_is_unchanged(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    app.input.buffer = "snake_case and 2 * 3".to_string();
    app.input.cursor = app.input.buffer.len();
    let req = app.handle_input();

    let Some(SendRequest::Message {
        body, text_styles, ..
    }) = req
    else {
        panic!("expected SendRequest::Message");
    };
    assert_eq!(body, "snake_case and 2 * 3");
    assert!(text_styles.is_empty());
}

#[rstest]
fn contact_list_builds_uuid_maps(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+1".to_string()),
        name: Some("Alice".to_string()),
        uuid: Some("uuid-alice".to_string()),
        username: None,
        expiration_timer: None,
    }]));

    assert_eq!(app.store.uuid_to_name.get("uuid-alice").unwrap(), "Alice");
    assert_eq!(app.store.number_to_uuid.get("+1").unwrap(), "uuid-alice");
}

#[rstest]
fn contact_list_builds_username_maps(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![
        Contact {
            number: Some("+1".to_string()),
            name: Some("Alice".to_string()),
            uuid: Some("uuid-alice".to_string()),
            username: Some("alice.42".to_string()),
            expiration_timer: None,
        },
        // Username-only contact: no phone number, keyed by uuid (#612)
        Contact {
            number: None,
            name: Some("Carol".to_string()),
            uuid: Some("uuid-carol".to_string()),
            username: Some("carol.99".to_string()),
            expiration_timer: None,
        },
    ]));

    // conv-key → username (for display)
    assert_eq!(app.store.usernames.get("+1").unwrap(), "alice.42");
    assert_eq!(app.store.usernames.get("uuid-carol").unwrap(), "carol.99");
    // username (lowercased) → conv-key (for /join @handle resolution)
    assert_eq!(app.store.username_to_id.get("alice.42").unwrap(), "+1");
    assert_eq!(
        app.store.username_to_id.get("carol.99").unwrap(),
        "uuid-carol"
    );
    // Username-only contact's display name lands under its uuid key
    assert_eq!(app.store.contact_names.get("uuid-carol").unwrap(), "Carol");
}

#[rstest]
fn contact_list_username_only_without_profile_name_displays_handle(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: None,
        name: None,
        uuid: Some("uuid-dave".to_string()),
        username: Some("dave.7".to_string()),
        expiration_timer: None,
    }]));

    // No profile name → the @handle is the identity we can show (#612)
    assert_eq!(app.store.contact_names.get("uuid-dave").unwrap(), "@dave.7");
}

#[rstest]
fn group_list_stores_groups(mut app: App) {
    app.handle_signal_event(SignalEvent::GroupList(vec![Group {
        id: "g1".to_string(),
        name: "Test".to_string(),
        members: vec!["+1".to_string(), "+2".to_string()],
        member_uuids: vec![],
        expiration_timer: None,
        is_member: true,
    }]));

    assert!(app.store.groups.contains_key("g1"));
    assert_eq!(app.store.groups["g1"].members.len(), 2);
}

#[rstest]
fn incoming_message_resolves_mentions(mut app: App) {
    app.store
        .uuid_to_name
        .insert("uuid-bob".to_string(), "Bob".to_string());

    let msg = SignalMessage {
        source: "+1".to_string(),
        source_name: Some("Alice".to_string()),
        source_uuid: None,
        timestamp: chrono::Utc::now(),
        body: Some("\u{FFFC} check this".to_string()),
        attachments: vec![],
        group_id: None,
        group_name: None,
        is_outgoing: false,
        destination: None,
        mentions: vec![Mention {
            start: 0,
            length: 1,
            uuid: "uuid-bob".to_string(),
        }],
        text_styles: vec![],
        quote: None,
        expires_in_seconds: 0,
        previews: Vec::new(),
        missing_sticker: None,
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    let conv = &app.store.conversations["+1"];
    assert_eq!(conv.messages[0].body, "@Bob check this");
    assert_eq!(conv.messages[0].mention_ranges.len(), 1);
}

#[rstest]
fn backspace_at_zero_clears_pending_attachment(mut app: App) {
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    app.input.cursor = 0;
    app.input.buffer.clear();

    app.apply_input_edit(KeyCode::Backspace);
    assert!(app.pending_attachment.is_none());
}

#[rstest]
fn empty_text_with_attachment_sends(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    app.input.buffer.clear();
    app.input.cursor = 0;

    let result = app.handle_input();
    assert!(result.is_some());
    // Attachment should be consumed
    assert!(app.pending_attachment.is_none());
}

#[rstest]
fn attach_no_conversation_shows_error(mut app: App) {
    app.active_conversation = None;
    app.open_file_browser();
    assert!(!app.is_overlay(OverlayKind::FilePicker));
    assert!(app.status_message.contains("No active conversation"));
}

#[rstest]
fn clears_attachment_on_next_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.next_conversation();
    assert!(app.pending_attachment.is_none());
}

// Reproduces #481: an edit or reply started in conversation A must not
// survive a switch, or the next Enter sends the new text as an edit /
// quoted reply in A instead of a plain message in B.
#[rstest]
fn clears_edit_and_reply_targets_on_next_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.editing_message = edit_target(1000, "+1");
    app.reply_target = reply_target(1000, "+1");
    app.next_conversation();
    assert!(app.editing_message.is_none());
    assert!(app.reply_target.is_none());
}

#[rstest]
fn clears_edit_and_reply_targets_on_prev_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.editing_message = edit_target(1000, "+1");
    app.reply_target = reply_target(1000, "+1");
    app.prev_conversation();
    assert!(app.editing_message.is_none());
    assert!(app.reply_target.is_none());
}

#[rstest]
fn join_known_username_opens_conversation(mut app: App) {
    // Username-only contact learned from the contact list (#612)
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: None,
        name: Some("Carol".to_string()),
        uuid: Some("uuid-carol".to_string()),
        username: Some("carol.99".to_string()),
        expiration_timer: None,
    }]));

    app.join_conversation("@carol.99");

    assert!(
        app.pending.trigger_sends.is_empty(),
        "known username needs no resolution"
    );
    assert_eq!(app.active_conversation.as_deref(), Some("uuid-carol"));
    let conv = app.store.conversations.get("uuid-carol").unwrap();
    assert_eq!(conv.name, "Carol");
    assert!(!conv.is_group);
}

#[rstest]
fn join_unknown_full_username_queues_resolve_request(mut app: App) {
    app.input.buffer = "/join @ghost.1".to_string();
    app.input.cursor = app.input.buffer.len();
    let req = app.handle_input();

    // The request is queued on pending.trigger_sends (drained by the main
    // loop) so every join_conversation call site dispatches it uniformly —
    // not returned, which only the composer path would propagate (#612).
    assert!(req.is_none());
    assert_eq!(app.pending.trigger_sends.len(), 1);
    assert!(matches!(
        &app.pending.trigger_sends[0],
        SendRequest::ResolveUsername { username } if username == "ghost.1"
    ));
    // Pending marker survives until the UserStatusList response correlates
    assert_eq!(app.pending.username_resolve.as_deref(), Some("ghost.1"));
    assert!(app.active_conversation.is_none());
}

#[rstest]
fn join_group_id_in_contact_names_does_not_create_1to1(mut app: App) {
    // handle_group_list stores group_id → name in contact_names; the
    // known-contact-key fallback must not resurrect a deleted group
    // conversation as a 1:1 (#612 review).
    app.handle_signal_event(SignalEvent::GroupList(vec![Group {
        id: "g1".to_string(),
        name: "Family".to_string(),
        members: vec![],
        member_uuids: vec![],
        expiration_timer: None,
        is_member: true,
    }]));
    app.store.conversations.remove("g1");
    app.store.conversation_order.retain(|c| c != "g1");

    app.join_conversation("g1");

    assert!(app.store.conversations.is_empty());
    assert!(app.status_message.contains("not found"));
}

#[rstest]
fn user_status_without_matching_entry_clears_pending(mut app: App) {
    app.join_conversation("@ghost.1");
    assert!(app.pending.username_resolve.is_some());

    app.handle_signal_event(SignalEvent::UserStatusList(vec![]));

    assert!(app.pending.username_resolve.is_none());
    assert!(app.status_message.contains("ghost.1"));
    assert!(app.active_conversation.is_none());
}

#[rstest]
fn get_user_status_rpc_error_clears_pending(mut app: App) {
    app.join_conversation("@ghost.1");
    assert!(app.pending.username_resolve.is_some());

    app.handle_signal_event(SignalEvent::Error(
        "getUserStatus: Invalid username".to_string(),
    ));

    assert!(app.pending.username_resolve.is_none());
}

#[rstest]
fn user_status_reuses_phone_keyed_identity(mut app: App) {
    // Alice is already known by phone number; resolving her username must not
    // create a second, uuid-keyed conversation (#612 review).
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+1".to_string()),
        name: Some("Alice".to_string()),
        uuid: Some("uuid-alice".to_string()),
        username: None,
        expiration_timer: None,
    }]));
    app.join_conversation("@alice.42");
    assert!(app.pending.username_resolve.is_some());

    app.handle_signal_event(SignalEvent::UserStatusList(vec![UserStatus {
        recipient: "alice.42".to_string(),
        username: Some("alice.42".to_string()),
        uuid: Some("uuid-alice".to_string()),
        registered: true,
    }]));

    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
    assert!(!app.store.conversations.contains_key("uuid-alice"));
    assert_eq!(app.store.usernames.get("+1").unwrap(), "alice.42");
}

#[rstest]
fn contact_list_does_not_downgrade_learned_name(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: None,
        name: Some("Carol".to_string()),
        uuid: Some("uuid-carol".to_string()),
        username: Some("carol.99".to_string()),
        expiration_timer: None,
    }]));
    // Second sync without a profile name (e.g. profile fetch failed)
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: None,
        name: None,
        uuid: Some("uuid-carol".to_string()),
        username: Some("carol.99".to_string()),
        expiration_timer: None,
    }]));

    assert_eq!(app.store.contact_names.get("uuid-carol").unwrap(), "Carol");
}

#[rstest]
fn join_at_target_matches_existing_conversation_name(mut app: App) {
    // After a restart the username maps are empty until listContacts arrives;
    // an existing conversation literally named "@carol.99" must still be
    // joinable without a network round-trip (#612 review).
    app.store
        .get_or_create_conversation("uuid-carol", "@carol.99", false, &app.db);

    app.join_conversation("@carol.99");

    assert_eq!(app.active_conversation.as_deref(), Some("uuid-carol"));
    assert!(app.pending.username_resolve.is_none());
    assert!(app.pending.trigger_sends.is_empty());
}

#[rstest]
fn contact_row_has_conversation_resolves_handles(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: None,
        name: Some("Carol".to_string()),
        uuid: Some("uuid-carol".to_string()),
        username: Some("carol.99".to_string()),
        expiration_timer: None,
    }]));
    app.store
        .get_or_create_conversation("uuid-carol", "Carol", false, &app.db);

    // The contacts overlay displays "@carol.99" but the conversation is keyed
    // by uuid; the checkmark lookup must bridge the two (#612 review).
    assert!(app.contact_row_has_conversation("@carol.99"));
    assert!(!app.contact_row_has_conversation("+1"));
}

#[rstest]
fn join_autocomplete_includes_username_only_contacts(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: None,
        name: Some("Carol".to_string()),
        uuid: Some("uuid-carol".to_string()),
        username: Some("carol.99".to_string()),
        expiration_timer: None,
    }]));
    app.input.buffer = "/join car".to_string();
    app.update_autocomplete();

    assert!(app.is_overlay(OverlayKind::Autocomplete));
    let found = app
        .autocomplete
        .join_candidates
        .iter()
        .any(|(display, value)| display.contains("@carol.99") && value == "@carol.99");
    assert!(
        found,
        "expected @carol.99 candidate, got {:?}",
        app.autocomplete.join_candidates
    );
}

#[rstest]
fn join_unknown_username_without_discriminator_errors(mut app: App) {
    app.join_conversation("@nosuchperson");

    // Cannot resolve without a discriminator: no pending, no queued request
    assert!(app.pending.username_resolve.is_none());
    assert!(app.pending.trigger_sends.is_empty());
    assert!(app.active_conversation.is_none());
    assert!(app.status_message.contains("nosuchperson"));
}

#[rstest]
fn join_known_contact_key_creates_conversation(mut app: App) {
    // Selecting a username-only contact in the contacts overlay joins by its
    // uuid key even though no conversation exists yet (#612).
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: None,
        name: Some("Carol".to_string()),
        uuid: Some("uuid-carol".to_string()),
        username: Some("carol.99".to_string()),
        expiration_timer: None,
    }]));

    app.join_conversation("uuid-carol");

    assert_eq!(app.active_conversation.as_deref(), Some("uuid-carol"));
    assert_eq!(
        app.store.conversations.get("uuid-carol").unwrap().name,
        "Carol"
    );
}

#[rstest]
fn contacts_filter_shows_handle_for_username_only_contact(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![
        Contact {
            number: Some("+1".to_string()),
            name: Some("Alice".to_string()),
            uuid: Some("uuid-alice".to_string()),
            username: Some("alice.42".to_string()),
            expiration_timer: None,
        },
        Contact {
            number: None,
            name: Some("Carol".to_string()),
            uuid: Some("uuid-carol".to_string()),
            username: Some("carol.99".to_string()),
            expiration_timer: None,
        },
    ]));

    app.refresh_contacts_filter();

    // Phone contacts keep their number as the identifier; uuid-keyed contacts
    // show their @handle instead of an opaque uuid (#612)
    assert!(
        app.contacts_overlay
            .filtered
            .contains(&("+1".to_string(), "Alice".to_string()))
    );
    assert!(
        app.contacts_overlay
            .filtered
            .contains(&("@carol.99".to_string(), "Carol".to_string()))
    );
}

#[rstest]
fn display_title_appends_username_when_enabled(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+1".to_string()),
        name: Some("Alice".to_string()),
        uuid: Some("uuid-alice".to_string()),
        username: Some("alice.42".to_string()),
        expiration_timer: None,
    }]));
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);

    assert!(app.store.show_usernames, "defaults on");
    assert_eq!(app.store.display_title("+1"), "Alice (@alice.42)");

    app.store.show_usernames = false;
    assert_eq!(app.store.display_title("+1"), "Alice");
}

#[rstest]
fn display_title_skips_username_when_name_is_the_handle(mut app: App) {
    // Username-only contact with no profile name: the conversation is already
    // named "@dave.7" — don't render "@dave.7 (@dave.7)" (#612)
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: None,
        name: None,
        uuid: Some("uuid-dave".to_string()),
        username: Some("dave.7".to_string()),
        expiration_timer: None,
    }]));
    app.join_conversation("@dave.7");

    assert_eq!(app.store.display_title("uuid-dave"), "@dave.7");
}

#[rstest]
fn display_title_plain_for_groups_and_unknown(mut app: App) {
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    assert_eq!(app.store.display_title("g1"), "Family");
    assert_eq!(app.store.display_title("missing"), "missing");
}

#[test]
fn config_show_usernames_defaults_true() {
    assert!(crate::config::Config::default().show_usernames);
}

#[rstest]
fn user_status_resolves_pending_username_join(mut app: App) {
    app.join_conversation("@carol.99");
    assert_eq!(app.pending.username_resolve.as_deref(), Some("carol.99"));

    app.handle_signal_event(SignalEvent::UserStatusList(vec![UserStatus {
        recipient: "carol.99".to_string(),
        username: Some("carol.99".to_string()),
        uuid: Some("uuid-carol".to_string()),
        registered: true,
    }]));

    assert!(app.pending.username_resolve.is_none());
    assert_eq!(app.active_conversation.as_deref(), Some("uuid-carol"));
    assert_eq!(
        app.store.conversations.get("uuid-carol").unwrap().name,
        "@carol.99"
    );
    // Future contact-list refreshes and /join hits resolve via the maps
    assert_eq!(app.store.usernames.get("uuid-carol").unwrap(), "carol.99");
    assert_eq!(
        app.store.username_to_id.get("carol.99").unwrap(),
        "uuid-carol"
    );
}

#[rstest]
fn user_status_unregistered_reports_error(mut app: App) {
    app.join_conversation("@ghost.1");
    assert_eq!(app.pending.username_resolve.as_deref(), Some("ghost.1"));

    app.handle_signal_event(SignalEvent::UserStatusList(vec![UserStatus {
        recipient: "ghost.1".to_string(),
        username: None,
        uuid: None,
        registered: false,
    }]));

    assert!(app.pending.username_resolve.is_none());
    assert!(app.active_conversation.is_none());
    assert!(app.store.conversations.is_empty());
    assert!(app.status_message.contains("ghost.1"));
}

#[rstest]
fn user_status_without_pending_join_is_ignored(mut app: App) {
    app.handle_signal_event(SignalEvent::UserStatusList(vec![UserStatus {
        recipient: "random.5".to_string(),
        username: Some("random.5".to_string()),
        uuid: Some("uuid-random".to_string()),
        registered: true,
    }]));

    assert!(app.active_conversation.is_none());
    assert!(app.store.conversations.is_empty());
}

#[rstest]
fn clears_edit_and_reply_targets_on_join_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.editing_message = edit_target(1000, "+1");
    app.reply_target = reply_target(1000, "+1");
    app.join_conversation("+2");
    assert!(app.editing_message.is_none());
    assert!(app.reply_target.is_none());
}

#[rstest]
fn history_browse_state_does_not_bleed_across_conv_switch(mut app: App) {
    // Reproduces #362: pressing Up in conversation A starts history browsing
    // (sets history_index and history_draft). Switching to conversation B
    // must clear that browse state so pressing Down in B does nothing.
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    app.input.history = vec!["earlier".to_string()];
    app.input.buffer = "in-progress draft".to_string();
    app.input.cursor = "in-progress draft".len();

    app.history_up();
    assert_eq!(app.input.buffer, "earlier");
    assert_eq!(app.input.history_index, Some(0));
    assert_eq!(app.input.history_draft, "in-progress draft");

    app.next_conversation();

    assert_eq!(app.active_conversation.as_deref(), Some("+2"));
    assert!(app.input.buffer.is_empty(), "buffer should be cleared");
    assert_eq!(app.input.cursor, 0);
    assert_eq!(app.input.history_index, None);
    assert_eq!(app.input.history_draft, "");
    assert_eq!(
        app.input.history,
        vec!["earlier".to_string()],
        "session history must be preserved across switches"
    );
}

#[rstest]
fn spinner_pauses_during_sync(app: App) {
    // Default state on a fresh App: loading=true AND sync.active=true
    // (SyncState::new initializes active=true). The fix for #326 requires
    // the spinner to pause in this overlap window so its 50ms tick rate
    // doesn't bypass the sync redraw throttle in main's event loop.
    assert!(app.loading);
    assert!(app.sync.active);
    assert!(
        !app.should_tick_spinner(),
        "spinner must not tick while sync is active"
    );
}

#[rstest]
fn spinner_ticks_after_sync_ends_but_loading_continues(mut app: App) {
    // Sync ended (no more incoming burst) but contact list hasn't arrived
    // yet, so loading is still true. Spinner should resume so the user
    // sees the "Loading contacts..." status animate.
    app.sync.active = false;
    assert!(app.loading);
    assert!(app.should_tick_spinner());
}

#[rstest]
fn spinner_does_not_tick_when_loading_is_false(mut app: App) {
    // Steady-state app: nothing to spin for.
    app.loading = false;
    app.sync.active = false;
    assert!(!app.should_tick_spinner());
}

#[rstest]
fn clears_attachment_on_part_command(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    app.input.buffer = "/part".to_string();
    app.input.cursor = 5;
    app.handle_input();
    assert!(app.pending_attachment.is_none());
}

#[rstest]
fn search_opens_overlay(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    // Insert a message into the DB so search has something to find
    app.db
        .insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "hello world",
            false,
            None,
            1000,
        )
        .unwrap();

    app.input.buffer = "/search hello".to_string();
    app.input.cursor = 13;
    app.handle_input();

    assert!(app.is_overlay(OverlayKind::Search));
    assert_eq!(app.search.query, "hello");
    assert!(!app.search.results.is_empty());
    assert_eq!(app.search.results[0].body, "hello world");
}

#[rstest]
fn search_without_query_shows_error(mut app: App) {
    app.input.buffer = "/search".to_string();
    app.input.cursor = 7;
    app.handle_input();

    assert!(!app.is_overlay(OverlayKind::Search));
    assert!(app.status_message.contains("requires"));
}

#[rstest]
fn search_overlay_esc_closes(mut app: App) {
    app.open_overlay(OverlayKind::Search);
    app.search.query = "test".to_string();

    app.handle_search_key(KeyCode::Esc);

    assert!(!app.is_overlay(OverlayKind::Search));
    assert!(app.search.query.is_empty());
}

#[rstest]
fn search_overlay_typing_refines(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.db
        .insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "hello world",
            false,
            None,
            1000,
        )
        .unwrap();
    app.db
        .insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:01:00Z",
            "goodbye world",
            false,
            None,
            2000,
        )
        .unwrap();

    app.open_overlay(OverlayKind::Search);
    app.search.query = "hello".to_string();
    app.search.run(app.active_conversation.as_deref(), &app.db);
    assert_eq!(app.search.results.len(), 1);

    // Type more to search for "world" instead
    app.search.query = "world".to_string();
    app.search.run(app.active_conversation.as_deref(), &app.db);
    assert_eq!(app.search.results.len(), 2);
}

/// Seed `n` messages in `+1` (oldest first, timestamps 1000 + 2i), one of
/// them "the needle message", then load the newest page the way startup does.
fn seed_search_history(app: &mut App, n: i64, needle_idx: i64) {
    app.db.upsert_conversation("+1", "Alice", false).unwrap();
    for i in 0..n {
        let body = if i == needle_idx {
            "the needle message".to_string()
        } else {
            format!("filler {i}")
        };
        app.db
            .insert_message(
                "+1",
                "Alice",
                "2025-01-01T00:00:00Z",
                &body,
                false,
                None,
                1000 + 2 * i,
            )
            .unwrap();
    }
    app.load_from_db().unwrap();
    app.join_conversation("+1");
}

fn search_and_select_needle(app: &mut App) {
    app.input.buffer = "/search needle".to_string();
    app.input.cursor = app.input.buffer.len();
    app.handle_input();
    assert_eq!(app.search.results.len(), 1);
    app.handle_search_key(KeyCode::Enter);
}

fn screen_text(app: &mut App, width: u16, height: u16) -> String {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal.draw(|f| crate::ui::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer().clone();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// #821: a hit older than the loaded page used to just close the overlay.
#[rstest]
fn search_enter_jumps_to_message_older_than_loaded_page(mut app: App) {
    seed_search_history(&mut app, 300, 5);
    assert!(
        app.store.conversations["+1"]
            .messages
            .iter()
            .all(|m| m.body != "the needle message"),
        "precondition: the hit is outside the first page"
    );

    search_and_select_needle(&mut app);

    let conv = &app.store.conversations["+1"];
    let focused = app
        .scroll
        .focused_index
        .map(|i| conv.messages[i].body.clone());
    assert_eq!(focused.as_deref(), Some("the needle message"));
    assert_eq!(app.mode, InputMode::Normal);
    assert!(!app.is_overlay(OverlayKind::Search));
    // 300 messages exceed the render window of a 24-row terminal, so this
    // also checks the window is widened to reach the target.
    let screen = screen_text(&mut app, 100, 24);
    assert!(
        screen.contains("the needle message"),
        "not on screen:\n{screen}"
    );
}

/// Make the newest loaded message quote the message at `quote_ts` and
/// focus it, as if the user had scrolled onto it.
fn focus_newest_quoting(app: &mut App, quote_ts: i64) -> String {
    let conv = app.store.conversations.get_mut("+1").unwrap();
    let last = conv.messages.len() - 1;
    conv.messages[last].quote = Some(Quote {
        author: "Alice".to_string(),
        body: "the needle message".to_string(),
        timestamp_ms: quote_ts,
        author_id: "+1".to_string(),
    });
    app.scroll.focused_index = Some(last);
    conv.messages[last].body.clone()
}

fn focused_body(app: &App) -> Option<String> {
    let conv = &app.store.conversations["+1"];
    app.scroll
        .focused_index
        .map(|i| conv.messages[i].body.clone())
}

/// Jumping to a quote older than the loaded page pages history in, like
/// search does (#821), instead of "Quoted message not in loaded history".
/// Jump-back then returns to the quoting message even though paging in
/// shifted every index.
#[rstest]
fn jump_to_quote_pages_in_older_quoted_message(mut app: App) {
    seed_search_history(&mut app, 300, 5);
    let quoting = focus_newest_quoting(&mut app, 1000 + 2 * 5);

    app.jump_to_quote();

    assert_eq!(focused_body(&app).as_deref(), Some("the needle message"));
    let screen = screen_text(&mut app, 100, 24);
    assert!(
        screen.contains("the needle message"),
        "not on screen:\n{screen}"
    );

    app.jump_back();
    assert_eq!(focused_body(&app), Some(quoting));
    assert!(app.scroll.jump_stack.is_empty());
}

/// A quoted message that is gone (deleted, or from before this device was
/// linked) says so and leaves the cursor and jump-back stack alone.
#[rstest]
fn jump_to_quote_missing_message_reports_not_found(mut app: App) {
    seed_search_history(&mut app, 300, 5);
    // Between message 150 (ts 1300) and 151 (ts 1302): one page back.
    let quoting = focus_newest_quoting(&mut app, 1301);

    app.jump_to_quote();

    assert_eq!(app.status_message, "Quoted message not found in history");
    assert_eq!(focused_body(&app), Some(quoting));
    assert!(app.scroll.jump_stack.is_empty());
}

/// Guard: a hit in the loaded page still jumps and is drawn.
#[rstest]
fn search_enter_jumps_to_loaded_message(mut app: App) {
    seed_search_history(&mut app, 30, 5);
    search_and_select_needle(&mut app);

    let conv = &app.store.conversations["+1"];
    let focused = app
        .scroll
        .focused_index
        .map(|i| conv.messages[i].body.clone());
    assert_eq!(focused.as_deref(), Some("the needle message"));
    let screen = screen_text(&mut app, 100, 24);
    assert!(
        screen.contains("the needle message"),
        "not on screen:\n{screen}"
    );
}

/// A hit that is gone from the DB (deleted since the search ran) says so
/// instead of closing silently, and paging stops once the loaded history
/// reaches back past the target.
#[rstest]
fn search_select_missing_message_reports_not_found(mut app: App) {
    seed_search_history(&mut app, 300, 5);
    assert_eq!(app.store.conversations["+1"].messages.len(), 100);

    // Between message 150 (ts 1300) and 151 (ts 1302): one page back.
    app.search.open("needle".to_string(), Some("+1"), &app.db);
    let mut hit = app.search.results[0].clone();
    hit.timestamp_ms = 1301;
    app.dispatch_search_action(SearchAction::Select {
        hit,
        status: Some("1/1".to_string()),
    });

    assert_eq!(app.status_message, "Message not found in history");
    assert_eq!(app.scroll.focused_index, None);
    assert_eq!(app.store.conversations["+1"].messages.len(), 200);
}

#[rstest]
fn system_message_inserted_with_is_system_true(mut app: App) {
    let ts = chrono::Utc::now();
    let ts_ms = ts.timestamp_millis();
    app.handle_signal_event(SignalEvent::SystemMessage {
        conv_id: "+15551234567".to_string(),
        is_group: false,
        body: "Missed voice call".to_string(),
        timestamp: ts,
        timestamp_ms: ts_ms,
    });

    assert!(app.store.conversations.contains_key("+15551234567"));
    let conv = &app.store.conversations["+15551234567"];
    assert_eq!(conv.messages.len(), 1);
    assert!(conv.messages[0].is_system);
    assert_eq!(conv.messages[0].body, "Missed voice call");
    assert!(conv.messages[0].sender.is_empty());
}

#[rstest]
fn unread_bar_clears_on_active_incoming_message(mut app: App) {
    app.sync.active = false;

    // Deliver a message while conversation is NOT active → creates unread
    let msg1 = SignalMessage {
        source_name: Some("Alice".to_string()),
        ..make_msg("+15551234567", Some("first"), None, false)
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg1));

    // Conversation exists with 1 message, last_read_index should be 0 (unread)
    assert_eq!(app.store.conversations["+15551234567"].messages.len(), 1);
    let read_idx = app
        .store
        .last_read_index
        .get("+15551234567")
        .copied()
        .unwrap_or(0);
    assert_eq!(read_idx, 0);

    // Now make it the active conversation
    app.active_conversation = Some("+15551234567".to_string());

    // Deliver another message while conversation IS active
    let msg2 = SignalMessage {
        source_name: Some("Alice".to_string()),
        ..make_msg("+15551234567", Some("second"), None, false)
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg2));

    // last_read_index should now equal messages.len() → no unread bar
    let total = app.store.conversations["+15551234567"].messages.len();
    let read_idx = app.store.last_read_index["+15551234567"];
    assert_eq!(total, 2);
    assert_eq!(read_idx, total);
}

#[rstest]
fn read_sync_advances_read_marker_and_clears_unread(mut app: App) {
    // Create a conversation with 3 messages (all incoming, unread)
    let msg = |body: &str, ts_ms: i64| SignalMessage {
        source: "+15551234567".to_string(),
        source_name: Some("Alice".to_string()),
        timestamp: DateTime::from_timestamp_millis(ts_ms).unwrap(),
        body: Some(body.to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg("one", 1000)));
    app.handle_signal_event(SignalEvent::MessageReceived(msg("two", 2000)));
    app.handle_signal_event(SignalEvent::MessageReceived(msg("three", 3000)));

    assert_eq!(app.store.conversations["+15551234567"].unread, 3);
    assert_eq!(
        app.store
            .last_read_index
            .get("+15551234567")
            .copied()
            .unwrap_or(0),
        0
    );

    // Simulate reading through timestamp 2000 on another device
    app.handle_signal_event(SignalEvent::ReadSyncReceived {
        read_messages: vec![("+15551234567".to_string(), 2000)],
    });

    // Read marker should advance to index 2 (after msg "one" and "two")
    assert_eq!(app.store.last_read_index["+15551234567"], 2);
    // Only "three" should remain unread
    assert_eq!(app.store.conversations["+15551234567"].unread, 1);
}

#[rstest]
fn read_sync_does_not_retreat_read_marker(mut app: App) {
    let msg = |body: &str, ts_ms: i64| SignalMessage {
        source: "+15551234567".to_string(),
        source_name: Some("Alice".to_string()),
        timestamp: DateTime::from_timestamp_millis(ts_ms).unwrap(),
        body: Some(body.to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg("one", 1000)));
    app.handle_signal_event(SignalEvent::MessageReceived(msg("two", 2000)));
    app.handle_signal_event(SignalEvent::MessageReceived(msg("three", 3000)));

    // First sync reads up to ts 3000 (all messages)
    app.handle_signal_event(SignalEvent::ReadSyncReceived {
        read_messages: vec![("+15551234567".to_string(), 3000)],
    });
    assert_eq!(app.store.last_read_index["+15551234567"], 3);
    assert_eq!(app.store.conversations["+15551234567"].unread, 0);

    // A stale sync for ts 1000 should NOT retreat the read marker
    app.handle_signal_event(SignalEvent::ReadSyncReceived {
        read_messages: vec![("+15551234567".to_string(), 1000)],
    });
    assert_eq!(app.store.last_read_index["+15551234567"], 3);
    assert_eq!(app.store.conversations["+15551234567"].unread, 0);
}

// --- Text style resolution tests ---

#[rstest]
fn text_style_ranges_resolved_to_byte_offsets(app: App) {
    // ASCII body: "hello bold world"
    // "bold" is at UTF-16 offset 6, length 4
    let body = "hello bold world";
    let styles = vec![
        TextStyle {
            start: 6,
            length: 4,
            style: StyleType::Bold,
        },
        TextStyle {
            start: 11,
            length: 5,
            style: StyleType::Italic,
        },
    ];
    let resolved = app.store.resolve_text_styles(body, &styles, &[]);

    // In pure ASCII, UTF-16 offsets == byte offsets
    assert_eq!(resolved.len(), 2);
    assert_eq!(resolved[0], (6, 10, StyleType::Bold)); // "bold"
    assert_eq!(resolved[1], (11, 16, StyleType::Italic)); // "world"
}

#[rstest]
fn text_style_ranges_with_multibyte_chars(app: App) {
    // Body with multi-byte chars: "Hi \u{1F600} bold" (emoji is 4 bytes UTF-8, 2 units UTF-16)
    // UTF-16: H(1) i(1) ' '(1) \u{1F600}(2) ' '(1) b(1) o(1) l(1) d(1) = offsets
    // "bold" starts at UTF-16 offset 6, length 4
    let body = "Hi \u{1F600} bold";
    let styles = vec![TextStyle {
        start: 6,
        length: 4,
        style: StyleType::Bold,
    }];
    let resolved = app.store.resolve_text_styles(body, &styles, &[]);

    // "Hi " = 3 bytes, emoji = 4 bytes, " " = 1 byte => "bold" starts at byte 8
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].0, 8); // byte start of "bold"
    assert_eq!(resolved[0].1, 12); // byte end of "bold"
    assert_eq!(resolved[0].2, StyleType::Bold);
}

#[rstest]
fn text_style_ranges_with_mentions(mut app: App) {
    app.store
        .uuid_to_name
        .insert("uuid-bob".to_string(), "Bob".to_string());

    // Original body: "\u{FFFC} is bold"
    // After mention resolution: "@Bob is bold"
    // Mention at UTF-16 offset 0, length 1 => replaced with "@Bob" (4 chars)
    // "bold" is at original UTF-16 offset 5, length 4
    // After resolution shift: offset 5 + 3 (replacement grew by 3) = 8
    let resolved_body = "@Bob is bold";
    let mentions = vec![Mention {
        start: 0,
        length: 1,
        uuid: "uuid-bob".to_string(),
    }];
    let styles = vec![TextStyle {
        start: 5,
        length: 4,
        style: StyleType::Strikethrough,
    }];
    let resolved = app
        .store
        .resolve_text_styles(resolved_body, &styles, &mentions);

    assert_eq!(resolved.len(), 1);
    // "bold" in "@Bob is bold" starts at byte 8
    assert_eq!(resolved[0].0, 8);
    assert_eq!(resolved[0].1, 12);
    assert_eq!(resolved[0].2, StyleType::Strikethrough);
}

#[rstest]
fn text_style_ranges_empty_styles(app: App) {
    let resolved = app.store.resolve_text_styles("hello world", &[], &[]);
    assert!(resolved.is_empty());
}

// --- Group management tests ---

#[test]
fn group_command_parsed() {
    assert!(matches!(
        crate::input::parse_input("/group"),
        crate::input::InputAction::Group
    ));
    assert!(matches!(
        crate::input::parse_input("/g"),
        crate::input::InputAction::Group
    ));
}

#[rstest]
fn group_menu_items_in_group(mut app: App) {
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    app.active_conversation = Some("g1".to_string());
    let items = app.group_menu_items();
    assert_eq!(items.len(), 5);
    assert_eq!(items[0].label, "Members");
    assert_eq!(items[items.len() - 1].label, "Leave");
}

#[rstest]
fn group_menu_items_not_in_group(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    let items = app.group_menu_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "Create group");
}

#[rstest]
fn group_menu_items_no_conversation(app: App) {
    let items = app.group_menu_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "Create group");
}

// #500: GroupMenuHint replaced a stringly-typed key_hint. key_char and
// from_char must round-trip for every variant the menu can show.
#[rstest]
fn group_menu_hint_char_roundtrip() {
    for hint in [
        GroupMenuHint::Members,
        GroupMenuHint::AddMember,
        GroupMenuHint::RemoveMember,
        GroupMenuHint::Rename,
        GroupMenuHint::Leave,
        GroupMenuHint::Create,
    ] {
        assert_eq!(GroupMenuHint::from_char(hint.key_char()), Some(hint));
    }
    assert_eq!(GroupMenuHint::from_char('z'), None);
}

// #498: save and load must be paired for every setting, or it silently
// works in only one direction. This is the guard that keeps the two
// config<->App mapping paths in sync.
#[test]
fn settings_save_and_load_are_paired() {
    for def in SETTINGS {
        assert_eq!(
            def.save.is_some(),
            def.load.is_some(),
            "setting '{}' has save/load mismatch",
            def.label
        );
    }
}

#[rstest]
#[allow(clippy::field_reassign_with_default)]
fn apply_settings_from_config_loads_toggles(mut app: App) {
    let mut config = crate::config::Config::default();
    // Flip a representative set away from their defaults.
    config.notify_direct = false;
    config.nerd_fonts = true;
    config.send_read_receipts = false;
    config.sidebar_on_right = true;

    app.apply_settings_from_config(&config);

    assert!(!app.notifications.notify_direct);
    assert!(app.nerd_fonts);
    assert!(!app.send_read_receipts);
    assert!(app.sidebar_on_right);
}

#[rstest]
fn settings_round_trip_through_table(mut app: App) {
    // Set an App toggle, persist via the save loop, reload into a fresh
    // App via the load loop: the value must survive both directions.
    app.nerd_fonts = true;
    app.notifications.notify_group = false;
    let mut config = crate::config::Config::default();
    for def in SETTINGS {
        if let Some(save) = def.save {
            save(&mut config, (def.get)(&app));
        }
    }
    let mut fresh = App::new(
        "+10000000000".to_string(),
        Database::open_in_memory().unwrap(),
        std::path::Path::new("/tmp/x"),
    );
    fresh.apply_settings_from_config(&config);
    assert!(fresh.nerd_fonts);
    assert!(!fresh.notifications.notify_group);
}

/// #754: an App started with `-c work.toml` must read settings from and
/// write them to work.toml, not the default config.toml next to it. The
/// App's account ("+10000000000", standing in for `-a` / SIGGY_ACCOUNT)
/// must still not be persisted anywhere.
#[test]
fn save_settings_writes_the_config_the_app_was_started_with() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work.toml");
    let sibling = dir.path().join("config.toml");
    std::fs::write(&work, "theme = \"Nord\"\nsidebar_width = 30\n").unwrap();
    std::fs::write(&sibling, "theme = \"Dracula\"\n").unwrap();

    let mut app = App::new(
        "+10000000000".to_string(),
        Database::open_in_memory().unwrap(),
        &work,
    );
    assert_eq!(app.settings_overlay.config_path, work);
    app.nerd_fonts = true;
    // The full save_settings: keybinding overrides follow -c too (#758),
    // so this stays inside the tempdir.
    assert!(app.keybindings_path().starts_with(dir.path()));
    app.save_settings();

    let written = crate::config::Config::load_from(&work, None).unwrap();
    assert!(written.nerd_fonts, "toggle not written to work.toml");
    assert_eq!(
        std::fs::read_to_string(&sibling).unwrap(),
        "theme = \"Dracula\"\n",
        "sibling config.toml must be untouched"
    );
    assert!(!std::fs::read_to_string(&work).unwrap().contains("+1000"));
    assert!(!dir.path().join("work.secrets.toml").exists());
    assert!(!dir.path().join("secrets.toml").exists());
    // No rebinds: no keybindings file for either config.
    assert!(!dir.path().join("work.keybindings.toml").exists());
    assert!(!dir.path().join("keybindings.toml").exists());
}

/// #758: an in-app rebind under `-c work.toml` is saved to
/// work.keybindings.toml next to it, not a shared keybindings.toml.
#[test]
fn save_settings_writes_rebinds_next_to_the_dash_c_config() {
    use crate::keybindings::{
        BindingMode, KeyAction, keybindings_path_for, load_overrides_from, parse_key_combo,
    };
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work.toml");
    let mut app = App::new(
        "+10000000000".to_string(),
        Database::open_in_memory().unwrap(),
        &work,
    );
    let paired = dir.path().join("work.keybindings.toml");
    assert_eq!(app.keybindings_path(), paired);
    assert!(app.keybindings_path().starts_with(dir.path()));

    let ctrl_q = parse_key_combo("ctrl+q").unwrap();
    app.keybindings
        .rebind(BindingMode::Global, KeyAction::Quit, ctrl_q.clone());
    app.save_settings();

    assert!(
        paired.exists(),
        "rebind not written to work.keybindings.toml"
    );
    assert!(!dir.path().join("keybindings.toml").exists());
    let loaded = load_overrides_from(&keybindings_path_for(&work));
    assert!(
        loaded
            .global
            .iter()
            .any(|(a, combos)| *a == KeyAction::Quit && combos == &vec![ctrl_q.clone()]),
        "Quit rebind missing from {loaded:?}"
    );
}

/// #754: `-c` pointing at a file that doesn't exist yet: the first settings
/// save creates it there.
#[test]
fn save_settings_creates_a_missing_dash_c_config() {
    let dir = tempfile::tempdir().unwrap();
    let fresh = dir.path().join("accounts").join("new.toml");
    let mut app = App::new(
        "+10000000000".to_string(),
        Database::open_in_memory().unwrap(),
        &fresh,
    );
    app.nerd_fonts = true;
    app.save_config_settings();
    let written = crate::config::Config::load_from(&fresh, None).unwrap();
    assert!(written.nerd_fonts);
    assert!(!dir.path().join("accounts").join("config.toml").exists());
}

/// A config that stopped parsing after startup (hand-edited while running)
/// is left alone rather than overwritten with defaults, and nothing is
/// written to a sibling or default config instead.
#[test]
fn save_settings_leaves_an_unparseable_config_alone() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work.toml");
    std::fs::write(&work, "theme = \n").unwrap();
    let mut app = App::new(
        "+10000000000".to_string(),
        Database::open_in_memory().unwrap(),
        &work,
    );
    app.nerd_fonts = true;
    app.save_config_settings();
    assert_eq!(std::fs::read_to_string(&work).unwrap(), "theme = \n");
    assert!(!dir.path().join("config.toml").exists());
}

#[rstest]
fn group_add_filter_excludes_existing_members(mut app: App) {
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    app.active_conversation = Some("g1".to_string());
    app.store.groups.insert(
        "g1".to_string(),
        Group {
            id: "g1".to_string(),
            name: "Family".to_string(),
            members: vec!["+1".to_string(), "+2".to_string()],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    );
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store
        .contact_names
        .insert("+2".to_string(), "Bob".to_string());
    app.store
        .contact_names
        .insert("+3".to_string(), "Charlie".to_string());

    app.refresh_group_add_filter();

    // Only Charlie should appear (not Alice or Bob who are already members)
    assert_eq!(app.group_menu.filtered.len(), 1);
    assert_eq!(app.group_menu.filtered[0].0, "+3");
}

#[rstest]
fn group_remove_filter_excludes_self(mut app: App) {
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    app.active_conversation = Some("g1".to_string());
    app.store.groups.insert(
        "g1".to_string(),
        Group {
            id: "g1".to_string(),
            name: "Family".to_string(),
            members: vec![
                "+10000000000".to_string(),
                "+1".to_string(),
                "+2".to_string(),
            ],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    );
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store
        .contact_names
        .insert("+2".to_string(), "Bob".to_string());

    app.refresh_group_remove_filter();

    // Self (+10000000000) should be excluded
    assert_eq!(app.group_menu.filtered.len(), 2);
    let phones: Vec<&str> = app
        .group_menu
        .filtered
        .iter()
        .map(|(p, _)| p.as_str())
        .collect();
    assert!(!phones.contains(&"+10000000000"));
    assert!(phones.contains(&"+1"));
    assert!(phones.contains(&"+2"));
}

#[rstest]
fn group_menu_state_transitions(mut app: App) {
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    app.active_conversation = Some("g1".to_string());
    app.store.groups.insert(
        "g1".to_string(),
        Group {
            id: "g1".to_string(),
            name: "Family".to_string(),
            members: vec!["+1".to_string()],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    );

    // Open group menu via handle_input
    app.input.buffer = "/group".to_string();
    app.input.cursor = 6;
    app.handle_input();
    assert_eq!(app.group_menu.state, Some(GroupMenuState::Menu));

    // Press 'm' to go to Members
    app.handle_group_menu_key(KeyCode::Char('m'));
    assert_eq!(app.group_menu.state, Some(GroupMenuState::Members));

    // Esc goes back to Menu
    app.handle_group_menu_key(KeyCode::Esc);
    assert_eq!(app.group_menu.state, Some(GroupMenuState::Menu));

    // Press 'l' to go to LeaveConfirm
    app.handle_group_menu_key(KeyCode::Char('l'));
    assert_eq!(app.group_menu.state, Some(GroupMenuState::LeaveConfirm));

    // Press 'n' to cancel leave
    app.handle_group_menu_key(KeyCode::Char('n'));
    assert_eq!(app.group_menu.state, Some(GroupMenuState::Menu));

    // Esc closes the menu entirely
    app.handle_group_menu_key(KeyCode::Esc);
    assert_eq!(app.group_menu.state, None);
}

#[rstest]
fn group_leave_produces_send_request(mut app: App) {
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    app.active_conversation = Some("g1".to_string());
    app.store.groups.insert(
        "g1".to_string(),
        Group {
            id: "g1".to_string(),
            name: "Family".to_string(),
            members: vec![],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    );

    app.group_menu.state = Some(GroupMenuState::LeaveConfirm);
    let req = app.handle_group_menu_key(KeyCode::Char('y'));
    assert!(req.is_some());
    assert!(matches!(req, Some(SendRequest::LeaveGroup { group_id }) if group_id == "g1"));
    assert_eq!(app.group_menu.state, None);
}

/// Alice and Bob in Family, with Remove Member open and Bob selected.
fn remove_bob(app: &mut App) {
    for (phone, name) in [("+1", "Alice"), ("+2", "Bob")] {
        app.store
            .contact_names
            .insert(phone.to_string(), name.to_string());
    }
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    app.active_conversation = Some("g1".to_string());
    app.store.groups.insert(
        "g1".to_string(),
        Group {
            id: "g1".to_string(),
            name: "Family".to_string(),
            members: vec!["+1".to_string(), "+2".to_string()],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        },
    );
    app.transition_group_menu(GroupMenuHint::RemoveMember);
    app.group_menu.index = app
        .group_menu
        .filtered
        .iter()
        .position(|(phone, _)| phone == "+2")
        .unwrap();
}

#[rstest]
fn removing_a_member_asks_first(mut app: App) {
    remove_bob(&mut app);
    assert!(app.handle_group_menu_key(KeyCode::Enter).is_none());
    // A second Enter is no answer.
    assert!(app.handle_group_menu_key(KeyCode::Enter).is_none());

    // Whoever moves up in the list meanwhile isn't the one who was picked.
    app.group_menu.filtered.clear();
    app.active_conversation = Some("g2".to_string());
    let req = app.handle_group_menu_key(KeyCode::Char('y'));
    assert!(
        matches!(&req, Some(SendRequest::RemoveGroupMembers { group_id, members }) if group_id == "g1" && members == &["+2"]),
        "{req:?}"
    );
    assert_eq!(app.group_menu.state, None);
    assert!(app.handle_group_menu_key(KeyCode::Char('y')).is_none());
}

#[rstest]
#[case(KeyCode::Char('n'))]
#[case(KeyCode::Esc)]
fn declining_to_remove_goes_back_to_the_picker(mut app: App, #[case] key: KeyCode) {
    remove_bob(&mut app);
    app.handle_group_menu_key(KeyCode::Enter);
    assert!(app.handle_group_menu_key(key).is_none());
    assert_eq!(app.group_menu.state, Some(GroupMenuState::RemoveMember));
    assert_eq!(app.group_menu.filtered.len(), 2);
}

#[rstest]
fn group_create_produces_send_request(mut app: App) {
    app.group_menu.state = Some(GroupMenuState::Create);
    app.group_menu.input = "New Group".to_string();
    let req = app.handle_group_menu_key(KeyCode::Enter);
    assert!(req.is_some());
    assert!(matches!(req, Some(SendRequest::CreateGroup { name }) if name == "New Group"));
    assert_eq!(app.group_menu.state, None);
}

#[rstest]
fn group_rename_produces_send_request(mut app: App) {
    app.store
        .get_or_create_conversation("g1", "Old Name", true, &app.db);
    app.active_conversation = Some("g1".to_string());
    app.group_menu.state = Some(GroupMenuState::Rename);
    app.group_menu.input = "New Name".to_string();
    let req = app.handle_group_menu_key(KeyCode::Enter);
    assert!(req.is_some());
    assert!(
        matches!(req, Some(SendRequest::RenameGroup { group_id, name }) if group_id == "g1" && name == "New Name")
    );
    assert_eq!(app.group_menu.state, None);
}

#[rstest]
fn gated_group_admin_answers_with_capability_copy(mut app: App) {
    // Match neighboring group-menu tests' setup for an active group
    // conversation, then:
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    app.active_conversation = Some("g1".to_string());
    app.group_menu.unsupported = vec![GroupOp::Rename];

    app.transition_group_menu(GroupMenuHint::Rename);
    assert_eq!(
        app.status_message,
        "renaming a group: not supported by the native engine yet (#999)"
    );
    assert!(
        !matches!(app.group_menu.state, Some(GroupMenuState::Rename)),
        "gated op must not transition"
    );

    // The read-only member list is not a wire mutation and stays available.
    app.transition_group_menu(GroupMenuHint::Members);
    assert!(matches!(
        app.group_menu.state,
        Some(GroupMenuState::Members)
    ));

    // Nor is another entry gated with it.
    app.transition_group_menu(GroupMenuHint::Leave);
    assert!(matches!(
        app.group_menu.state,
        Some(GroupMenuState::LeaveConfirm)
    ));
}

/// Every entry that changes the group has its own gate.
#[rstest]
#[case(GroupMenuHint::Create, GroupOp::Create)]
#[case(GroupMenuHint::Rename, GroupOp::Rename)]
#[case(GroupMenuHint::AddMember, GroupOp::AddMember)]
#[case(GroupMenuHint::RemoveMember, GroupOp::RemoveMember)]
#[case(GroupMenuHint::Leave, GroupOp::Leave)]
fn each_group_menu_entry_has_its_gate(
    mut app: App,
    #[case] hint: GroupMenuHint,
    #[case] op: GroupOp,
) {
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    app.active_conversation = Some("g1".to_string());
    app.group_menu.unsupported = vec![op];
    app.transition_group_menu(hint);
    assert_eq!(app.group_menu.state, None);
    assert_eq!(app.status_message, op.unsupported());

    app.group_menu.unsupported = GroupOp::ALL.into_iter().filter(|o| *o != op).collect();
    app.transition_group_menu(hint);
    assert!(app.group_menu.state.is_some());
}

// --- Message request tests ---

fn msg_from(source: &str) -> SignalMessage {
    SignalMessage {
        source: source.to_string(),
        source_name: None,
        source_uuid: None,
        timestamp: chrono::Utc::now(),
        body: Some("hello".to_string()),
        attachments: vec![],
        group_id: None,
        group_name: None,
        is_outgoing: false,
        destination: None,
        mentions: vec![],
        text_styles: vec![],
        quote: None,
        expires_in_seconds: 0,
        previews: Vec::new(),
        missing_sticker: None,
    }
}

#[rstest]
fn unknown_sender_creates_unaccepted_conversation(mut app: App) {
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    assert!(!app.store.conversations["+1"].accepted);
}

fn pending_preview(url: &str) -> crate::signal::types::LinkPreview {
    crate::signal::types::LinkPreview {
        url: url.to_string(),
        title: Some("Example".to_string()),
        description: Some("An example page".to_string()),
        image_path: None,
        image_created_by_siggy: false,
    }
}

#[rstest]
fn send_with_pending_preview_appends_url_and_carries_preview(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.media.pending_preview = Some(pending_preview("https://ex.com/a"));

    app.input.buffer = "check this out".to_string();
    app.input.cursor = app.input.buffer.len();
    let req = app.handle_input();

    let Some(SendRequest::Message { body, preview, .. }) = req else {
        panic!("expected SendRequest::Message");
    };
    // URL appended because the text did not contain it.
    assert_eq!(body, "check this out\nhttps://ex.com/a");
    assert_eq!(preview.unwrap().url, "https://ex.com/a");
    // Consumed: the next send goes out without a preview.
    assert!(app.media.pending_preview.is_none());
    // Local echo shows the preview immediately.
    let msg = app.store.conversations["+1"].messages.last().unwrap();
    assert_eq!(msg.preview.as_ref().unwrap().url, "https://ex.com/a");
}

#[rstest]
fn send_with_pending_preview_and_empty_text_sends_url_only(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.media.pending_preview = Some(pending_preview("https://ex.com/a"));

    app.input.buffer = String::new();
    let req = app.handle_input();
    let Some(SendRequest::Message { body, preview, .. }) = req else {
        panic!("expected SendRequest::Message");
    };
    assert_eq!(body, "https://ex.com/a");
    assert!(preview.is_some());
}

#[rstest]
fn preview_command_validates_and_clears(mut app: App) {
    // Non-http URL rejected.
    app.input.buffer = "/preview ftp://ex.com".to_string();
    app.handle_input();
    assert_eq!(app.status_message, "/preview needs an http(s) URL");
    assert!(app.media.preview_rx.is_none());

    // Bare /preview clears a pending preview.
    app.media.pending_preview = Some(pending_preview("https://ex.com/a"));
    app.input.buffer = "/preview".to_string();
    app.handle_input();
    assert!(app.media.pending_preview.is_none());
    assert_eq!(app.status_message, "preview discarded");

    // Bare /preview with nothing pending explains usage.
    app.input.buffer = "/preview".to_string();
    app.handle_input();
    assert_eq!(
        app.status_message,
        "no pending preview (use /preview <url>)"
    );
}

#[rstest]
fn trigger_reply_queues_send_and_echoes_locally(mut app: App) {
    app.triggers = crate::trigger::TriggerEngine::from_toml_str(
        r#"
        [[trigger]]
        match = "ping"
        match_mode = "exact"
        from = "+1"
        reply = "pong"
        "#,
        0,
    );

    app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
        body: Some("ping".to_string()),
        ..msg_from("+1")
    }));

    // The auto-reply is queued for the main loop's dispatch...
    assert_eq!(app.pending.trigger_sends.len(), 1);
    let SendRequest::Message {
        recipient, body, ..
    } = &app.pending.trigger_sends[0]
    else {
        panic!("expected a queued Message");
    };
    assert_eq!(recipient, "+1");
    assert_eq!(body, "pong");
    // ...and locally echoed as an outgoing message.
    let last = app.store.conversations["+1"].messages.last().unwrap();
    assert_eq!(last.body, "pong");
    assert!(last.is_outgoing());

    // Non-matching and repeat-within-cooldown messages queue nothing more.
    app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
        body: Some("hello".to_string()),
        ..msg_from("+1")
    }));
    app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
        body: Some("ping".to_string()),
        ..msg_from("+1")
    }));
    assert_eq!(app.pending.trigger_sends.len(), 1);
}

/// A contact's first message can beat the contact list. The rules catch up
/// once, and rules for strangers don't fire twice (#972).
#[rstest]
#[case::contact(true, 0, "", 1)]
#[case::a_stranger_stays_one(false, 0, "", 0)]
#[case::already_answered(true, 0, "strangers = true", 1)]
#[case::too_late(true, 121, "", 0)]
fn triggers_catch_up_with_the_contact_list(
    mut app: App,
    #[case] contact: bool,
    #[case] waited_secs: u64,
    #[case] extra: &str,
    #[case] replies: usize,
) {
    let rule =
        format!("[[trigger]]\nmatch = \"ping\"\nreply = \"pong\"\nrate_limit_secs = 0\n{extra}");
    app.triggers = crate::trigger::TriggerEngine::from_toml_str(&rule, 0);
    app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
        body: Some("ping".to_string()),
        ..msg_from("+1")
    }));
    for (since, _) in &mut app.pending.trigger_waits {
        *since -= std::time::Duration::from_secs(waited_secs);
    }
    let known = if contact { "+1" } else { "+2" };
    let list = SignalEvent::ContactList(vec![Contact {
        number: Some(known.to_string()),
        uuid: None,
        name: Some("Alice".to_string()),
        username: None,
        expiration_timer: None,
    }]);
    app.handle_signal_event(list.clone());
    app.handle_signal_event(list);
    assert_eq!(app.pending.trigger_sends.len(), replies);
}

/// Triggers wait for an accepted message request (#945), and never answer
/// someone blocked or a message that is already deleted.
#[rstest]
#[case::contact(true, false, false, "", 1)]
#[case::stranger(false, false, false, "", 0)]
#[case::stranger_on_request(false, false, false, "strangers = true", 1)]
#[case::blocked(true, true, false, "strangers = true", 0)]
#[case::already_deleted(true, false, true, "strangers = true", 0)]
fn triggers_answer_whom_they_should(
    mut app: App,
    #[case] contact: bool,
    #[case] blocked: bool,
    #[case] deleted: bool,
    #[case] extra: &str,
    #[case] replies: usize,
) {
    let rule = format!("[[trigger]]\nmatch = \"ping\"\nreply = \"pong\"\n{extra}");
    app.triggers = crate::trigger::TriggerEngine::from_toml_str(&rule, 0);
    if contact {
        app.store
            .contact_names
            .insert("+1".to_string(), "Alice".to_string());
    }
    if blocked {
        app.blocked.conversations.insert("+1".to_string());
    }
    let msg = SignalMessage {
        body: Some("ping".to_string()),
        ..msg_from("+1")
    };
    if deleted {
        app.handle_signal_event(SignalEvent::RemoteDeleteReceived {
            conv_id: "+1".to_string(),
            sender: "+1".to_string(),
            target_timestamp: msg.timestamp.timestamp_millis(),
        });
    }
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert_eq!(app.pending.trigger_sends.len(), replies);
}

#[rstest]
fn trigger_engine_empty_by_default_in_app(mut app: App) {
    // App::new never loads the user's triggers.toml (tests/demo isolation).
    assert_eq!(app.triggers.rule_count(), 0);
    app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
        body: Some("ping".to_string()),
        ..msg_from("+1")
    }));
    assert!(app.pending.trigger_sends.is_empty());
}

#[rstest]
fn palette_empty_query_lists_conversations_then_commands(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("g1", "Rustaceans", true, &app.db);

    app.open_palette();
    assert!(app.is_overlay(OverlayKind::Palette));
    // Conversations lead, in sidebar order, followed by every command.
    let items = &app.palette.filtered;
    assert!(matches!(
        &items[0],
        crate::domain::PaletteItem::Conversation { name, .. } if name == "Alice"
    ));
    assert!(matches!(
        &items[1],
        crate::domain::PaletteItem::Conversation { name, .. } if name == "Rustaceans"
    ));
    assert!(matches!(
        &items[2],
        crate::domain::PaletteItem::Command { .. }
    ));
    assert_eq!(items.len(), 2 + crate::input::COMMANDS.len());
}

#[rstest]
fn palette_filters_and_enter_joins_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.open_palette();

    for c in "alice".chars() {
        app.handle_overlay_key(KeyCode::Char(c));
    }
    assert!(matches!(
        &app.palette.filtered[0],
        crate::domain::PaletteItem::Conversation { name, .. } if name == "Alice"
    ));

    app.handle_overlay_key(KeyCode::Enter);
    assert!(!app.is_overlay(OverlayKind::Palette));
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
}

#[rstest]
fn palette_runs_argless_command_and_prefills_command_with_args(mut app: App) {
    // Arg-less command executes immediately: /help opens the help overlay.
    app.open_palette();
    for c in "help".chars() {
        app.handle_overlay_key(KeyCode::Char(c));
    }
    let first_is_help = matches!(
        &app.palette.filtered[0],
        crate::domain::PaletteItem::Command { name, .. } if *name == "/help"
    );
    assert!(
        first_is_help,
        "expected /help first, got {:?}",
        app.palette.filtered.first()
    );
    app.handle_overlay_key(KeyCode::Enter);
    assert!(app.is_overlay(OverlayKind::Help));
    app.close_overlay();

    // Command with args prefills the composer in Insert mode.
    app.open_palette();
    for c in "join".chars() {
        app.handle_overlay_key(KeyCode::Char(c));
    }
    app.handle_overlay_key(KeyCode::Enter);
    assert!(!app.is_overlay(OverlayKind::Palette));
    assert_eq!(app.mode, InputMode::Insert);
    assert_eq!(app.input.buffer, "/join ");
    assert_eq!(app.input.cursor, 6);
}

#[rstest]
fn palette_typing_j_and_k_filters_instead_of_navigating(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Jake", false, &app.db);
    app.open_palette();
    app.handle_overlay_key(KeyCode::Char('j'));
    app.handle_overlay_key(KeyCode::Char('k'));
    assert_eq!(app.palette.query, "jk");
    assert!(matches!(
        &app.palette.filtered[0],
        crate::domain::PaletteItem::Conversation { name, .. } if name == "Jake"
    ));
}

#[rstest]
fn archive_toggle_hides_and_restores(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    // /archive sets the flag and closes the conversation
    app.input.buffer = "/archive".to_string();
    app.input.cursor = 8;
    app.handle_input();
    assert!(app.store.conversations["+1"].archived);
    assert_eq!(app.active_conversation, None);
    assert_eq!(app.status_message, "archived Alice");

    // Rejoin (e.g. via sidebar filter) and /archive again to unarchive
    app.join_conversation("+1");
    app.input.buffer = "/archive".to_string();
    app.input.cursor = 8;
    app.handle_input();
    assert!(!app.store.conversations["+1"].archived);
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
    assert_eq!(app.status_message, "unarchived Alice");
}

#[rstest]
fn incoming_message_unarchives_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store.conversations.get_mut("+1").unwrap().archived = true;

    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    assert!(!app.store.conversations["+1"].archived);
}

#[rstest]
fn mark_unread_badges_and_closes(mut app: App) {
    // An incoming message, read by joining the conversation
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    app.join_conversation("+1");
    assert_eq!(app.store.conversations["+1"].unread, 0);

    app.input.buffer = "/unread".to_string();
    app.input.cursor = 7;
    app.handle_input();
    assert_eq!(app.store.conversations["+1"].unread, 1);
    assert_eq!(app.active_conversation, None);
    // The unread divider points at the incoming message again
    assert_eq!(app.store.last_read_index.get("+1"), Some(&0));
}

#[rstest]
fn mark_unread_without_incoming_is_a_noop(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    app.input.buffer = "/unread".to_string();
    app.input.cursor = 7;
    app.handle_input();
    // Nothing to mark: conversation stays open, no badge
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
    assert_eq!(app.store.conversations["+1"].unread, 0);
    assert_eq!(app.status_message, "no incoming messages to mark unread");
}

#[rstest]
fn known_contact_creates_accepted_conversation(mut app: App) {
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    assert!(app.store.conversations["+1"].accepted);
}

#[test]
fn action_menu_hint_roundtrips_through_char() {
    // Every variant in ActionMenuHint must round-trip through its key_char.
    // This guards the from_char/key_char tables from drift if a variant
    // is added without updating both.
    let all = [
        ActionMenuHint::Reply,
        ActionMenuHint::Edit,
        ActionMenuHint::React,
        ActionMenuHint::Forward,
        ActionMenuHint::Copy,
        ActionMenuHint::Delete,
        ActionMenuHint::PinToggle,
        ActionMenuHint::Vote,
        ActionMenuHint::EndPoll,
        ActionMenuHint::OpenAttachment,
        ActionMenuHint::OpenLink,
        ActionMenuHint::Resend,
    ];
    for hint in all {
        let c = hint.key_char();
        assert_eq!(
            ActionMenuHint::from_char(c),
            Some(hint),
            "round-trip failed for {hint:?} (char {c})"
        );
    }

    // Distinct chars across all variants (no accidental aliasing).
    let chars: Vec<char> = all.iter().map(|h| h.key_char()).collect();
    let unique: std::collections::HashSet<&char> = chars.iter().collect();
    assert_eq!(
        unique.len(),
        chars.len(),
        "ActionMenuHint variants must map to distinct keys; got {chars:?}"
    );

    // Garbage chars don't smuggle a variant in.
    assert_eq!(ActionMenuHint::from_char('z'), None);
    assert_eq!(ActionMenuHint::from_char(' '), None);
}

#[rstest]
fn unknown_sender_with_source_name_is_still_a_message_request(mut app: App) {
    // #887: signal-cli fills `sourceName` with a stranger's profile name
    // once it has their profile key (ManagerImpl.getContactOrProfileName),
    // and every first message carries that key. A name in the envelope is
    // not a contact: the conversation stays a request, named after them.
    let mut msg = msg_from("+1");
    msg.source_name = Some("Mallory".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let conv = &app.store.conversations["+1"];
    assert!(!conv.accepted, "a sourceName must not accept the request");
    assert_eq!(conv.name, "Mallory", "the request shows the profile name");
    assert_eq!(conv.messages[0].sender, "Mallory");
    assert!(!app.store.contact_names.contains_key("+1"));
    assert_eq!(app.store.person_name("+1"), Some("Mallory"));
}

#[rstest]
fn outgoing_sync_creates_accepted_conversation(mut app: App) {
    let msg = SignalMessage {
        source: "+10000000000".to_string(),
        timestamp: chrono::Utc::now(),
        body: Some("hey".to_string()),
        is_outgoing: true,
        destination: Some("+1".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(app.store.conversations["+1"].accepted);
}

#[rstest]
fn contact_sync_auto_accepts_matching_conversations(mut app: App) {
    // Message from unknown creates unaccepted
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    assert!(!app.store.conversations["+1"].accepted);

    // Contact list arrives with +1 → auto-accept
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+1".to_string()),
        name: Some("Alice".to_string()),
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));
    assert!(app.store.conversations["+1"].accepted);
}

#[rstest]
fn accept_key_returns_send_request_and_marks_accepted(mut app: App) {
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    app.active_conversation = Some("+1".to_string());
    app.open_overlay(OverlayKind::MessageRequest);

    let req = app.handle_message_request_key(KeyCode::Char('a'));
    assert!(app.store.conversations["+1"].accepted);
    assert!(!app.is_overlay(OverlayKind::MessageRequest));
    assert!(matches!(
        req,
        Some(SendRequest::MessageRequestResponse { ref response_type, .. })
        if response_type == "accept"
    ));
}

#[rstest]
fn delete_key_removes_conversation(mut app: App) {
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    app.active_conversation = Some("+1".to_string());
    // Pre-populate auxiliary state that the dedup with delete_active_conversation
    // is supposed to clean up (regression guard for the partial cleanup the
    // 'd' arm did before PR #312).
    app.scroll.positions.insert("+1".to_string(), (3, Some(0)));
    app.store.last_read_index.insert("+1".to_string(), 1);
    app.store.has_more_messages.insert("+1".to_string());
    app.muted_conversations
        .insert("+1".to_string(), MuteState::Permanent);
    app.blocked.conversations.insert("+1".to_string());
    app.open_overlay(OverlayKind::MessageRequest);

    let req = app.handle_message_request_key(KeyCode::Char('d'));
    assert!(!app.store.conversations.contains_key("+1"));
    assert!(!app.store.conversation_order.contains(&"+1".to_string()));
    assert!(!app.scroll.positions.contains_key("+1"));
    assert!(!app.store.last_read_index.contains_key("+1"));
    assert!(!app.store.has_more_messages.contains("+1"));
    assert!(!app.muted_conversations.contains_key("+1"));
    assert!(!app.blocked.conversations.contains("+1"));
    assert!(app.active_conversation.is_none());
    assert!(!app.is_overlay(OverlayKind::MessageRequest));
    assert!(matches!(
        req,
        Some(SendRequest::MessageRequestResponse { ref response_type, .. })
        if response_type == "delete"
    ));
}

#[rstest]
fn esc_closes_message_request_overlay(mut app: App) {
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    app.active_conversation = Some("+1".to_string());
    app.open_overlay(OverlayKind::MessageRequest);

    let req = app.handle_message_request_key(KeyCode::Esc);
    assert!(req.is_none());
    assert!(!app.is_overlay(OverlayKind::MessageRequest));
    assert!(app.active_conversation.is_none());
}

// --- /delete slash command + confirmation overlay (PR #312) ---

#[rstest]
fn slash_delete_opens_confirmation_overlay(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.input.buffer = "/delete".to_string();
    app.input.cursor = 7;

    let req = app.handle_input();

    assert!(req.is_none());
    assert!(app.is_overlay(OverlayKind::DeleteConversationConfirm));
    // Confirmation overlay is just a prompt — must not delete yet.
    assert!(app.store.conversations.contains_key("+1"));
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
}

#[rstest]
fn slash_delete_without_active_conversation_sets_error(mut app: App) {
    app.input.buffer = "/delete".to_string();
    app.input.cursor = 7;

    let req = app.handle_input();

    assert!(req.is_none());
    assert!(!app.is_overlay(OverlayKind::DeleteConversationConfirm));
    assert!(app.status_message.contains("No active conversation"));
}

#[rstest]
fn delete_confirm_yes_removes_accepted_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.scroll.positions.insert("+1".to_string(), (3, Some(0)));
    app.store.last_read_index.insert("+1".to_string(), 1);
    app.open_overlay(OverlayKind::DeleteConversationConfirm);

    let (handled, req) = app.handle_overlay_key(KeyCode::Char('y'));

    assert!(handled);
    // Accepted conversation: purely local, no remote response.
    assert!(req.is_none());
    assert!(!app.is_overlay(OverlayKind::DeleteConversationConfirm));
    assert!(!app.store.conversations.contains_key("+1"));
    assert!(!app.scroll.positions.contains_key("+1"));
    assert!(!app.store.last_read_index.contains_key("+1"));
    assert!(app.active_conversation.is_none());
}

#[rstest]
fn delete_confirm_yes_on_unaccepted_returns_remote_delete(mut app: App) {
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+15550007777")));
    assert!(!app.store.conversations["+15550007777"].accepted);
    app.active_conversation = Some("+15550007777".to_string());
    app.open_overlay(OverlayKind::DeleteConversationConfirm);

    let (_, req) = app.handle_overlay_key(KeyCode::Char('y'));

    let Some(SendRequest::MessageRequestResponse {
        recipient,
        is_group,
        response_type,
    }) = req
    else {
        panic!("expected MessageRequestResponse(delete) for unaccepted conversation");
    };
    assert_eq!(recipient, "+15550007777");
    assert!(!is_group);
    assert_eq!(response_type, "delete");
    assert!(!app.store.conversations.contains_key("+15550007777"));
    assert!(app.active_conversation.is_none());
}

#[rstest]
fn delete_confirm_no_keeps_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.open_overlay(OverlayKind::DeleteConversationConfirm);

    let (handled, req) = app.handle_overlay_key(KeyCode::Char('n'));

    assert!(handled);
    assert!(req.is_none());
    assert!(!app.is_overlay(OverlayKind::DeleteConversationConfirm));
    assert!(app.store.conversations.contains_key("+1"));
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
}

#[rstest]
fn delete_confirm_esc_keeps_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.open_overlay(OverlayKind::DeleteConversationConfirm);

    let (_, req) = app.handle_overlay_key(KeyCode::Esc);

    assert!(req.is_none());
    assert!(!app.is_overlay(OverlayKind::DeleteConversationConfirm));
    assert!(app.store.conversations.contains_key("+1"));
}

#[rstest]
fn update_status_does_not_clobber_active_app_overlay(mut app: App) {
    // Regression guard for PR #345: opening MessageRequest during a
    // conversation switch must not close an already-open App-owned
    // overlay (e.g. Settings mid-edit). The user would see their
    // settings state silently vanish.
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+unaccepted")));
    app.open_overlay(OverlayKind::Settings);
    app.active_conversation = Some("+unaccepted".to_string());

    // Simulate the conversation switch that triggers update_status.
    // (update_status is private; calling the public code path via an
    // explicit switch reaches it.)
    app.update_status();

    assert_eq!(
        app.active_overlay(),
        Some(OverlayKind::Settings),
        "Settings overlay must not be clobbered by MessageRequest"
    );
}

#[rstest]
fn autocomplete_esc_closes_overlay(mut app: App) {
    // Regression guard for PR #346: pre-fix, AutocompleteState::clear()
    // no longer touched visibility, so Esc cleared candidates but left
    // current_overlay = Some(Autocomplete), trapping subsequent input
    // in the empty handler.
    app.mode = InputMode::Insert;
    app.input.buffer = "/j".to_string();
    app.input.cursor = 2;
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));

    app.handle_autocomplete_key(KeyCode::Esc);
    assert!(
        !app.is_overlay(OverlayKind::Autocomplete),
        "Esc should close the autocomplete overlay"
    );
}

#[rstest]
fn autocomplete_no_match_closes_overlay(mut app: App) {
    // Regression guard for PR #346: typing past any candidate match
    // should drop visibility, not leave the empty overlay open.
    app.mode = InputMode::Insert;
    app.input.buffer = "/j".to_string();
    app.input.cursor = 2;
    app.update_autocomplete();
    assert!(app.is_overlay(OverlayKind::Autocomplete));

    // Type a string that matches no command/mention/join.
    app.input.buffer = "/zzznothingmatches".to_string();
    app.input.cursor = app.input.buffer.len();
    app.update_autocomplete();
    assert!(
        !app.is_overlay(OverlayKind::Autocomplete),
        "no-match autocomplete refresh should close the overlay"
    );
}

#[rstest]
fn bell_skipped_for_unaccepted_conversation(mut app: App) {
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    assert!(!app.notifications.pending_bell);
}

#[rstest]
fn bell_skipped_for_blocked_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    if let Some(conv) = app.store.conversations.get_mut("+1") {
        conv.accepted = true;
    }
    app.blocked.conversations.insert("+1".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    assert!(!app.notifications.pending_bell);
}

#[rstest]
fn read_receipts_not_sent_for_unaccepted(mut app: App) {
    app.send_read_receipts = true;
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    app.queue_read_receipts_for_conv("+1", 0);
    assert!(app.pending.read_receipts.is_empty());
}

#[rstest]
fn read_receipts_not_sent_for_blocked(mut app: App) {
    app.send_read_receipts = true;
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    if let Some(conv) = app.store.conversations.get_mut("+1") {
        conv.accepted = true;
    }
    app.blocked.conversations.insert("+1".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(msg_from("+1")));
    app.queue_read_receipts_for_conv("+1", 0);
    assert!(app.pending.read_receipts.is_empty());
}

// --- Block / Unblock tests ---

#[rstest]
fn block_adds_to_set_and_returns_send_request(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.input.buffer = "/block".to_string();
    let req = app.handle_input();
    assert!(app.blocked.conversations.contains("+1"));
    assert!(
        matches!(req, Some(SendRequest::Block { ref recipient, is_group, .. }) if recipient == "+1" && !is_group)
    );
    assert!(app.status_message.contains("blocked"));
}

#[rstest]
fn unblock_removes_from_set_and_returns_send_request(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.blocked.conversations.insert("+1".to_string());
    app.input.buffer = "/unblock".to_string();
    let req = app.handle_input();
    assert!(!app.blocked.conversations.contains("+1"));
    assert!(
        matches!(req, Some(SendRequest::Unblock { ref recipient, is_group }) if recipient == "+1" && !is_group)
    );
    assert!(app.status_message.contains("unblocked"));
}

/// Whether the DB has the conversation blocked (what a restart loads).
fn db_blocked(app: &App, conv_id: &str) -> bool {
    app.db.load_blocked().unwrap().contains(conv_id)
}

/// #643 U16: on a backend that cannot sync blocks (native), `/block` still
/// blocks locally (set + DB) and still hands the request on, but the copy
/// says the block stays on this device.
#[rstest]
fn block_without_block_sync_says_this_device_only(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.blocked.sync_gated = true;

    app.input.buffer = "/block".to_string();
    let req = app.handle_input();

    assert!(
        app.blocked.conversations.contains("+1"),
        "local block applies"
    );
    assert!(db_blocked(&app, "+1"), "and persists");
    assert!(
        matches!(req, Some(SendRequest::Block { ref recipient, is_group: false, .. }) if recipient == "+1")
    );
    assert_eq!(
        app.status_message,
        "blocked Alice on this device only - the native engine can't sync blocks to your phone yet (#643)"
    );
}

#[rstest]
fn unblock_without_block_sync_says_this_device_only(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.blocked.conversations.insert("+1".to_string());
    app.db.set_blocked("+1", true).unwrap();
    app.blocked.sync_gated = true;

    app.input.buffer = "/unblock".to_string();
    let req = app.handle_input();

    assert!(!app.blocked.conversations.contains("+1"));
    assert!(!db_blocked(&app, "+1"));
    assert!(
        matches!(req, Some(SendRequest::Unblock { ref recipient, is_group: false }) if recipient == "+1")
    );
    assert_eq!(
        app.status_message,
        "unblocked Alice on this device only - the native engine can't sync blocks to your phone yet (#643)"
    );
}

/// signal-cli (block sync supported): the copy is unchanged.
#[rstest]
#[case("/block", false, "blocked Alice")]
#[case("/unblock", true, "unblocked Alice")]
fn block_with_block_sync_keeps_the_plain_copy(
    mut app: App,
    #[case] cmd: &str,
    #[case] pre_blocked: bool,
    #[case] expected: &str,
) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    if pre_blocked {
        app.blocked.conversations.insert("+1".to_string());
    }
    assert!(!app.blocked.sync_gated, "supported by default");

    app.input.buffer = cmd.to_string();
    assert!(app.handle_input().is_some());
    assert_eq!(app.status_message, expected);
}

#[rstest]
#[case("/block", true, "blocked Alice")]
#[case("/unblock", false, "not blocked")]
fn block_unblock_already_in_state(
    mut app: App,
    #[case] cmd: &str,
    #[case] pre_blocked: bool,
    #[case] expected_msg: &str,
) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    if pre_blocked {
        app.blocked.conversations.insert("+1".to_string());
    }
    app.input.buffer = cmd.to_string();
    let req = app.handle_input();
    if cmd == "/block" {
        assert!(matches!(
            req,
            Some(SendRequest::Block { ref recipient, is_group: false, previous: true })
                if recipient == "+1"
        ));
    } else {
        assert!(req.is_none());
    }
    assert!(app.status_message.contains(expected_msg));
}

// --- Blocks the engine reports (#895) ---

const BLOCKED_895: &str = "+12025550101";
const BLOCKED_UUID_895: &str = "00000000-0000-4000-8000-000000000101";

/// The native engine's report: everyone presage has as blocked.
fn blocked_on_phone_895(people: &[&str], groups: &[&str]) -> SignalEvent {
    let list = |ids: &[&str]| {
        let chats = ids.iter().map(|id| crate::signal::types::ListedChat {
            ids: vec![id.to_string()],
            blocked: Some(true),
        });
        Some(chats.collect())
    };
    SignalEvent::BlockList(crate::signal::types::BlockReport {
        people: list(people),
        groups: list(groups),
        asked_at: None,
    })
}

fn command_895(app: &mut App, text: &str) -> Option<SendRequest> {
    app.input.buffer = text.to_string();
    app.input.cursor = text.len();
    app.handle_input()
}

/// An open chat on the native engine, which can't block for the phone.
fn native_chat_895(app: &mut App) {
    app.store
        .get_or_create_conversation(BLOCKED_895, "Alice", false, &app.db);
    app.active_conversation = Some(BLOCKED_895.to_string());
    app.blocked.sync_gated = true;
}

/// Each report replaces the one before. siggy's own blocks are not in it,
/// and stay.
#[rstest]
fn a_native_report_replaces_the_last_one_and_keeps_our_own_blocks(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Bob", false, &app.db);
    app.blocked.conversations.insert("+1".to_string());
    app.db.set_blocked("+1", true).unwrap();
    app.handle_signal_event(blocked_on_phone_895(&[BLOCKED_895], &["g1"]));
    for id in ["+1", BLOCKED_895, "g1"] {
        assert!(app.is_blocked(id), "{id}");
    }
    app.handle_signal_event(blocked_on_phone_895(&[], &[]));
    assert!(app.is_blocked("+1"));
    assert!(db_blocked(&app, "+1"));
    assert!(!app.is_blocked(BLOCKED_895));
    assert!(!app.is_blocked("g1"));
}

#[rstest]
fn native_unblock_of_a_phone_block_says_where_to_do_it(mut app: App) {
    native_chat_895(&mut app);
    app.handle_signal_event(blocked_on_phone_895(&[BLOCKED_895], &[]));
    assert!(command_895(&mut app, "/unblock").is_none());
    assert_eq!(
        app.status_message,
        "Alice is blocked on your phone. Unblock this chat there."
    );
    assert!(app.is_blocked(BLOCKED_895), "nothing has changed");
    assert!(command_895(&mut app, "/block").is_none());
    assert_eq!(app.status_message, "Alice is already blocked");
    assert!(!db_blocked(&app, BLOCKED_895));
}

#[rstest]
fn native_unblock_of_both_blocks_removes_ours_and_names_the_phones(mut app: App) {
    native_chat_895(&mut app);
    assert!(command_895(&mut app, "/block").is_some());
    app.handle_signal_event(blocked_on_phone_895(&[BLOCKED_895], &[]));
    let request = command_895(&mut app, "/unblock");
    assert!(matches!(request, Some(SendRequest::Unblock { .. })));
    assert_eq!(
        app.status_message,
        "unblocked Alice on this device, but your phone still blocks this chat. Unblock it there."
    );
    assert!(app.blocked.conversations.is_empty());
    assert!(!db_blocked(&app, BLOCKED_895));
    assert!(app.is_blocked(BLOCKED_895));
}

/// A chat that moves from its uuid to its number stays blocked, whoever
/// blocks it, now and after a restart.
#[rstest]
fn a_block_follows_its_chat_to_the_number(
    #[values(false, true)] own: bool,
    #[values(false, true)] number_chat_exists: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .get_or_create_conversation(BLOCKED_UUID_895, "Alice", false, &app.db);
    if number_chat_exists {
        app.store
            .get_or_create_conversation(BLOCKED_895, "Alice", false, &app.db);
    }
    if own {
        app.blocked
            .conversations
            .insert(BLOCKED_UUID_895.to_string());
        app.db.set_blocked(BLOCKED_UUID_895, true).unwrap();
    } else {
        app.handle_signal_event(blocked_on_phone_895(&[BLOCKED_UUID_895], &[]));
    }
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(BLOCKED_895.to_string()),
        name: Some("Alice".to_string()),
        uuid: Some(BLOCKED_UUID_895.to_string()),
        username: None,
        expiration_timer: None,
    }]));
    assert!(!app.store.conversations.contains_key(BLOCKED_UUID_895));
    assert!(app.is_blocked(BLOCKED_895));
    let ours: Vec<&String> = app.blocked.conversations.iter().collect();
    assert_eq!(ours, if own { vec![BLOCKED_895] } else { vec![] });
    drop(app);
    assert_eq!(restart_852(&db_path).is_blocked(BLOCKED_895), own);
}

/// Deleting a chat ends siggy's own block, as before, and not the phone's.
#[rstest]
fn a_deleted_chat_keeps_only_the_phones_block(mut app: App, #[values(false, true)] phone: bool) {
    native_chat_895(&mut app);
    command_895(&mut app, "/block");
    if phone {
        app.handle_signal_event(blocked_on_phone_895(&[BLOCKED_895], &[]));
    }
    app.delete_active_conversation();
    assert!(app.blocked.conversations.is_empty());
    assert_eq!(app.is_blocked(BLOCKED_895), phone);
}

/// Everything siggy leaves out for a chat it blocked, for the phone's too.
#[rstest]
fn a_phone_block_counts_wherever_a_block_does(mut app: App) {
    native_chat_895(&mut app);
    app.send_read_receipts = true;
    app.set_connected();
    let sidebar = |app: &mut App| {
        let backend = ratatui::backend::TestBackend::new(100, 20);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| crate::ui::draw(frame, app)).unwrap();
        let cells = terminal.backend().buffer().content().to_vec();
        cells.iter().map(|c| c.symbol()).collect::<String>()
    };
    assert!(!sidebar(&mut app).contains("Alice x"));
    app.queue_single_read_receipt(BLOCKED_895, BLOCKED_895, 1);
    app.handle_signal_event(blocked_on_phone_895(&[BLOCKED_895], &[]));
    assert!(sidebar(&mut app).contains("Alice x"));
    assert!(app.take_read_receipts().is_empty(), "a queued receipt");
    app.sync.active = false;
    app.active_conversation = None;
    let rule = "[[trigger]]\nmatch = \"ping\"\nreply = \"pong\"\nrate_limit_secs = 0\n";
    app.triggers = crate::trigger::TriggerEngine::from_toml_str(rule, 0);
    app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
        body: Some("ping".to_string()),
        ..msg_from(BLOCKED_895)
    }));
    assert!(app.pending.trigger_sends.is_empty(), "an automatic answer");
    app.queue_read_receipts_for_conv(BLOCKED_895, 0);
    assert!(app.pending.read_receipts.is_empty(), "a read chat");
    app.active_conversation = Some(BLOCKED_895.to_string());
    app.mode = InputMode::Insert;
    assert!(app.handle_paste("hi".to_string()).is_none(), "typing");
    let key = app.handle_insert_key(KeyModifiers::NONE, KeyCode::Char('a'));
    assert!(key.is_none(), "typing");
}

#[rstest]
#[case("/block", "no active conversation")]
#[case("/unblock", "no active conversation")]
fn block_unblock_no_active_conversation(
    mut app: App,
    #[case] cmd: &str,
    #[case] expected_msg: &str,
) {
    app.input.buffer = cmd.to_string();
    let req = app.handle_input();
    assert!(req.is_none());
    assert!(app.status_message.contains(expected_msg));
}

// --- Mouse support tests ---

fn mouse_down(col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::empty(),
    }
}

fn mouse_scroll_up(col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: col,
        row,
        modifiers: KeyModifiers::empty(),
    }
}

fn mouse_scroll_down(col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: col,
        row,
        modifiers: KeyModifiers::empty(),
    }
}

#[rstest]
fn mouse_disabled_ignores_events(mut app: App) {
    app.mouse.enabled = false;
    app.mouse.messages_area = Rect::new(0, 0, 80, 20);
    let result = app.handle_mouse_event(mouse_scroll_up(10, 10));
    assert!(result.is_none());
    assert_eq!(app.scroll.offset, 0);
}

#[rstest]
fn mouse_overlay_scroll_navigates_list(mut app: App) {
    app.open_overlay(OverlayKind::Settings);
    app.settings_overlay.index = 0;
    app.mouse.messages_area = Rect::new(0, 0, 80, 20);
    // Scroll down in overlay should navigate settings list (j), not scroll messages
    app.handle_mouse_event(mouse_scroll_down(10, 10));
    assert_eq!(app.settings_overlay.index, 1);
    assert_eq!(app.scroll.offset, 0); // messages not scrolled
}

#[rstest]
#[case(0, true, 3)]
#[case(10, false, 7)]
#[case(1, false, 0)]
fn mouse_scroll_behavior(
    mut app: App,
    #[case] initial_offset: usize,
    #[case] scroll_up: bool,
    #[case] expected_offset: usize,
) {
    app.mouse.messages_area = Rect::new(0, 0, 80, 20);
    app.scroll.offset = initial_offset;
    let event = if scroll_up {
        mouse_scroll_up(10, 10)
    } else {
        mouse_scroll_down(10, 10)
    };
    app.handle_mouse_event(event);
    assert_eq!(app.scroll.offset, expected_offset);
}

#[rstest]
fn mouse_sidebar_click_switches_conversation(mut app: App) {
    // Create two conversations
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.active_conversation = Some("+1".to_string());

    // Sidebar inner starts at row 0, so clicking row 1 selects the second conv
    app.mouse.sidebar_inner = Some(Rect::new(0, 0, 20, 10));
    app.handle_mouse_event(mouse_down(5, 1));
    assert_eq!(app.active_conversation.as_deref(), Some("+2"));
}

#[rstest]
fn mouse_input_click_positions_cursor(mut app: App) {
    app.mode = InputMode::Normal;
    app.input.buffer = "hello world".to_string();
    app.input.cursor = 0;
    // Input area with borders: x=10, y=20, w=40, h=3
    app.mouse.input_area = Rect::new(10, 20, 40, 3);
    app.mouse.input_prefix_len = 2; // "> "

    // Click at column 18 (inside input area)
    // content_start_col = 10 + 1 + 2 = 13, so click_offset = 18 - 13 = 5
    app.handle_mouse_event(mouse_down(18, 21));
    assert_eq!(app.mode, InputMode::Insert);
    assert_eq!(app.input.cursor, 5);
}

#[rstest]
fn mouse_input_click_handles_multibyte(mut app: App) {
    app.mode = InputMode::Normal;
    app.input.buffer = "caf\u{e9} ok".to_string(); // "café ok" — é is 2 bytes
    app.input.cursor = 0;
    app.mouse.input_area = Rect::new(0, 0, 40, 3);
    app.mouse.input_prefix_len = 2;

    // Click at column 7: content_start = 0+1+2 = 3, target_col = 7-3 = 4
    // Characters: c(1) a(1) f(1) é(2bytes,1col) → 4 chars = 5 bytes
    app.handle_mouse_event(mouse_down(7, 1));
    assert_eq!(app.input.cursor, 5); // byte offset of space after "café"
}

/// Toggle an overlay to the requested state. Routes through
/// `open_overlay`/`close_overlay` so the test mirrors production
/// callers, and special-cases GroupMenu's sub-state field.
fn toggle_overlay(app: &mut App, kind: OverlayKind, on: bool) {
    if on {
        app.open_overlay(kind);
    } else if app.is_overlay(kind) {
        app.close_overlay();
    }
    // GroupMenu carries an extra Option<GroupMenuState> sub-state that
    // historically also encoded visibility. Keep it in sync so tests
    // exercising group-menu rendering still see Some(Menu) when open.
    if matches!(kind, OverlayKind::GroupMenu) {
        app.group_menu.state = if on { Some(GroupMenuState::Menu) } else { None };
    }
}

const ALL_OVERLAYS: &[OverlayKind] = &[
    OverlayKind::SidebarFilter,
    OverlayKind::PollVote,
    OverlayKind::PinDuration,
    OverlayKind::ActionMenu,
    OverlayKind::DeleteConfirm,
    OverlayKind::FilePicker,
    OverlayKind::EmojiPicker,
    OverlayKind::ReactionPicker,
    OverlayKind::MessageRequest,
    OverlayKind::GroupMenu,
    OverlayKind::About,
    OverlayKind::Profile,
    OverlayKind::Help,
    OverlayKind::Verify,
    OverlayKind::Forward,
    OverlayKind::Contacts,
    OverlayKind::Search,
    OverlayKind::SettingsProfiles,
    OverlayKind::ThemePicker,
    OverlayKind::Keybindings,
    OverlayKind::Customize,
    OverlayKind::Settings,
    OverlayKind::Autocomplete,
];

#[rstest]
fn active_overlay_covers_every_variant(mut app: App) {
    // Tripwire: `ALL_OVERLAYS` is a hand-maintained slice because Rust has
    // no stable way to enumerate enum variants. Adding a variant without
    // extending this slice would silently skip it; the length check turns
    // that into a loud test failure.
    assert_eq!(
        ALL_OVERLAYS.len(),
        23,
        "ALL_OVERLAYS is out of sync with OverlayKind - update when adding or removing a variant"
    );

    assert_eq!(app.active_overlay(), None);
    assert!(!app.has_overlay());

    for &kind in ALL_OVERLAYS {
        toggle_overlay(&mut app, kind, true);
        assert_eq!(
            app.active_overlay(),
            Some(kind),
            "active_overlay did not match after enabling {kind:?}"
        );
        assert!(app.has_overlay(), "has_overlay returned false for {kind:?}");
        toggle_overlay(&mut app, kind, false);
    }

    assert_eq!(app.active_overlay(), None);
    assert!(!app.has_overlay());
}

// --- Vim normal-mode keybinding tests ---

#[rstest]
fn gg_scrolls_to_top(mut app: App) {
    for i in 0..20 {
        let msg = make_msg("+1", Some(&format!("msg {i}")), None, false);
        app.handle_signal_event(SignalEvent::MessageReceived(msg));
    }
    app.active_conversation = Some("+1".to_string());
    app.scroll.offset = 0;
    app.mode = InputMode::Normal;

    // First g sets pending
    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('g'));
    assert_eq!(app.pending_normal_key, Some('g'));

    // Second g scrolls to top
    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('g'));
    assert_eq!(app.pending_normal_key, None);
    assert_eq!(app.scroll.offset, 20);
}

#[rstest]
fn dd_shows_delete_confirm(mut app: App) {
    let msg = make_msg("+1", Some("hello"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    app.active_conversation = Some("+1".to_string());
    app.mode = InputMode::Normal;

    // First d sets pending
    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('d'));
    assert_eq!(app.pending_normal_key, Some('d'));
    assert!(!app.is_overlay(OverlayKind::DeleteConfirm));

    // Second d triggers delete confirm
    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('d'));
    assert_eq!(app.pending_normal_key, None);
    assert!(app.is_overlay(OverlayKind::DeleteConfirm));
}

/// #819: the outgoing delete prompt was wider than the popup, and Paragraph
/// truncates unless wrapping is on, so "(n)o" was clipped.
#[rstest]
fn delete_confirm_shows_full_outgoing_prompt(mut app: App) {
    let mut msg = make_msg("+15550001111", Some("hello"), None, true);
    msg.destination = Some("+15550001111".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    app.active_conversation = Some("+15550001111".to_string());
    app.scroll.focused_index = Some(0);
    app.open_overlay(OverlayKind::DeleteConfirm);

    let prompt = "Delete for everyone? (y)es / (l)ocal / (n)o";
    // 100 fits the prompt on one row. 40 forces centered_popup to clamp
    // the box, so the tail has to wrap instead of being truncated.
    for (width, needle) in [(100u16, prompt), (40, "(n)o")] {
        let backend = ratatui::backend::TestBackend::new(width, 24);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let screen: String = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            screen.contains(needle),
            "prompt clipped at width {width}:\n{screen}"
        );
    }
}

#[rstest]
fn pending_key_cancelled_by_esc(mut app: App) {
    app.mode = InputMode::Normal;
    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('g'));
    assert_eq!(app.pending_normal_key, Some('g'));

    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Esc);
    assert_eq!(app.pending_normal_key, None);
}

#[rstest]
fn pending_key_discarded_on_other_key(mut app: App) {
    let msg = make_msg("+1", Some("hello"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    app.active_conversation = Some("+1".to_string());
    app.mode = InputMode::Normal;

    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('g'));
    assert_eq!(app.pending_normal_key, Some('g'));

    // Pressing 'j' clears pending and processes j normally
    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('j'));
    assert_eq!(app.pending_normal_key, None);
}

#[rstest]
fn o_preserves_composer_buffer(mut app: App) {
    app.mode = InputMode::Normal;
    app.input.buffer = "hello world".to_string();
    app.input.cursor = 5;

    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('o'));

    assert_eq!(app.mode, InputMode::Insert);
    assert_eq!(app.input.buffer, "hello world\n");
    assert_eq!(app.input.cursor, 12);
}

#[rstest]
fn jk_focus_messages(mut app: App) {
    for i in 0..5 {
        let msg = make_msg("+1", Some(&format!("msg {i}")), None, false);
        app.handle_signal_event(SignalEvent::MessageReceived(msg));
    }
    app.active_conversation = Some("+1".to_string());
    app.mode = InputMode::Normal;

    // k (FocusPrevMessage) should invoke jump_to_adjacent_message
    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('k'));
    assert!(app.scroll.focused_index.is_some());
}

#[rstest]
fn pending_key_cleared_on_mode_transition(mut app: App) {
    app.mode = InputMode::Normal;

    // Press g to set pending
    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('g'));
    assert_eq!(app.pending_normal_key, Some('g'));

    // Press i to enter Insert mode -- pending should be cleared
    app.handle_normal_key(KeyModifiers::NONE, KeyCode::Char('i'));
    assert_eq!(app.pending_normal_key, None);
    assert_eq!(app.mode, InputMode::Insert);
}

#[rstest]
fn ctrl_e_scrolls_without_focus(mut app: App) {
    for i in 0..20 {
        let msg = make_msg("+1", Some(&format!("msg {i}")), None, false);
        app.handle_signal_event(SignalEvent::MessageReceived(msg));
    }
    app.active_conversation = Some("+1".to_string());
    app.mode = InputMode::Normal;
    app.scroll.offset = 5;
    app.scroll.focused_index = Some(10);

    // Ctrl-E (ScrollDown) should scroll viewport and clear focus
    app.handle_normal_key(KeyModifiers::CONTROL, KeyCode::Char('e'));
    assert_eq!(app.scroll.offset, 4);
    assert_eq!(app.scroll.focused_index, None);
}

// --- Helper for building a SignalMessage ---

fn make_msg(
    source: &str,
    body: Option<&str>,
    group_id: Option<&str>,
    is_outgoing: bool,
) -> SignalMessage {
    // Distinct, strictly increasing timestamps: Signal message identity is
    // (sender, timestamp), so two messages from one sender never share a
    // millisecond on the real wire. Tests that loop make_msg() faster than
    // the clock ticks would otherwise collide with the U6 dedup index.
    static NEXT_TS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    let now = chrono::Utc::now().timestamp_millis();
    let ts_ms = NEXT_TS
        .fetch_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |prev| Some(prev.max(now - 1) + 1),
        )
        .map(|prev| prev.max(now - 1) + 1)
        .unwrap_or(now);
    SignalMessage {
        source: source.to_string(),
        source_name: None,
        source_uuid: None,
        timestamp: chrono::DateTime::from_timestamp_millis(ts_ms).expect("valid ts"),
        body: body.map(|s| s.to_string()),
        attachments: vec![],
        group_id: group_id.map(|s| s.to_string()),
        group_name: None,
        is_outgoing,
        destination: None,
        mentions: vec![],
        text_styles: vec![],
        quote: None,
        expires_in_seconds: 0,
        previews: Vec::new(),
        missing_sticker: None,
    }
}

/// Like `make_msg` but with an explicit millisecond timestamp offset, so
/// tests that send multiple messages in quick succession get distinct
/// timestamps (avoiding the dedup path).
fn make_msg_with_ts(
    source: &str,
    body: Option<&str>,
    group_id: Option<&str>,
    is_outgoing: bool,
    ts_ms: i64,
) -> SignalMessage {
    let mut m = make_msg(source, body, group_id, is_outgoing);
    m.timestamp = chrono::DateTime::from_timestamp_millis(ts_ms).unwrap();
    m
}

// --- Typing indicator tests ---

#[rstest]
fn typing_indicator_adds_and_removes(mut app: App) {
    app.handle_signal_event(SignalEvent::TypingIndicator {
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        is_typing: true,
        group_id: None,
    });
    assert!(app.typing.indicators.contains_key("+1"));
    // Display-only: a name on a typing event is not a contact (#887).
    assert_eq!(app.store.person_name("+1"), Some("Alice"));
    assert!(!app.store.contact_names.contains_key("+1"));

    app.handle_signal_event(SignalEvent::TypingIndicator {
        sender: "+1".to_string(),
        sender_name: None,
        is_typing: false,
        group_id: None,
    });
    assert!(!app.typing.indicators.contains_key("+1"));
}

// --- Error event ---

#[rstest]
fn error_event_sets_status(mut app: App) {
    app.handle_signal_event(SignalEvent::Error("connection lost".to_string()));
    assert!(app.status_message.contains("connection lost"));
}

// --- Attachment tests ---

#[rstest]
fn message_with_image_attachment(mut app: App) {
    let mut msg = make_msg("+1", None, None, false);
    msg.attachments = vec![Attachment {
        id: "a1".to_string(),
        content_type: "image/jpeg".to_string(),
        filename: Some("photo.jpg".to_string()),
        local_path: None,
        created_by_siggy: false,
        missing: None,
    }];
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let conv = &app.store.conversations["+1"];
    assert!(
        conv.messages
            .iter()
            .any(|m| m.body.contains("[image: photo.jpg]"))
    );
}

#[rstest]
fn message_with_non_image_attachment(mut app: App) {
    let mut msg = make_msg("+1", None, None, false);
    msg.attachments = vec![Attachment {
        id: "a1".to_string(),
        content_type: "application/pdf".to_string(),
        filename: Some("doc.pdf".to_string()),
        local_path: None,
        created_by_siggy: false,
        missing: None,
    }];
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let conv = &app.store.conversations["+1"];
    assert!(
        conv.messages
            .iter()
            .any(|m| m.body.contains("[attachment: doc.pdf]"))
    );
}

#[rstest]
fn message_with_body_and_attachment(mut app: App) {
    let mut msg = make_msg("+1", Some("look at this"), None, false);
    msg.attachments = vec![Attachment {
        id: "a1".to_string(),
        content_type: "image/png".to_string(),
        filename: Some("img.png".to_string()),
        local_path: None,
        created_by_siggy: false,
        missing: None,
    }];
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let conv = &app.store.conversations["+1"];
    // Should have 2 display messages: text body + attachment
    assert_eq!(conv.messages.len(), 2);
    assert!(conv.messages[0].body.contains("look at this"));
    assert!(conv.messages[1].body.contains("[image: img.png]"));
}

#[rstest]
fn attachment_without_filename_uses_content_type(mut app: App) {
    let mut msg = make_msg("+1", None, None, false);
    msg.attachments = vec![Attachment {
        id: "a1".to_string(),
        content_type: "application/x-thing".to_string(),
        filename: None,
        local_path: None,
        created_by_siggy: false,
        missing: None,
    }];
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let conv = &app.store.conversations["+1"];
    assert!(
        conv.messages
            .iter()
            .any(|m| m.body.contains("[attachment: application/x-thing]"))
    );
}

// --- #762: image decode/downscale is deferred off the UI thread ---

/// Write a small real PNG into a tempdir that outlives the test and return its path.
fn write_tmp_png(name: &str) -> String {
    let path = crate::test_support::test_tempdir().join(name);
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 30, 30]))
        .save(&path)
        .expect("write png");
    path.to_string_lossy().into_owned()
}

fn incoming_image_msg(path: &str) -> SignalMessage {
    let mut msg = make_msg("+1", None, None, false);
    msg.attachments = vec![Attachment {
        id: "a1".to_string(),
        content_type: "image/png".to_string(),
        filename: Some("pic.png".to_string()),
        local_path: Some(path.to_string()),
        created_by_siggy: false,
        missing: None,
    }];
    msg
}

#[rstest]
fn incoming_image_attachment_defers_render(mut app: App) {
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    let path = write_tmp_png("pic.png");
    app.handle_signal_event(SignalEvent::MessageReceived(incoming_image_msg(&path)));

    let msg = app.store.conversations["+1"]
        .messages
        .iter()
        .find(|m| m.body.starts_with("[image:"))
        .expect("image message stored");
    assert_eq!(msg.image_path.as_deref(), Some(path.as_str()));
    assert!(
        msg.image_lines.is_none(),
        "image must not be rendered synchronously on receive"
    );
}

#[rstest]
fn incoming_link_preview_image_defers_render(mut app: App) {
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    app.image.show_link_previews = true;
    let path = write_tmp_png("preview.png");
    let mut msg = make_msg("+1", Some("see https://example.com"), None, false);
    msg.previews = vec![crate::signal::types::LinkPreview {
        url: "https://example.com".to_string(),
        title: Some("Example".to_string()),
        description: None,
        image_path: Some(path.clone()),
        image_created_by_siggy: false,
    }];
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    let dm = &app.store.conversations["+1"].messages[0];
    let preview = dm.preview.as_ref().expect("preview attached");
    assert_eq!(preview.image_path.as_deref(), Some(path.as_str()));
    assert_eq!(dm.preview_image_path.as_deref(), Some(path.as_str()));
    assert!(
        dm.preview_image_lines.is_none(),
        "preview image must not be rendered synchronously on receive"
    );
}

#[rstest]
fn outgoing_image_attachment_defers_render(mut app: App) {
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    let path = write_tmp_png("sent.png");
    app.pending_attachment = Some(std::path::PathBuf::from(&path));
    app.input.buffer = "caption".to_string();
    app.input.cursor = app.input.buffer.len();

    let req = app.handle_input();
    assert!(matches!(req, Some(SendRequest::Message { .. })));

    let msg = app.store.conversations["+1"]
        .messages
        .last()
        .expect("outgoing message stored");
    assert!(msg.body.starts_with("[image: sent.png]"));
    assert_eq!(msg.image_path.as_deref(), Some(path.as_str()));
    assert!(
        msg.image_lines.is_none(),
        "sent image must not be rendered synchronously"
    );
}

#[rstest]
#[tokio::test]
async fn background_render_picks_up_incoming_image(mut app: App) {
    app.image.image_mode = crate::domain::ImageMode::Halfblock;
    let path = write_tmp_png("bg.png");
    app.handle_signal_event(SignalEvent::MessageReceived(incoming_image_msg(&path)));
    app.join_conversation("+1");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.ensure_active_images();
        let msg = app.store.conversations["+1"]
            .messages
            .iter()
            .find(|m| m.body.starts_with("[image:"))
            .expect("image message stored");
        if msg.image_lines.is_some() {
            assert!(
                msg.image_lines.as_ref().is_some_and(|l| !l.is_empty()),
                "background render produced lines"
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background render did not complete within 5s"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[rstest]
fn audio_attachment_renders_as_voice(mut app: App) {
    // Voice notes / audio attachments get a play affordance, not the generic
    // attachment label (#199).
    let mut msg = make_msg("+1", None, None, false);
    msg.attachments = vec![Attachment {
        id: "a1".to_string(),
        content_type: "audio/ogg".to_string(),
        filename: None,
        local_path: None,
        created_by_siggy: false,
        missing: None,
    }];
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let conv = &app.store.conversations["+1"];
    assert!(
        conv.messages
            .iter()
            .any(|m| m.body.contains("[voice \u{25b6} audio/ogg]")),
        "audio attachment should render as a voice play affordance"
    );
}

// --- Bell / notification tests ---

#[rstest]
fn bell_rings_for_background_dm(mut app: App) {
    app.sync.active = false;
    // "+1" must be a known contact so conversation is accepted
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store
        .get_or_create_conversation("+other", "Other", false, &app.db);
    app.active_conversation = Some("+other".to_string());
    app.notifications.notify_direct = true;

    let msg = make_msg("+1", Some("hey"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(app.notifications.pending_bell);
}

#[rstest]
fn bell_not_set_for_active_conversation(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.notifications.notify_direct = true;

    let msg = make_msg("+1", Some("hey"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(!app.notifications.pending_bell);
}

#[rstest]
fn bell_skipped_when_notify_disabled(mut app: App) {
    app.store
        .get_or_create_conversation("+other", "Other", false, &app.db);
    app.active_conversation = Some("+other".to_string());
    app.notifications.notify_direct = false;

    let msg = make_msg("+1", Some("hey"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(!app.notifications.pending_bell);
}

#[rstest]
fn bell_for_group_respects_setting(mut app: App) {
    app.sync.active = false;
    app.handle_signal_event(SignalEvent::GroupList(vec![Group {
        id: "g1".to_string(),
        name: "Team".to_string(),
        members: vec![],
        member_uuids: vec![],
        expiration_timer: None,
        is_member: true,
    }]));
    app.store
        .get_or_create_conversation("+other", "Other", false, &app.db);
    app.active_conversation = Some("+other".to_string());

    // group notifications enabled
    app.notifications.notify_group = true;
    let msg = make_msg("+1", Some("hi team"), Some("g1"), false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(app.notifications.pending_bell);

    // reset and disable
    app.notifications.pending_bell = false;
    app.notifications.notify_group = false;
    let msg2 = make_msg("+2", Some("again"), Some("g1"), false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg2));
    assert!(!app.notifications.pending_bell);
}

// --- Unread count tests ---

#[rstest]
fn unread_increments_for_background(mut app: App) {
    // No active conversation
    app.active_conversation = None;
    let msg = make_msg("+1", Some("hey"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert_eq!(app.store.conversations["+1"].unread, 1);
}

#[rstest]
fn unread_no_increment_for_active(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    let msg = make_msg("+1", Some("hey"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert_eq!(app.store.conversations["+1"].unread, 0);
}

// --- Read receipt tests ---

/// Who gets a read receipt for what, in queue order.
fn queued_receipts(app: &App) -> Vec<(String, Vec<i64>)> {
    let queued = app.pending.read_receipts.iter();
    queued
        .map(|r| (r.recipient.clone(), r.timestamps.clone()))
        .collect()
}

#[rstest]
fn active_conv_queues_read_receipt(mut app: App) {
    app.sync.active = false;
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.send_read_receipts = true;

    let msg = make_msg("+1", Some("hey"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(
        !app.pending.read_receipts.is_empty(),
        "expected read receipt to be queued"
    );
    assert_eq!(app.pending.read_receipts[0].recipient, "+1");
}

// --- Expiration timer sync ---

#[rstest]
fn handle_message_syncs_expiration_timer(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    assert_eq!(app.store.conversations["+1"].expiration_timer, 0);

    let mut msg = make_msg("+1", Some("secret"), None, false);
    msg.expires_in_seconds = 3600;
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert_eq!(app.store.conversations["+1"].expiration_timer, 3600);
}

// --- Paste command tests ---

#[rstest]
fn paste_text_inserts_into_composer(mut app: App) {
    // handle_paste_text delegates to handle_paste for plain text, which guards on Insert mode
    app.mode = InputMode::Insert;
    app.active_conversation = Some("test-conv".to_string());
    app.handle_paste_text("hello world");
    assert_eq!(app.input.buffer, "hello world");
}

#[rstest]
fn paste_file_path_inserts_as_text(mut app: App) {
    // File paths in clipboard text are treated as plain text, not auto-attached
    let path = format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
    app.mode = InputMode::Insert;
    app.active_conversation = Some("test-conv".to_string());
    app.handle_paste_text(&path);
    assert!(app.pending_attachment.is_none());
    assert_eq!(app.input.buffer, path);
}

#[rstest]
fn paste_empty_text_shows_status_message(mut app: App) {
    app.active_conversation = Some("test-conv".to_string());
    app.handle_paste_text("   ");
    assert!(app.status_message.contains("empty"));
    assert!(app.pending_attachment.is_none());
    assert!(app.input.buffer.is_empty());
}

#[rstest]
fn paste_clipboard_image_saves_png_as_attachment(mut app: App) {
    let img_data = arboard::ImageData {
        width: 2,
        height: 2,
        bytes: std::borrow::Cow::Owned(vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
        ]),
    };

    app.active_conversation = Some("test-conv".to_string());
    app.handle_clipboard_image(img_data);

    assert!(app.pending_attachment.is_some());
    let path = app.pending_attachment.as_ref().unwrap();
    assert!(path.exists(), "PNG file should have been written to disk");
    assert!(path.to_string_lossy().contains("clipboard_"));
    assert!(path.extension().is_some_and(|e| e == "png"));

    // Clean up
    let _ = std::fs::remove_file(path);
}

#[rstest]
fn paste_command_without_active_conversation_sets_error(mut app: App) {
    // active_conversation is None by default in test fixture
    app.handle_paste_command();
    assert!(app.status_message.contains("No active conversation"));
}

// --- Typing indicator scoping ---

#[rstest]
fn group_typing_indicator_keyed_by_group_not_sender(mut app: App) {
    // Alice types in group-a. The typing indicator must be stored under
    // "group-a", not under Alice's phone number.
    app.handle_signal_event(SignalEvent::TypingIndicator {
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        is_typing: true,
        group_id: Some("group-a".to_string()),
    });

    assert!(
        app.typing.indicators.contains_key("group-a"),
        "typing indicator should be keyed by group ID"
    );
    assert!(
        !app.typing.indicators.contains_key("+1"),
        "typing indicator must NOT be keyed by sender phone"
    );
    // Inner map stores the sender phone so we can resolve the display name
    assert!(app.typing.indicators["group-a"].contains_key("+1"));
}

#[rstest]
fn group_typing_does_not_bleed_into_other_group(mut app: App) {
    // Alice types in group-a. Viewing group-b must show no typing indicator.
    app.store
        .get_or_create_conversation("group-a", "Group A", true, &app.db);
    app.store
        .get_or_create_conversation("group-b", "Group B", true, &app.db);

    app.handle_signal_event(SignalEvent::TypingIndicator {
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        is_typing: true,
        group_id: Some("group-a".to_string()),
    });

    // Viewing group-b: no indicator should be visible for it
    assert!(
        !app.typing.indicators.contains_key("group-b"),
        "group-a typing must not bleed into group-b"
    );
}

#[rstest]
fn direct_typing_indicator_keyed_by_sender(mut app: App) {
    // 1:1 typing (no group_id) must still be keyed by sender phone number.
    app.handle_signal_event(SignalEvent::TypingIndicator {
        sender: "+1".to_string(),
        sender_name: None,
        is_typing: true,
        group_id: None,
    });

    assert!(
        app.typing.indicators.contains_key("+1"),
        "1:1 typing indicator should be keyed by sender phone"
    );
}

#[rstest]
fn concurrent_typers_in_group(mut app: App) {
    // Alice and Bob both type in the same group
    app.handle_signal_event(SignalEvent::TypingIndicator {
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        is_typing: true,
        group_id: Some("group-a".to_string()),
    });
    app.handle_signal_event(SignalEvent::TypingIndicator {
        sender: "+2".to_string(),
        sender_name: Some("Bob".to_string()),
        is_typing: true,
        group_id: Some("group-a".to_string()),
    });

    let senders = &app.typing.indicators["group-a"];
    assert_eq!(senders.len(), 2);
    assert!(senders.contains_key("+1"));
    assert!(senders.contains_key("+2"));

    // Alice stops typing
    app.handle_signal_event(SignalEvent::TypingIndicator {
        sender: "+1".to_string(),
        sender_name: None,
        is_typing: false,
        group_id: Some("group-a".to_string()),
    });

    let senders = &app.typing.indicators["group-a"];
    assert_eq!(senders.len(), 1);
    assert!(senders.contains_key("+2"));

    // Bob stops typing — entry should be fully removed
    app.handle_signal_event(SignalEvent::TypingIndicator {
        sender: "+2".to_string(),
        sender_name: None,
        is_typing: false,
        group_id: Some("group-a".to_string()),
    });

    assert!(!app.typing.indicators.contains_key("group-a"));
}

#[test]
fn is_stale_filters_correctly() {
    let empty_group = Conversation {
        name: "abc123groupid".to_string(),
        id: "abc123groupid".to_string(),
        messages: vec![],
        unread: 0,
        is_group: true,
        expiration_timer: 0,
        accepted: true,
        archived: false,
    };
    assert!(
        empty_group.is_stale(),
        "group with no messages and name==id is stale"
    );

    let named_group = Conversation {
        name: "Book Club".to_string(),
        id: "abc123groupid".to_string(),
        messages: vec![],
        unread: 0,
        is_group: true,
        expiration_timer: 0,
        accepted: true,
        archived: false,
    };
    assert!(
        !named_group.is_stale(),
        "group with a real name is not stale"
    );

    let phone_contact = Conversation {
        name: "+15551234567".to_string(),
        id: "+15551234567".to_string(),
        messages: vec![],
        unread: 0,
        is_group: false,
        expiration_timer: 0,
        accepted: true,
        archived: false,
    };
    assert!(
        !phone_contact.is_stale(),
        "contact with phone number is not stale"
    );

    let uuid_contact = Conversation {
        name: "8eb3dbda-1234-5678".to_string(),
        id: "8eb3dbda-1234-5678".to_string(),
        messages: vec![],
        unread: 0,
        is_group: false,
        expiration_timer: 0,
        accepted: true,
        archived: false,
    };
    assert!(
        uuid_contact.is_stale(),
        "contact with UUID-only name is stale"
    );
}

#[test]
fn classify_file_open_allows_safe_type_in_download_dir() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("photo.jpg");
    std::fs::write(&file, b"x").unwrap();
    assert!(matches!(
        classify_file_open(file.to_str().unwrap(), dir.path()),
        OpenFileDecision::Allow(_)
    ));
}

#[test]
fn classify_file_open_allows_uppercase_extension() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("PHOTO.JPG");
    std::fs::write(&file, b"x").unwrap();
    assert!(matches!(
        classify_file_open(file.to_str().unwrap(), dir.path()),
        OpenFileDecision::Allow(_)
    ));
}

#[test]
fn classify_file_open_rejects_path_outside_download_dir() {
    let download = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let file = elsewhere.path().join("doc.pdf");
    std::fs::write(&file, b"x").unwrap();
    assert_eq!(
        classify_file_open(file.to_str().unwrap(), download.path()),
        OpenFileDecision::OutsideDownloadDir
    );
}

#[test]
fn classify_file_open_rejects_executable_and_unknown_types() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "evil.hta", "evil.exe", "evil.lnk", "evil.bat", "evil.ps1", "noext",
    ] {
        let file = dir.path().join(name);
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            classify_file_open(file.to_str().unwrap(), dir.path()),
            OpenFileDecision::UnsafeType,
            "expected UnsafeType for {name}"
        );
    }
}

#[test]
fn classify_file_open_missing_file_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nope.png");
    assert_eq!(
        classify_file_open(path.to_str().unwrap(), dir.path()),
        OpenFileDecision::NotFound
    );
}

#[test]
fn classify_file_open_rejects_everything_when_download_dir_unset() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("photo.jpg");
    std::fs::write(&file, b"x").unwrap();
    assert_eq!(
        classify_file_open(file.to_str().unwrap(), Path::new("")),
        OpenFileDecision::OutsideDownloadDir
    );
}

#[test]
fn extract_http_url_from_body() {
    let body = "check this out https://example.com/page and more text";
    assert_eq!(
        extract_http_url(body),
        Some("https://example.com/page".to_string())
    );
}

#[test]
fn extract_http_url_skips_file_uri() {
    let body = "[image: photo.jpg](file:///home/user/photo.jpg) see https://example.com";
    assert_eq!(
        extract_http_url(body),
        Some("https://example.com".to_string())
    );
}

#[test]
fn extract_http_url_none_for_plain_text() {
    assert_eq!(extract_http_url("hello world"), None);
}

#[test]
fn extract_http_url_with_trailing_paren() {
    let body = "link (https://example.com/path) here";
    assert_eq!(
        extract_http_url(body),
        Some("https://example.com/path".to_string())
    );
}

// --- Action menu item tests ---

#[rstest]
fn action_menu_shows_open_attachment(mut app: App) {
    let mut msg = make_msg("+1", None, None, false);
    msg.attachments = vec![Attachment {
        id: "123".to_string(),
        content_type: "application/pdf".to_string(),
        filename: Some("doc.pdf".to_string()),
        local_path: Some("/tmp/doc.pdf".to_string()),
        created_by_siggy: false,
        missing: None,
    }];
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    app.active_conversation = Some("+1".to_string());
    let items = app.action_menu_items();
    assert!(
        items.iter().any(|a| a.label == "Open attachment"),
        "expected Open attachment in menu"
    );
}

#[rstest]
fn action_menu_shows_open_link(mut app: App) {
    let msg = make_msg("+1", Some("check https://example.com"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    app.active_conversation = Some("+1".to_string());
    let items = app.action_menu_items();
    assert!(
        items.iter().any(|a| a.label == "Open link"),
        "expected Open link in menu"
    );
}

#[rstest]
fn action_menu_shows_both_open_items(mut app: App) {
    // Send a message with a URL body and an attachment with a local path.
    // The body and attachment are stored as separate DisplayMessages with the
    // same timestamp; body is at index 0, attachment at index 1.
    // Focus index 0 (the body message) to verify "Open link" appears.
    let mut msg = make_msg("+1", Some("see https://example.com"), None, false);
    msg.attachments = vec![Attachment {
        id: "456".to_string(),
        content_type: "image/png".to_string(),
        filename: Some("photo.png".to_string()),
        local_path: Some("/tmp/photo.png".to_string()),
        created_by_siggy: false,
        missing: None,
    }];
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    app.active_conversation = Some("+1".to_string());
    // Index 0 is the body message ("see https://example.com")
    app.scroll.focused_index = Some(0);
    let items_body = app.action_menu_items();
    assert!(
        items_body.iter().any(|a| a.label == "Open link"),
        "expected Open link for body message"
    );
    // Index 1 is the attachment message ("[image: photo.png](file:///tmp/photo.png)")
    app.scroll.focused_index = Some(1);
    let items_att = app.action_menu_items();
    assert!(
        items_att.iter().any(|a| a.label == "Open attachment"),
        "expected Open attachment for attachment message"
    );
}

#[rstest]
fn action_menu_no_open_for_plain_text(mut app: App) {
    let msg = make_msg("+1", Some("just a regular message"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    app.active_conversation = Some("+1".to_string());
    let items = app.action_menu_items();
    assert!(
        !items.iter().any(|a| a.label == "Open attachment"),
        "should not have Open attachment"
    );
    assert!(
        !items.iter().any(|a| a.label == "Open link"),
        "should not have Open link"
    );
}

#[rstest]
fn action_menu_respects_focused_index(mut app: App) {
    // Message 0: has a URL
    let msg1 = make_msg("+1", Some("check https://example.com"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg1));
    // Message 1: plain text (last/newest)
    let msg2 = make_msg("+1", Some("just text"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg2));
    app.active_conversation = Some("+1".to_string());

    // Without focus, defaults to last message (plain text) — no Open link
    let items = app.action_menu_items();
    assert!(
        !items.iter().any(|a| a.label == "Open link"),
        "last msg has no URL"
    );

    // Focus the first message (the one with a URL)
    app.scroll.focused_index = Some(0);
    let items = app.action_menu_items();
    assert!(
        items.iter().any(|a| a.label == "Open link"),
        "focused msg has URL, should show Open link"
    );
}

fn push_outgoing(app: &mut App, conv_id: &str, body: &str, status: MessageStatus, ts: i64) {
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    app.active_conversation = Some(conv_id.to_string());
    app.db
        .insert_message(
            conv_id,
            "you",
            "2025-01-01T00:00:00Z",
            body,
            false,
            Some(status),
            ts,
        )
        .unwrap();
    let conv = app.store.conversations.get_mut(conv_id).unwrap();
    conv.messages.push(DisplayMessage {
        sender: "you".to_string(),
        timestamp: chrono::Utc::now(),
        body: body.to_string(),
        is_system: false,
        is_attachment: false,
        image_lines: None,
        image_path: None,
        status: Some(status),
        timestamp_ms: ts,
        reactions: Vec::new(),
        mention_ranges: Vec::new(),
        style_ranges: Vec::new(),
        body_raw: None,
        mentions: Vec::new(),
        quote: None,
        is_edited: false,
        is_deleted: false,
        is_pinned: false,
        sender_id: app.account.clone(),
        expires_in_seconds: 0,
        expiration_start_ms: 0,
        poll_data: None,
        poll_votes: Vec::new(),
        preview: None,
        preview_image_lines: None,
        preview_image_path: None,
        image_dims: None,
        preview_image_dims: None,
    });
    app.scroll.focused_index = Some(conv.messages.len() - 1);
}

#[rstest]
fn action_menu_shows_resend_only_for_failed(mut app: App) {
    push_outgoing(&mut app, "+1", "hello", MessageStatus::Failed, 1000);
    assert!(
        app.action_menu_items()
            .iter()
            .any(|a| a.key_hint == ActionMenuHint::Resend)
    );
    app.store.conversations.get_mut("+1").unwrap().messages[0].status = Some(MessageStatus::Sent);
    assert!(
        !app.action_menu_items()
            .iter()
            .any(|a| a.key_hint == ActionMenuHint::Resend)
    );
}

#[rstest]
fn resend_failed_message_flips_status_and_keeps_timestamp(mut app: App) {
    let ts = 1700000000000_i64;
    push_outgoing(&mut app, "+1", "hello", MessageStatus::Failed, ts);

    let req = app
        .execute_action_by_hint(ActionMenuHint::Resend)
        .expect("resend");
    match req {
        SendRequest::Message {
            recipient,
            body,
            local_ts_ms,
            attachment,
            ..
        } => {
            assert_eq!(recipient, "+1");
            assert_eq!(body, "hello");
            assert_eq!(local_ts_ms, ts);
            assert!(attachment.is_none());
        }
        _ => panic!("expected Message"),
    }
    assert_eq!(
        app.store.conversations["+1"].messages[0].status,
        Some(MessageStatus::Sending)
    );
    let reloaded = app.db.load_messages_page("+1", 10, 0).unwrap();
    assert_eq!(reloaded[0].status, Some(MessageStatus::Sending));
}

/// #1006: a send without an outcome for too long shows as failed, but is not
/// sent a second time while it may still go out.
#[rstest]
#[case::goes_out_late(true)]
#[case::fails_late(false)]
fn an_overdue_message_waits_for_its_outcome(mut app: App, #[case] goes_out: bool) {
    let ts = 1700000000000_i64;
    push_outgoing(&mut app, "+1", "hello", MessageStatus::Sending, ts);
    let token = SendToken::new("slow".to_string());
    let sent = ("+1".to_string(), ts);
    app.pending.sends.insert(token.clone(), sent);
    let status = |app: &App| {
        let stored = app.db.load_messages_page("+1", 10, 0).unwrap();
        let shown = app.store.conversations["+1"].messages[0].status;
        assert_eq!(stored[0].status, shown);
        shown
    };

    app.handle_signal_event(SignalEvent::SendOverdue {
        token: token.clone(),
    });
    assert_eq!(status(&app), Some(MessageStatus::Failed));
    assert_eq!(
        app.status_message,
        "Message not confirmed, it may still go out"
    );
    let again = app.execute_action_by_hint(ActionMenuHint::Resend);
    assert!(again.is_none(), "it would arrive twice");
    assert_eq!(status(&app), Some(MessageStatus::Failed));

    app.handle_signal_event(match goes_out {
        true => SignalEvent::SendTimestamp {
            token,
            server_ts: ts,
        },
        false => SignalEvent::SendFailed {
            token,
            why: Default::default(),
        },
    });
    let expected = match goes_out {
        true => MessageStatus::Sent,
        false => MessageStatus::Failed,
    };
    assert_eq!(status(&app), Some(expected));
    let again = app.execute_action_by_hint(ActionMenuHint::Resend);
    assert_eq!(again.is_some(), !goes_out);
}

/// The same for an edit, which stays on screen until it has failed.
#[rstest]
#[case::goes_out_late(true)]
#[case::fails_late(false)]
fn an_overdue_edit_waits_for_its_outcome(#[case] goes_out: bool) {
    let (mut app, db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "helo");
    let SendRequest::Edit { local_ts_ms, .. } = edit_875(&mut app, ts, "hello", &[]) else {
        panic!("an edit");
    };
    let token = SendToken::new("slow".to_string());
    let sent = ("+1".to_string(), local_ts_ms);
    app.pending.sends.insert(token.clone(), sent);
    app.handle_signal_event(SignalEvent::SendOverdue {
        token: token.clone(),
    });
    assert_eq!(msg_852(&app, "+1", ts).body, "hello");
    assert_ne!(
        msg_852(&app, "+1", ts).status,
        Some(MessageStatus::Failed),
        "the message itself went out long ago"
    );
    assert_eq!(
        app.status_message,
        "Edit not confirmed, it may still go out"
    );

    app.handle_signal_event(match goes_out {
        true => SignalEvent::SendTimestamp {
            token,
            server_ts: ts + 60_000,
        },
        false => SignalEvent::SendFailed {
            token,
            why: Default::default(),
        },
    });
    let expected = if goes_out { "hello" } else { "helo" };
    assert_eq!(msg_852(&app, "+1", ts).body, expected);
    let fresh = restart_852(&db_path);
    assert_eq!(msg_852(&fresh, "+1", ts).body, expected);
}

#[rstest]
fn resend_reattaches_existing_file(mut app: App) {
    let path = write_tmp_png("again.png");
    let body = "[image: again.png] caption";
    push_outgoing(&mut app, "+1", body, MessageStatus::Failed, 42);
    app.db.record_outgoing_attachment("+1", 42, &path).unwrap();
    let req = app.execute_action_by_hint(ActionMenuHint::Resend).unwrap();
    match req {
        SendRequest::Message {
            body, attachment, ..
        } => {
            assert_eq!(body, "caption");
            assert_eq!(attachment.unwrap().to_string_lossy(), path);
        }
        _ => panic!("expected Message"),
    }
}

#[rstest]
fn resend_ignores_forged_file_uri_in_body(mut app: App) {
    let path = write_tmp_png("secret.png");
    let body = format!("[image: x](file://{path}) hi");
    push_outgoing(&mut app, "+1", &body, MessageStatus::Failed, 43);
    let req = app.execute_action_by_hint(ActionMenuHint::Resend).unwrap();
    match req {
        SendRequest::Message {
            body: sent,
            attachment,
            ..
        } => {
            assert_eq!(sent, body);
            assert!(attachment.is_none());
        }
        _ => panic!("expected Message"),
    }
}

#[rstest]
fn resend_refuses_missing_attachment_with_no_caption(mut app: App) {
    let body = "[attachment: gone.pdf]";
    push_outgoing(&mut app, "+1", body, MessageStatus::Failed, 7);
    app.db
        .record_outgoing_attachment("+1", 7, "/tmp/siggy-does-not-exist-812/gone.pdf")
        .unwrap();
    assert!(app.execute_action_by_hint(ActionMenuHint::Resend).is_none());
    assert_eq!(
        app.store.conversations["+1"].messages[0].status,
        Some(MessageStatus::Failed)
    );
    assert!(app.status_message.contains("the file is gone"));
}

/// A label without a recorded file is from before siggy recorded them. It
/// must not go out as text.
#[rstest]
fn resend_refuses_an_attachment_it_has_no_record_of(mut app: App) {
    push_outgoing(
        &mut app,
        "+1",
        "[image: old.png] look",
        MessageStatus::Failed,
        8,
    );
    assert!(app.execute_action_by_hint(ActionMenuHint::Resend).is_none());
    assert_eq!(
        app.store.conversations["+1"].messages[0].status,
        Some(MessageStatus::Failed)
    );
    assert!(app.status_message.contains("attach the file again"));
}

/// A resent disappearing message gets its full time again, here and after a
/// restart. Its timer runs from this send for everyone else too (#972).
#[rstest]
#[case::disappearing(60)]
#[case::staying(0)]
fn a_resend_starts_the_timer_again(mut app: App, #[case] seconds: i64) {
    let before = chrono::Utc::now().timestamp_millis();
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    let sent = before - 55_000;
    let message = DisplayMessage {
        status: Some(MessageStatus::Failed),
        expires_in_seconds: seconds,
        expiration_start_ms: if seconds > 0 { sent } else { 0 },
        ..outgoing_sending_msg(sent, "hi")
    };
    app.on_message_added("+1", message, WireQuote::default(), 0);

    app.scroll.focused_index = Some(0);
    crate::handlers::resend::resend_selected(&mut app).expect("resend");

    let stored = app.db.load_messages_page("+1", 10, 0).unwrap();
    for message in [&app.store.conversations["+1"].messages[0], &stored[0]] {
        assert_eq!(message.status, Some(MessageStatus::Sending));
        if seconds > 0 {
            assert!(message.expiration_start_ms >= before);
        } else {
            assert_eq!(message.expiration_start_ms, 0);
        }
    }
}

/// Whatever was sent first is what a resend sends, also after a restart.
#[rstest]
#[case::plain("hello", false, &[])]
#[case::styled("so *very* good", false, &[])]
#[case::mention("hi @Bob, _look_ here", false, &[("Bob", "u-bob")])]
#[case::file("", true, &[])]
#[case::file_and_caption("the *new* one", true, &[])]
#[case::everything("👋 @Bob *see* @Eve ||this||", true, &[("Bob", "u-bob"), ("Eve", "u-eve")])]
fn a_resend_is_the_same_as_the_first_send(
    mut app: App,
    #[case] text: &str,
    #[case] file: bool,
    #[case] picks: &[(&str, &str)],
    #[values(false, true)] restarted: bool,
) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    // Its name holds what ends a label.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a [1] b.png");
    std::fs::write(&path, "x").unwrap();
    app.pending_attachment = file.then(|| path.clone());
    for (name, uuid) in picks {
        app.store
            .uuid_to_name
            .insert(uuid.to_string(), name.to_string());
        app.autocomplete
            .pending_mentions
            .push((name.to_string(), Some(uuid.to_string())));
    }
    app.input.buffer = text.to_string();
    app.input.cursor = text.len();
    let first = app.handle_input().expect("sent");
    let SendRequest::Message { local_ts_ms, .. } = &first else {
        panic!("expected Message");
    };
    crate::handlers::signal::mark_send_failed(&mut app, "+1", *local_ts_ms);
    if restarted {
        app.load_from_db().unwrap();
        app.active_conversation = Some("+1".to_string());
    }
    let again = app
        .execute_action_by_hint(ActionMenuHint::Resend)
        .expect("resent");
    assert_eq!(format!("{again:?}"), format!("{first:?}"));
    assert_eq!(app.store.conversations["+1"].messages.len(), 1);
    assert!(
        app.execute_action_by_hint(ActionMenuHint::Resend).is_none(),
        "not twice"
    );
}

/// It moves to when it was really sent, also after a restart.
#[rstest]
fn a_resent_message_shows_when_it_was_sent(mut app: App) {
    let sent = 1_700_000_000_000;
    push_outgoing(&mut app, "+1", "late", MessageStatus::Failed, 1000);
    app.execute_action_by_hint(ActionMenuHint::Resend).unwrap();
    let token = SendToken::new("rpc-9");
    app.pending
        .sends
        .insert(token.clone(), ("+1".to_string(), 1000));
    app.handle_signal_event(SignalEvent::SendTimestamp {
        token,
        server_ts: sent,
    });
    let shown = &app.store.conversations["+1"].messages[0];
    let stored = &app.db.load_messages_page("+1", 10, 0).unwrap()[0];
    for message in [shown, stored] {
        assert_eq!(message.timestamp.timestamp_millis(), sent);
        assert_eq!(message.status, Some(MessageStatus::Sent));
    }
}

// --- SyncState tests ---

#[rstest]
fn sync_starts_active(app: App) {
    assert!(app.sync.active);
    assert_eq!(app.sync.message_count, 0);
    assert!(!app.sync.user_scrolled);
}

#[rstest]
fn sync_should_end_requires_quiet_and_min_elapsed(mut app: App) {
    assert!(!app.sync.should_end());
    app.sync.started_at = Instant::now() - std::time::Duration::from_secs(15);
    assert!(app.sync.should_end());
    app.sync.last_message_time = Some(Instant::now());
    assert!(!app.sync.should_end());
    app.sync.last_message_time = Some(Instant::now() - std::time::Duration::from_secs(5));
    assert!(app.sync.should_end());
}

#[rstest]
fn sync_suppresses_notifications(mut app: App) {
    assert!(app.sync.active);
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store
        .get_or_create_conversation("+other", "Other", false, &app.db);
    app.active_conversation = Some("+other".to_string());
    app.notifications.notify_direct = true;
    let msg = make_msg("+1", Some("hello"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(!app.notifications.pending_bell);
    assert_eq!(
        app.sync
            .suppressed_notifications
            .get("+1")
            .copied()
            .unwrap_or(0),
        1
    );
    assert!(app.sync.message_count > 0);
}

#[rstest]
fn notifications_fire_after_sync_ends(mut app: App) {
    app.sync.active = false;
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store
        .get_or_create_conversation("+other", "Other", false, &app.db);
    app.active_conversation = Some("+other".to_string());
    app.notifications.notify_direct = true;
    let msg = make_msg("+1", Some("hello"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(app.notifications.pending_bell);
}

#[rstest]
fn sync_captures_pin_on_first_message(mut app: App) {
    // Conversation has a prior message (so there's something to anchor to).
    // First sync arrival captures the pin to that message's timestamp + the
    // current scroll.offset.
    assert!(app.sync.active);
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    let prior = make_msg_with_ts("+1", Some("prior message"), None, false, 1000);
    app.handle_signal_event(SignalEvent::MessageReceived(prior));
    let pinned_ts = app.store.conversations["+1"]
        .messages
        .last()
        .unwrap()
        .timestamp;
    // Set a non-zero offset to verify it's captured rather than coerced to 0.
    app.scroll.offset = 4;

    let msg = make_msg_with_ts("+1", Some("first sync msg"), None, false, 2000);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    let (pin_ts, pin_offset) = app
        .sync
        .pin
        .expect("pin should be captured on first sync msg");
    assert_eq!(pin_ts, pinned_ts);
    assert_eq!(pin_offset, 4);
}

#[rstest]
fn sync_pin_only_captured_once(mut app: App) {
    // Subsequent sync messages must NOT overwrite the pin -- it anchors
    // to the user's view at sync start, not the most recent arrival.
    assert!(app.sync.active);
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    let prior = make_msg_with_ts("+1", Some("prior"), None, false, 1000);
    app.handle_signal_event(SignalEvent::MessageReceived(prior));
    let pinned_ts = app.store.conversations["+1"]
        .messages
        .last()
        .unwrap()
        .timestamp;

    let msg1 = make_msg_with_ts("+1", Some("first"), None, false, 2000);
    app.handle_signal_event(SignalEvent::MessageReceived(msg1));
    let msg2 = make_msg_with_ts("+1", Some("second"), None, false, 3000);
    app.handle_signal_event(SignalEvent::MessageReceived(msg2));

    let (pin_ts, _) = app.sync.pin.expect("pin should still be set");
    assert_eq!(
        pin_ts, pinned_ts,
        "pin must still anchor to the original message"
    );
}

#[rstest]
fn sync_does_not_capture_pin_after_user_scroll(mut app: App) {
    assert!(app.sync.active);
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    let prior = make_msg_with_ts("+1", Some("prior"), None, false, 1000);
    app.handle_signal_event(SignalEvent::MessageReceived(prior));
    app.sync.user_scrolled = true;

    let msg = make_msg_with_ts("+1", Some("sync"), None, false, 2000);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    assert!(app.sync.pin.is_none());
    // Old behavior: scroll.offset += 1 was suppressed by user_scrolled.
    // New behavior preserves that property — scroll.offset stays put.
    assert_eq!(app.scroll.offset, 0);
}

#[rstest]
fn sync_pin_skips_non_active_conversation(mut app: App) {
    // Pin is per-active-conversation. Sync messages for a non-active conv
    // must not capture or overwrite the active conv's pin.
    assert!(app.sync.active);
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    let prior_other = make_msg_with_ts("+2", Some("prior"), None, false, 1000);
    app.handle_signal_event(SignalEvent::MessageReceived(prior_other));

    let msg = make_msg_with_ts("+2", Some("from non-active"), None, false, 2000);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    assert!(
        app.sync.pin.is_none(),
        "sync messages for the non-active conversation must not capture pin"
    );
}

#[rstest]
fn sync_pin_cleared_on_end_sync(mut app: App) {
    app.sync.pin = Some((Utc::now(), 3));
    app.end_sync();
    assert!(app.sync.pin.is_none());
}

#[rstest]
fn sync_pin_cleared_on_conv_switch(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.sync.pin = Some((Utc::now(), 2));
    app.next_conversation();
    assert!(
        app.sync.pin.is_none(),
        "switching conversations must clear the pin so it doesn't apply to the new conv"
    );
}

#[rstest]
fn sync_does_not_advance_read_index_for_active_conv(mut app: App) {
    assert!(app.sync.active);
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    let initial_read = app.store.last_read_index.get("+1").copied().unwrap_or(0);
    let msg = make_msg("+1", Some("hello"), None, false);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    let after_read = app.store.last_read_index.get("+1").copied().unwrap_or(0);
    assert_eq!(
        initial_read, after_read,
        "read index should not advance during sync"
    );
}

#[rstest]
fn end_sync_snaps_to_bottom_and_fires_bell(mut app: App) {
    app.sync.active = true;
    app.sync.message_count = 50;
    app.scroll.offset = 30;
    app.sync
        .suppressed_notifications
        .insert("+1".to_string(), 10);
    app.sync
        .suppressed_notifications
        .insert("+2".to_string(), 5);
    app.end_sync();
    assert!(!app.sync.active);
    assert_eq!(app.scroll.offset, 0);
    assert!(app.notifications.pending_bell);
    assert!(app.sync.suppressed_notifications.is_empty());
}

#[rstest]
fn end_sync_respects_user_scroll(mut app: App) {
    app.sync.active = true;
    app.scroll.offset = 15;
    app.sync.user_scrolled = true;
    app.end_sync();
    assert!(!app.sync.active);
    assert_eq!(app.scroll.offset, 15);
}

/// #918: a sync that ends while signal-cli is being restarted keeps the
/// notice that says so.
#[rstest]
fn end_sync_keeps_the_reconnect_notice(mut app: App) {
    let notice = "signal-cli stopped; retrying in 8s (4/6)";
    app.sync.active = true;
    app.connected = false;
    app.connection_error = Some("signal-cli: no network".to_string());
    app.status_message = notice.to_string();
    app.end_sync();
    assert!(!app.sync.active);
    assert_eq!(app.status_message, notice);
}

/// The end of the sync only speaks up if siggy is offline and nothing else
/// is on screen: what failed during the sync stays (#916, #918).
#[rstest]
#[case::failure(true, "Reaction not sent: no", "Reaction not sent: no")]
#[case::failure_offline(false, "Reaction not sent: no", "Reaction not sent: no")]
#[case::connected(true, "connected | Alice", "connected | Alice")]
#[case::offline(false, "connected | Alice", "disconnected")]
#[case::never_connected(false, "connecting...", "disconnected")]
#[case::offline_and_silent(false, "", "disconnected")]
fn end_sync_replaces_no_notice(
    mut app: App,
    #[case] connected: bool,
    #[case] before: &str,
    #[case] after: &str,
) {
    app.sync.active = true;
    app.connected = connected;
    app.status_message = before.to_string();
    app.end_sync();
    assert_eq!(app.status_message, after);
}

#[rstest]
fn end_sync_no_bell_when_no_suppressed(mut app: App) {
    app.sync.active = true;
    app.sync.message_count = 5;
    app.end_sync();
    assert!(!app.sync.active);
    assert!(!app.notifications.pending_bell);
}

// U3 (#640): the boundary event must end the sync window exactly as the old
// direct end_sync() call did: digest bell fires once, suppressed counts clear.
#[rstest]
fn sync_complete_event_ends_sync_window(mut app: App) {
    app.sync.active = true;
    app.sync.message_count = 50;
    app.scroll.offset = 30;
    app.sync
        .suppressed_notifications
        .insert("+1".to_string(), 10);
    app.handle_signal_event(SignalEvent::SyncComplete);
    assert!(!app.sync.active);
    assert_eq!(app.scroll.offset, 0);
    assert!(app.notifications.pending_bell);
    assert!(app.sync.suppressed_notifications.is_empty());

    // A second SyncComplete after the window closed is a no-op: the bell
    // must not re-arm and state stays quiescent.
    app.notifications.pending_bell = false;
    app.handle_signal_event(SignalEvent::SyncComplete);
    assert!(!app.sync.active);
    assert!(!app.notifications.pending_bell);
}

// --- SignalEvent dispatch coverage (closes #418) ---
//
// Each test fires one previously-uncovered SignalEvent variant through
// App::handle_signal_event and asserts the expected observable mutation.
// A future regression that turns any variant into a silent no-op will
// fail the test for that variant.

/// Seed a 1:1 conversation with one incoming message at the given timestamp.
/// Returns the conversation id (== source phone for 1:1).
fn seed_conv_with_msg(app: &mut App, source: &str, body: &str, ts_ms: i64) -> String {
    let mut m = make_msg_with_ts(source, Some(body), None, false, ts_ms);
    m.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));
    source.to_string()
}

#[rstest]
fn edit_received_updates_body_and_marks_edited(mut app: App) {
    let ts = 1_700_000_000_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "first", ts);

    app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: conv_id.clone(),
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        target_timestamp: ts,
        new_body: "edited body".to_string(),
        mentions: vec![],
        text_styles: vec![],
        new_timestamp: ts + 1,
        is_outgoing: false,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    assert_eq!(conv.messages[idx].body, "edited body");
    assert!(conv.messages[idx].is_edited);
}

#[rstest]
fn remote_delete_received_clears_body_and_reactions(mut app: App) {
    let ts = 1_700_000_001_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "first", ts);

    // Add a reaction so we can verify clearing.
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: conv_id.clone(),
        emoji: "👍".to_string(),
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        target_author: "+1".to_string(),
        target_timestamp: ts,
        is_remove: false,
    });

    app.handle_signal_event(SignalEvent::RemoteDeleteReceived {
        conv_id: conv_id.clone(),
        sender: "+1".to_string(),
        target_timestamp: ts,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    assert!(conv.messages[idx].is_deleted);
    assert_eq!(conv.messages[idx].body, "[deleted]");
    assert!(conv.messages[idx].reactions.is_empty());
}

// --- #482: only the original author may edit or remote-delete ---
//
// The Signal server does not enforce author-match on edit/delete
// envelopes; official clients verify client-side. Without the check,
// any conversation member can rewrite or delete someone else's
// message locally by targeting its (visible) timestamp.

#[rstest]
fn edit_from_non_author_is_rejected(mut app: App) {
    let ts = 1_700_000_000_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "original", ts);

    app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: conv_id.clone(),
        sender: "+2".to_string(), // not the author of the target
        sender_name: Some("Mallory".to_string()),
        target_timestamp: ts,
        new_body: "forged".to_string(),
        mentions: vec![],
        text_styles: vec![],
        new_timestamp: ts + 1,
        is_outgoing: false,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    assert_eq!(conv.messages[idx].body, "original");
    assert!(!conv.messages[idx].is_edited);
}

#[rstest]
fn remote_delete_from_non_author_is_rejected(mut app: App) {
    let ts = 1_700_000_000_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "original", ts);

    app.handle_signal_event(SignalEvent::RemoteDeleteReceived {
        conv_id: conv_id.clone(),
        sender: "+2".to_string(),
        target_timestamp: ts,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    assert!(!conv.messages[idx].is_deleted);
    assert_eq!(conv.messages[idx].body, "original");
}

#[rstest]
fn edit_targeting_outgoing_message_from_contact_is_rejected(mut app: App) {
    // A contact crafts an editMessage whose targetSentTimestamp matches
    // one of OUR outgoing messages (timestamps are visible to them).
    let ts = 1_700_000_000_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "their msg", ts - 10);
    if let Some(conv) = app.store.conversations.get_mut(&conv_id) {
        let mut mine = conv.messages[0].clone();
        mine.sender = "you".to_string();
        mine.sender_id = String::new();
        mine.status = Some(MessageStatus::Sent);
        mine.timestamp_ms = ts;
        mine.body = "my message".to_string();
        conv.messages.push(mine);
    }

    app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: conv_id.clone(),
        sender: "+1".to_string(), // the contact, NOT this account
        sender_name: Some("Alice".to_string()),
        target_timestamp: ts,
        new_body: "you said this, honest".to_string(),
        mentions: vec![],
        text_styles: vec![],
        new_timestamp: ts + 1,
        is_outgoing: false,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    assert_eq!(conv.messages[idx].body, "my message");
    assert!(!conv.messages[idx].is_edited);
}

#[rstest]
fn own_sync_edit_of_outgoing_message_applies(mut app: App) {
    // Editing your own message from another device: sync envelope whose
    // sender is this account. Must still apply.
    let ts = 1_700_000_000_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "their msg", ts - 10);
    if let Some(conv) = app.store.conversations.get_mut(&conv_id) {
        let mut mine = conv.messages[0].clone();
        mine.sender = "you".to_string();
        mine.sender_id = String::new();
        mine.status = Some(MessageStatus::Sent);
        mine.timestamp_ms = ts;
        mine.body = "my message".to_string();
        conv.messages.push(mine);
    }

    app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: conv_id.clone(),
        sender: app.account.clone(),
        sender_name: None,
        target_timestamp: ts,
        new_body: "my message, fixed".to_string(),
        mentions: vec![],
        text_styles: vec![],
        new_timestamp: ts + 1,
        is_outgoing: true,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    assert_eq!(conv.messages[idx].body, "my message, fixed");
    assert!(conv.messages[idx].is_edited);
}

// --- #862: the author check matches ids, never display names ---
//
// Display names are user-chosen and not unique: a group member named like
// the author must not be able to edit or delete the author's message.

const GROUP_862: &str = "group862";
const AUTHOR_862: &str = "+15550000001";
const IMPOSTOR_862: &str = "+15550000002";
const AUTHOR_UUID_862: &str = "aaaaaaaa-bbbb-4ccc-8ddd-000000000001";

/// Two contacts who share the display name "Alice"; the first posts
/// "original" in a group at `ts`.
fn seed_same_name_group(app: &mut App, ts: i64) {
    app.handle_signal_event(SignalEvent::ContactList(vec![
        Contact {
            number: Some(AUTHOR_862.to_string()),
            name: Some("Alice".to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
        Contact {
            number: Some(IMPOSTOR_862.to_string()),
            name: Some("Alice".to_string()),
            uuid: None,
            username: None,
            expiration_timer: None,
        },
    ]));
    let mut m = make_msg_with_ts(AUTHOR_862, Some("original"), Some(GROUP_862), false, ts);
    m.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

fn edit_862(app: &mut App, conv_id: &str, sender: &str, ts: i64, body: &str) {
    app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: conv_id.to_string(),
        sender: sender.to_string(),
        sender_name: Some("Alice".to_string()),
        target_timestamp: ts,
        new_body: body.to_string(),
        mentions: vec![],
        text_styles: vec![],
        new_timestamp: ts + 1,
        is_outgoing: false,
    });
}

fn delete_862(app: &mut App, conv_id: &str, sender: &str, ts: i64) {
    app.handle_signal_event(SignalEvent::RemoteDeleteReceived {
        conv_id: conv_id.to_string(),
        sender: sender.to_string(),
        target_timestamp: ts,
    });
}

/// The in-memory message at `ts` in `conv_id`.
fn msg_862<'a>(app: &'a App, conv_id: &str, ts: i64) -> &'a DisplayMessage {
    let conv = &app.store.conversations[conv_id];
    &conv.messages[conv.find_msg_idx(ts).expect("message present")]
}

/// The stored body of the message at `ts` in `conv_id`.
fn db_body_862(app: &App, conv_id: &str, ts: i64) -> String {
    app.db
        .load_messages_page(conv_id, 50, 0)
        .unwrap()
        .into_iter()
        .find(|m| m.timestamp_ms == ts)
        .expect("row present")
        .body
}

#[rstest]
fn same_name_impostor_edit_is_rejected(mut app: App) {
    let ts = 1_700_000_000_000;
    seed_same_name_group(&mut app, ts);

    edit_862(&mut app, GROUP_862, IMPOSTOR_862, ts, "forged");

    let m = msg_862(&app, GROUP_862, ts);
    assert_eq!(m.body, "original");
    assert!(!m.is_edited);
    assert_eq!(db_body_862(&app, GROUP_862, ts), "original");
}

#[rstest]
fn same_name_impostor_remote_delete_is_rejected(mut app: App) {
    let ts = 1_700_000_000_000;
    seed_same_name_group(&mut app, ts);

    delete_862(&mut app, GROUP_862, IMPOSTOR_862, ts);

    let m = msg_862(&app, GROUP_862, ts);
    assert!(!m.is_deleted);
    assert_eq!(m.body, "original");
    assert_eq!(db_body_862(&app, GROUP_862, ts), "original");
}

#[rstest]
fn real_author_edit_and_delete_apply_beside_same_name_contact(mut app: App) {
    let ts = 1_700_000_000_000;
    seed_same_name_group(&mut app, ts);
    let mut later = make_msg_with_ts(AUTHOR_862, Some("second"), Some(GROUP_862), false, ts + 10);
    later.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(later));

    edit_862(&mut app, GROUP_862, AUTHOR_862, ts, "fixed");
    delete_862(&mut app, GROUP_862, AUTHOR_862, ts + 10);

    let edited = msg_862(&app, GROUP_862, ts);
    assert_eq!(edited.body, "fixed");
    assert!(edited.is_edited);
    assert!(msg_862(&app, GROUP_862, ts + 10).is_deleted);
}

#[rstest]
fn author_keyed_by_uuid_then_number_may_mutate_after_rekey(mut app: App) {
    // Both engines key a peer by E.164 once the number is known, else by
    // ACI uuid. A 1:1 message that arrives before contact sync is stored
    // with sender_id = uuid; the sync re-keys the conversation to the
    // number but leaves sender_id alone, and later edits arrive keyed by
    // the number. The contact list's number<->uuid pairing proves it's
    // the same account.
    let ts = 1_700_000_000_000;
    let mut m = make_msg_with_ts(AUTHOR_UUID_862, Some("original"), None, false, ts);
    m.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));
    let mut m = make_msg_with_ts(AUTHOR_UUID_862, Some("second"), None, false, ts + 10);
    m.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(AUTHOR_862.to_string()),
        name: Some("Alice".to_string()),
        uuid: Some(AUTHOR_UUID_862.to_string()),
        username: None,
        expiration_timer: None,
    }]));
    assert_eq!(msg_862(&app, AUTHOR_862, ts).sender_id, AUTHOR_UUID_862);

    edit_862(&mut app, AUTHOR_862, AUTHOR_862, ts, "fixed");
    delete_862(&mut app, AUTHOR_862, AUTHOR_862, ts + 10);

    let edited = msg_862(&app, AUTHOR_862, ts);
    assert_eq!(edited.body, "fixed");
    assert!(edited.is_edited);
    assert!(msg_862(&app, AUTHOR_862, ts + 10).is_deleted);
}

#[rstest]
fn author_keyed_by_number_then_uuid_may_mutate(mut app: App) {
    // The reverse: a message stored under the number, a later event keyed
    // by the uuid (signal-cli without sourceNumber, native without the
    // number in its store).
    let ts = 1_700_000_000_000;
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(AUTHOR_862.to_string()),
        name: Some("Alice".to_string()),
        uuid: Some(AUTHOR_UUID_862.to_string()),
        username: None,
        expiration_timer: None,
    }]));
    let mut m = make_msg_with_ts(AUTHOR_862, Some("original"), Some(GROUP_862), false, ts);
    m.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));

    edit_862(&mut app, GROUP_862, AUTHOR_UUID_862, ts, "fixed");

    let edited = msg_862(&app, GROUP_862, ts);
    assert_eq!(edited.body, "fixed");
    assert!(edited.is_edited);
}

#[rstest]
fn uuid_of_another_contact_may_not_mutate(mut app: App) {
    // The number<->uuid pairing only bridges one account's two ids: the
    // impostor's own uuid doesn't match the author's number.
    let ts = 1_700_000_000_000;
    seed_same_name_group(&mut app, ts);
    let impostor_uuid = "aaaaaaaa-bbbb-4ccc-8ddd-000000000002";
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(IMPOSTOR_862.to_string()),
        name: Some("Alice".to_string()),
        uuid: Some(impostor_uuid.to_string()),
        username: None,
        expiration_timer: None,
    }]));

    edit_862(&mut app, GROUP_862, impostor_uuid, ts, "forged");

    assert_eq!(msg_862(&app, GROUP_862, ts).body, "original");
}

#[rstest]
fn legacy_row_without_sender_id_keeps_display_name_match(mut app: App) {
    // Rows written before the sender_id column (schema v6), and demo data,
    // carry only the display name: the old name match still applies.
    let ts = 1_700_000_000_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "original", ts);
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    app.store.conversations.get_mut(&conv_id).unwrap().messages[0]
        .sender_id
        .clear();

    edit_862(&mut app, &conv_id, "+1", ts, "fixed");

    let m = msg_862(&app, &conv_id, ts);
    assert_eq!(m.body, "fixed");
    assert!(m.is_edited);
}

/// Store an incoming group row at `ts` straight into the DB, with no
/// in-memory copy: a message outside the loaded page.
fn insert_db_only_862(app: &App, ts: i64, sender_id: &str) {
    app.db
        .upsert_conversation(GROUP_862, "Group", true)
        .unwrap();
    app.db
        .insert_message_full(
            GROUP_862,
            "Alice",
            "2023-11-14T22:13:20+00:00",
            "original",
            false,
            None,
            ts,
            sender_id,
            None,
            None,
            None,
            0,
            0,
            0,
            &[],
            false,
        )
        .unwrap();
}

#[rstest]
fn db_only_message_rejects_same_name_impostor(mut app: App) {
    let ts = 1_700_000_000_000;
    app.store
        .contact_names
        .insert(IMPOSTOR_862.to_string(), "Alice".to_string());
    insert_db_only_862(&app, ts, AUTHOR_862);
    assert!(!app.store.conversations.contains_key(GROUP_862));

    edit_862(&mut app, GROUP_862, IMPOSTOR_862, ts, "forged");
    assert_eq!(db_body_862(&app, GROUP_862, ts), "original");
    delete_862(&mut app, GROUP_862, IMPOSTOR_862, ts);
    assert_eq!(db_body_862(&app, GROUP_862, ts), "original");

    // The real author still can.
    edit_862(&mut app, GROUP_862, AUTHOR_862, ts, "fixed");
    assert_eq!(db_body_862(&app, GROUP_862, ts), "fixed");
}

#[rstest]
fn db_only_legacy_row_keeps_display_name_match(mut app: App) {
    let ts = 1_700_000_000_000;
    app.store
        .contact_names
        .insert(AUTHOR_862.to_string(), "Alice".to_string());
    insert_db_only_862(&app, ts, "");

    edit_862(&mut app, GROUP_862, AUTHOR_862, ts, "fixed");
    assert_eq!(db_body_862(&app, GROUP_862, ts), "fixed");
}

/// #906: a legacy row changes only for the one person who has its name.
#[rstest]
#[case::another_contact(true)]
#[case::a_profile_name(false)]
fn legacy_group_row_rejects_a_second_person_with_its_name(mut app: App, #[case] is_contact: bool) {
    let ts = 1_700_000_000_000;
    let names = &mut app.store.contact_names;
    names.insert(AUTHOR_862.to_string(), "Alice".to_string());
    insert_db_only_862(&app, ts, "");
    app.store
        .get_or_create_conversation(GROUP_862, "Group", true, &app.db);
    let names = if is_contact {
        &mut app.store.contact_names
    } else {
        &mut app.store.profile_names
    };
    names.insert(IMPOSTOR_862.to_string(), "Alice".to_string());

    edit_862(&mut app, GROUP_862, IMPOSTOR_862, ts, "forged");
    delete_862(&mut app, GROUP_862, IMPOSTOR_862, ts);
    assert_eq!(db_body_862(&app, GROUP_862, ts), "original");
}

#[rstest]
fn pin_received_sets_pinned_and_inserts_system_message(mut app: App) {
    let ts = 1_700_000_002_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "first", ts);
    let before = app.store.conversations[&conv_id].messages.len();

    app.handle_signal_event(SignalEvent::PinReceived {
        conv_id: conv_id.clone(),
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        target_author: "+1".to_string(),
        target_timestamp: ts,
        duration_seconds: -1,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    assert!(conv.messages[idx].is_pinned);
    assert_eq!(conv.messages.len(), before + 1, "system message inserted");
    let last = conv.messages.last().unwrap();
    assert!(last.is_system);
    assert!(last.body.contains("pinned"));
}

/// #932: a pin ends by siggy's own clock. Nobody sends an unpin.
#[rstest]
#[case::for_an_hour(3600, false)]
#[case::for_good(-1, true)]
#[case::without_an_end(0, true)]
fn a_timed_pin_ends(#[case] duration_seconds: i64, #[case] stays: bool) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_002_000;
    seed_conv_with_msg(&mut app, "+1", "first", ts);
    app.handle_signal_event(SignalEvent::PinReceived {
        conv_id: "+1".to_string(),
        sender: "+1".to_string(),
        sender_name: None,
        target_author: "+1".to_string(),
        target_timestamp: ts,
        duration_seconds,
    });
    let now_ms = Utc::now().timestamp_millis();
    app.sweep_expired_pins(now_ms + 3_590_000);
    assert!(msg_852(&app, "+1", ts).is_pinned);
    app.sweep_expired_pins(now_ms + 3_610_000);
    assert_eq!(msg_852(&app, "+1", ts).is_pinned, stays);
    let stored = reload_messages(&db_path, "+1");
    let stored = stored.iter().find(|m| m.timestamp_ms == ts).unwrap();
    assert_eq!(stored.is_pinned, stays);
}

#[test]
fn a_pin_that_ran_out_while_siggy_was_closed_is_gone() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_002_000;
    seed_conv_with_msg(&mut app, "+1", "first", ts);
    let alice = RowAuthor::Ids(vec!["+1".to_string()]);
    let change = PinChange::Pin { until_ms: Some(1) };
    app.db.set_message_pinned("+1", ts, &alice, change).unwrap();
    assert!(!msg_852(&restart_852(&db_path), "+1", ts).is_pinned);
}

/// #872: two members' messages in one millisecond.
#[test]
fn a_pin_changes_only_its_authors_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    same_ms_pair_866(&mut app, ts);
    let pinned = |app: &App| {
        let rows = app.store.conversations[GROUP_866].messages.iter();
        let live: Vec<_> = rows
            .filter(|m| m.is_pinned)
            .map(|m| m.body.clone())
            .collect();
        let rows = reload_messages(&db_path, GROUP_866).into_iter();
        let stored: Vec<_> = rows.filter(|m| m.is_pinned).map(|m| m.body).collect();
        assert_eq!(live, stored);
        live
    };
    app.handle_signal_event(SignalEvent::PinReceived {
        conv_id: GROUP_866.to_string(),
        sender: BOB_866.to_string(),
        sender_name: None,
        target_author: ALICE_866.to_string(),
        target_timestamp: ts,
        duration_seconds: -1,
    });
    assert_eq!(pinned(&app), ["from alice"]);
    for (author, left) in [(BOB_866, 1), (ALICE_866, 0)] {
        app.handle_signal_event(SignalEvent::UnpinReceived {
            conv_id: GROUP_866.to_string(),
            sender: BOB_866.to_string(),
            sender_name: None,
            target_author: author.to_string(),
            target_timestamp: ts,
        });
        assert_eq!(pinned(&app).len(), left);
    }
}

/// A message stored under a uuid, pinned by a number siggy can't match to it.
#[rstest]
fn a_pin_finds_the_only_message_at_its_time(mut app: App) {
    let ts = 1_700_000_000_000;
    group_text_866(&mut app, CAROL_UUID_866, ts, "from carol");
    app.handle_signal_event(SignalEvent::PinReceived {
        conv_id: GROUP_866.to_string(),
        sender: BOB_866.to_string(),
        sender_name: None,
        target_author: ALICE_866.to_string(),
        target_timestamp: ts,
        duration_seconds: -1,
    });
    assert!(msg_852(&app, GROUP_866, ts).is_pinned);
}

/// #872: also if the text starts like an attachment, and never on the
/// attachment or on another member's message.
#[test]
fn a_link_preview_belongs_to_the_text_of_its_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let text = "[news] https://example.com";
    let mut message = make_msg_with_ts(ALICE_866, Some(text), Some(GROUP_866), false, ts);
    message.attachments = vec![image_866("a.png")];
    message.previews = vec![pending_preview("https://example.com")];
    group_text_866(&mut app, BOB_866, ts, "from bob");
    app.handle_signal_event(SignalEvent::MessageReceived(message));
    let with_preview = |rows: &[DisplayMessage]| -> Vec<String> {
        let rows = rows.iter().filter(|m| m.preview.is_some());
        rows.map(|m| m.body.clone()).collect()
    };
    let live = &app.store.conversations[GROUP_866].messages;
    assert_eq!(with_preview(live), [text]);
    assert_eq!(with_preview(&reload_messages(&db_path, GROUP_866)), [text]);
}

/// An unpin that fails brings the pin back with its end.
#[test]
fn a_pin_that_comes_back_keeps_its_end() {
    let db = Database::open_in_memory().unwrap();
    let alice = RowAuthor::Ids(vec!["+1".to_string()]);
    db.upsert_conversation("+1", "Alice", false).unwrap();
    db.insert_message_full(
        "+1",
        "Alice",
        "2025-01-01T00:00:00Z",
        "hi",
        false,
        None,
        1000,
        "+1",
        None,
        None,
        None,
        0,
        0,
        0,
        &[],
        false,
    )
    .unwrap();
    let until_ms = Some(5000);
    for change in [
        PinChange::Pin { until_ms },
        PinChange::Unpin,
        PinChange::PinAgain,
    ] {
        db.set_message_pinned("+1", 1000, &alice, change).unwrap();
        assert!(db.end_expired_pins(4999).unwrap().is_empty());
    }
    let ended = db.end_expired_pins(5000).unwrap();
    assert_eq!(ended, [("+1".to_string(), 1000, alice)]);
    assert!(db.end_expired_pins(5000).unwrap().is_empty());
}

#[rstest]
fn unpin_received_clears_pinned(mut app: App) {
    let ts = 1_700_000_003_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "first", ts);

    app.handle_signal_event(SignalEvent::PinReceived {
        conv_id: conv_id.clone(),
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        target_author: "+1".to_string(),
        target_timestamp: ts,
        duration_seconds: -1,
    });
    assert!(
        app.store.conversations[&conv_id]
            .find_msg_idx(ts)
            .map(|i| app.store.conversations[&conv_id].messages[i].is_pinned)
            .unwrap_or(false)
    );

    app.handle_signal_event(SignalEvent::UnpinReceived {
        conv_id: conv_id.clone(),
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        target_author: "+1".to_string(),
        target_timestamp: ts,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    assert!(!conv.messages[idx].is_pinned);
    let last = conv.messages.last().unwrap();
    assert!(last.is_system);
    assert!(last.body.contains("unpinned"));
}

fn sample_poll() -> PollData {
    PollData {
        question: "tabs or spaces?".to_string(),
        options: vec![
            PollOption {
                id: 0,
                text: "tabs".to_string(),
            },
            PollOption {
                id: 1,
                text: "spaces".to_string(),
            },
        ],
        allow_multiple: false,
        closed: false,
    }
}

/// `source`'s [`sample_poll`] at `ts`, received. Returns the conversation.
fn seed_poll(app: &mut App, source: &str, ts: i64) -> String {
    let poll_data = sample_poll();
    let body = poll_data.message_body();
    app.handle_signal_event(SignalEvent::PollCreated {
        message: make_msg_with_ts(source, Some(&body), None, false, ts),
        poll_data,
    });
    source.to_string()
}

#[rstest]
fn poll_vote_received_upserts_vote(mut app: App) {
    let ts = 1_700_000_012_000;
    let conv_id = seed_poll(&mut app, "+1", ts);

    app.handle_signal_event(SignalEvent::PollVoteReceived {
        conv_id: conv_id.clone(),
        target_timestamp: ts,
        voter: "+2".to_string(),
        voter_name: Some("Bob".to_string()),
        option_indexes: vec![0],
        vote_count: 1,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    let votes = &conv.messages[idx].poll_votes;
    assert_eq!(votes.len(), 1);
    assert_eq!(votes[0].voter, "+2");
    assert_eq!(votes[0].option_indexes, vec![0]);

    // Upsert: same voter, different option, should replace not duplicate.
    app.handle_signal_event(SignalEvent::PollVoteReceived {
        conv_id: conv_id.clone(),
        target_timestamp: ts,
        voter: "+2".to_string(),
        voter_name: Some("Bob".to_string()),
        option_indexes: vec![1],
        vote_count: 2,
    });
    let conv = &app.store.conversations[&conv_id];
    let votes = &conv.messages[conv.find_msg_idx(ts).unwrap()].poll_votes;
    assert_eq!(votes.len(), 1, "vote upserted, not duplicated");
    assert_eq!(votes[0].option_indexes, vec![1]);
}

#[rstest]
fn poll_terminated_marks_closed(mut app: App) {
    let ts = 1_700_000_013_000;
    let conv_id = seed_poll(&mut app, "+1", ts);

    app.handle_signal_event(SignalEvent::PollTerminated {
        conv_id: conv_id.clone(),
        sender: "+1".to_string(),
        target_timestamp: ts,
    });

    let conv = &app.store.conversations[&conv_id];
    let idx = conv.find_msg_idx(ts).expect("message present");
    let poll = conv.messages[idx]
        .poll_data
        .as_ref()
        .expect("poll attached");
    assert!(poll.closed);
}

#[rstest]
fn identity_list_populates_trust_map(mut app: App) {
    app.handle_signal_event(SignalEvent::IdentityList(vec![
        IdentityInfo {
            number: Some("+1".to_string()),
            uuid: None,
            fingerprint: "fp1".to_string(),
            safety_number: "sn1".to_string(),
            trust_level: TrustLevel::TrustedVerified,
            added_timestamp: 0,
            held: false,
        },
        IdentityInfo {
            number: Some("+2".to_string()),
            uuid: None,
            fingerprint: "fp2".to_string(),
            safety_number: "sn2".to_string(),
            trust_level: TrustLevel::Untrusted,
            added_timestamp: 0,
            held: false,
        },
    ]));

    assert_eq!(
        app.identity_trust.get("+1").copied(),
        Some(TrustLevel::TrustedVerified)
    );
    assert_eq!(
        app.identity_trust.get("+2").copied(),
        Some(TrustLevel::Untrusted)
    );
}

#[rstest]
fn expiration_timer_changed_updates_conv_and_inserts_system_message(mut app: App) {
    let ts = 1_700_000_020_000;
    let conv_id = seed_conv_with_msg(&mut app, "+1", "first", ts);
    let before = app.store.conversations[&conv_id].messages.len();

    let later = chrono::DateTime::from_timestamp_millis(ts + 1000).unwrap();
    app.handle_signal_event(SignalEvent::ExpirationTimerChanged {
        conv_id: conv_id.clone(),
        is_group: false,
        is_outgoing: false,
        seconds: 300,
        body: "Alice set the timer to 5 minutes".to_string(),
        timestamp: later,
        timestamp_ms: ts + 1000,
    });

    let conv = &app.store.conversations[&conv_id];
    assert_eq!(conv.expiration_timer, 300);
    assert_eq!(conv.messages.len(), before + 1, "system message inserted");
    let last = conv.messages.last().unwrap();
    assert!(last.is_system);
    assert!(last.body.contains("5 minutes"));
}

/// The conversation's timer as the DB has it (what a restart would load).
fn db_expiration_timer(app: &App, conv_id: &str) -> Option<i64> {
    app.db
        .load_conversations(0)
        .unwrap()
        .into_iter()
        .find(|c| c.id == conv_id)
        .map(|c| c.expiration_timer)
}

/// A group with a 5-minute timer already running, active in the composer.
fn group_with_timer(app: &mut App) {
    app.store
        .get_or_create_conversation("g1", "Family", true, &app.db);
    app.store
        .conversations
        .get_mut("g1")
        .unwrap()
        .expiration_timer = 300;
    app.db.update_expiration_timer("g1", 300).unwrap();
    app.active_conversation = Some("g1".to_string());
}

/// For an engine that can't change a group's timer. The gate answers BEFORE
/// the local write, so the timer never claims something that did not happen.
#[rstest]
fn group_disappearing_timer_is_gated_without_group_admin(mut app: App) {
    group_with_timer(&mut app);
    app.group_menu.unsupported = vec![GroupOp::Timer];

    app.input.buffer = "/disappearing 1h".to_string();
    let req = app.handle_input();

    assert!(req.is_none(), "no wire request");
    assert_eq!(
        app.status_message,
        "group disappearing timer: not supported by the native engine yet (#999)"
    );
    assert_eq!(app.store.conversations["g1"].expiration_timer, 300);
    assert_eq!(db_expiration_timer(&app, "g1"), Some(300), "DB untouched");
}

/// signal-cli (group admin supported): the request goes out, and the timer
/// here waits for it to work (#916).
#[rstest]
fn group_disappearing_timer_with_group_admin_waits_for_the_answer(mut app: App) {
    group_with_timer(&mut app);
    app.group_menu.unsupported.clear();

    app.input.buffer = "/disappearing 1h".to_string();
    let req = app.handle_input();

    assert!(
        matches!(
            req,
            Some(SendRequest::UpdateExpiration { ref conv_id, is_group: true, seconds: 3600 })
                if conv_id == "g1"
        ),
        "group timer request goes out as before"
    );
    assert_eq!(app.store.conversations["g1"].expiration_timer, 300);
    assert_eq!(db_expiration_timer(&app, "g1"), Some(300));
}

/// The gate is group-only: a 1:1 timer on the native engine still goes out.
#[rstest]
fn one_to_one_disappearing_timer_is_not_gated(mut app: App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.active_conversation = Some("+1".to_string());
    app.group_menu.unsupported = vec![GroupOp::Timer];

    app.input.buffer = "/disappearing off".to_string();
    let req = app.handle_input();

    assert!(
        matches!(
            req,
            Some(SendRequest::UpdateExpiration { ref conv_id, is_group: false, seconds: 0 })
                if conv_id == "+1"
        ),
        "1:1 timer request goes out"
    );
    assert_eq!(db_expiration_timer(&app, "+1"), Some(0));
}

#[rstest]
fn receipt_viewed_upgrades_outgoing_status(mut app: App) {
    let ts = 1_700_000_030_000;
    // Outgoing message: handle_receipt only upgrades messages from "you".
    let mut m = make_msg_with_ts("+10000000000", Some("hi"), None, true, ts);
    m.destination = Some("+1".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));

    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: "+1".to_string(),
        receipt_type: ReceiptKind::Viewed,
        timestamps: vec![ts],
    });

    let conv = &app.store.conversations["+1"];
    let idx = conv.find_msg_idx(ts).expect("outgoing message present");
    assert_eq!(conv.messages[idx].status, Some(MessageStatus::Viewed));
}

#[rstest]
fn receipt_falls_back_to_group_scan_when_sender_is_not_conv_id(mut app: App) {
    let ts = 1_700_000_031_000;
    // Outgoing message keyed to a group, sent by us. The receipt arrives
    // from a member's phone (+2), which is NOT the conv key (the group id).
    // handle_receipt's 1:1 lookup misses, so the group-scan fallback must
    // find the message by timestamp across all conversations.
    let mut m = make_msg_with_ts("+10000000000", Some("hey"), Some("group_a"), true, ts);
    m.destination = Some("group_a".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));

    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: "+2".to_string(),
        receipt_type: ReceiptKind::Read,
        timestamps: vec![ts],
    });

    let conv = &app.store.conversations["group_a"];
    let idx = conv.find_msg_idx(ts).expect("group message present");
    assert_eq!(conv.messages[idx].status, Some(MessageStatus::Read));
}

#[rstest]
fn wire_quote_attached_to_body_row_not_attachment_row(mut app: App) {
    // Regression for #423: a message with a body + image attachment + quote
    // should persist the wire-quote on the body row only. The attachment
    // row's quote_author / quote_body / quote_ts_ms columns must be NULL
    // so a reload from DB doesn't render a duplicate quote on the
    // attachment message.
    let ts = 1_700_000_040_000;
    let quote_ts = ts - 1000;
    let mut m = make_msg_with_ts("+1", Some("see this"), None, false, ts);
    m.source_name = Some("Alice".to_string());
    m.quote = Some((quote_ts, "+2".to_string(), "original".to_string()));
    m.attachments = vec![Attachment {
        id: "att1".to_string(),
        content_type: "image/png".to_string(),
        filename: Some("pic.png".to_string()),
        local_path: None,
        created_by_siggy: false,
        missing: None,
    }];
    app.handle_signal_event(SignalEvent::MessageReceived(m));

    // Read what was persisted. load_messages_page reconstructs the quote
    // field from the quote_* DB columns, so it accurately reflects what
    // we wrote.
    let rows = app
        .db
        .load_messages_page("+1", 100, 0)
        .expect("DB query succeeds");
    assert_eq!(rows.len(), 2, "body + one attachment row");

    // Body row carries the wire-quote.
    let body_row = rows
        .iter()
        .find(|r| !r.body.starts_with('['))
        .expect("body row present");
    let q = body_row.quote.as_ref().expect("body row has quote");
    assert_eq!(q.body, "original");
    assert_eq!(q.timestamp_ms, quote_ts);

    // Attachment row does NOT carry the wire-quote.
    let attachment_row = rows
        .iter()
        .find(|r| r.body.starts_with("[image:"))
        .expect("attachment row present");
    assert!(
        attachment_row.quote.is_none(),
        "attachment row should not carry wire-quote columns; got {:?}",
        attachment_row.quote
    );
}

#[rstest]
fn locked_session_suppresses_pending_bell(mut app: App) {
    // Lock the session by setting phase to LockEntry directly. We don't
    // need a real hash for this test -- we're verifying the side-effect
    // gate, not the unlock flow.
    app.lock.phase = crate::domain::LockPhase::LockEntry;
    app.notifications.notify_direct = true;
    app.notifications.notify_group = true;

    // Now fire an inbound message in a non-active conversation. Normally
    // this would set pending_bell = true; with the lock gate it must not.
    let ts = 1_700_000_100_000;
    let mut m = make_msg_with_ts("+1", Some("hi"), None, false, ts);
    m.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));

    assert!(
        !app.notifications.pending_bell,
        "pending_bell should be false when locked"
    );
}

#[rstest]
fn lock_flow_set_then_unlock(mut app: App) {
    use crossterm::event::KeyCode;

    // No passphrase yet -- /lock should drop into SetPassphrase phase.
    app.lock_now();
    assert_eq!(app.lock.phase, crate::domain::LockPhase::SetPassphrase);

    // Set a passphrase via Enter.
    for c in "secret".chars() {
        app.handle_lock_key(KeyCode::Char(c));
    }
    app.handle_lock_key(KeyCode::Enter);
    assert_eq!(app.lock.phase, crate::domain::LockPhase::Unlocked);

    // Lock again -- hash now exists, should drop into LockEntry.
    app.lock_now();
    assert_eq!(app.lock.phase, crate::domain::LockPhase::LockEntry);

    // Wrong passphrase -- stays locked, sets error.
    for c in "wrong".chars() {
        app.handle_lock_key(KeyCode::Char(c));
    }
    app.handle_lock_key(KeyCode::Enter);
    assert_eq!(app.lock.phase, crate::domain::LockPhase::LockEntry);
    assert!(app.lock.error.is_some());

    // Correct passphrase -- unlocks.
    for c in "secret".chars() {
        app.handle_lock_key(KeyCode::Char(c));
    }
    app.handle_lock_key(KeyCode::Enter);
    assert_eq!(app.lock.phase, crate::domain::LockPhase::Unlocked);
    assert!(app.lock.error.is_none());
}

#[rstest]
fn bound_key_dispatches_command_action(mut app: App) {
    // #202: command actions (open overlays / toggle sidebar) are bindable. A key
    // bound to OpenSettings in Global mode must open the settings overlay.
    use crate::keybindings::{BindingMode, KeyAction, KeyCombo};
    let combo = KeyCombo {
        modifiers: KeyModifiers::CONTROL,
        code: KeyCode::Char('y'),
    };
    app.keybindings
        .rebind(BindingMode::Global, KeyAction::OpenSettings, combo);

    assert!(!app.is_overlay(OverlayKind::Settings));
    let consumed = app.handle_global_key(KeyModifiers::CONTROL, KeyCode::Char('y'));
    assert!(consumed, "bound command action must consume the key");
    assert!(app.is_overlay(OverlayKind::Settings));
}

#[rstest]
fn ctrl_c_warns_then_clears_then_quits(mut app: App) {
    app.input.buffer = "hello".to_string();
    app.input.cursor = 5;
    app.input.history_index = Some(0);
    app.input.history_draft = "hello".to_string();

    assert!(app.handle_global_key(KeyModifiers::CONTROL, KeyCode::Char('c')));
    assert_eq!(app.input.buffer, "hello");
    assert!(app.input.clear_confirm);
    assert!(!app.should_quit);
    assert!(app.status_message.contains("clear the draft"));

    assert!(app.handle_global_key(KeyModifiers::CONTROL, KeyCode::Char('c')));
    assert!(app.input.buffer.is_empty());
    assert_eq!(app.input.cursor, 0);
    assert!(app.input.history_index.is_none());
    assert!(app.input.history_draft.is_empty());
    assert!(!app.input.clear_confirm);
    assert!(!app.should_quit);
    assert_eq!(app.status_message, "Draft cleared");

    assert!(app.handle_global_key(KeyModifiers::CONTROL, KeyCode::Char('c')));
    assert!(app.should_quit);
}

#[rstest]
fn ctrl_c_warning_cancels_on_another_key(mut app: App) {
    app.input.buffer = "hello".to_string();
    app.handle_global_key(KeyModifiers::CONTROL, KeyCode::Char('c'));
    assert!(app.input.clear_confirm);

    app.handle_insert_key(KeyModifiers::NONE, KeyCode::Char('a'));
    assert!(!app.input.clear_confirm);
    assert_eq!(app.input.buffer, "ahello");

    app.handle_global_key(KeyModifiers::CONTROL, KeyCode::Char('c'));
    assert!(app.input.clear_confirm);
    assert!(!app.input.buffer.is_empty());
    assert!(!app.should_quit);
}

#[rstest]
fn ctrl_c_quits_when_composer_is_empty(mut app: App) {
    assert!(app.handle_global_key(KeyModifiers::CONTROL, KeyCode::Char('c')));
    assert!(app.should_quit);
}

#[rstest]
fn privacy_key_scrambles_display(mut app: App) {
    assert!(!app.lock.privacy_scrambled);
    let consumed = app.handle_global_key(KeyModifiers::NONE, KeyCode::F(12));
    assert!(consumed);
    assert!(app.lock.privacy_scrambled);
}

#[rstest]
#[case(KeyCode::Char('x'))]
#[case(KeyCode::Enter)]
#[case(KeyCode::F(12))]
fn privacy_reveal_consumes_key(mut app: App, #[case] key: KeyCode) {
    app.lock.privacy_scrambled = true;

    assert!(app.handle_global_key(KeyModifiers::NONE, key));
    assert!(!app.lock.privacy_scrambled);
}

#[rstest]
fn toggle_sidebar_action_flips_visibility(mut app: App) {
    use crate::keybindings::{BindingMode, KeyAction, KeyCombo};
    let combo = KeyCombo {
        modifiers: KeyModifiers::CONTROL,
        code: KeyCode::Char('b'),
    };
    app.keybindings
        .rebind(BindingMode::Global, KeyAction::ToggleSidebar, combo);
    let before = app.sidebar_visible;
    app.handle_global_key(KeyModifiers::CONTROL, KeyCode::Char('b'));
    assert_eq!(app.sidebar_visible, !before);
}

// --- U2 characterization: conversation-id format lock (KTD-6) ---
//
// Pins the KTD-6 boundary contract from
// docs/superpowers/plans/2026-07-07-native-backend-presage-plan.md: siggy.db
// keys conversations by E.164 / ACI uuid / base64 group id exactly as
// signal-cli renders them, with the selection rule E.164-when-known,
// else-uuid. Regression gate for the #640 boundary refactor; these tests
// MAY NOT be weakened to make a refactor pass.

#[rstest]
fn conversation_ids_key_db_rows_by_e164_uuid_and_base64(mut app: App) {
    // 1:1 with a known number: keyed by the E.164 string even though the
    // envelope also carried a uuid.
    let mut m = make_msg_with_ts("+15551234567", Some("hi"), None, false, 1_000);
    m.source_uuid = Some("abcdef12-3456-7890-abcd-ef1234567890".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));

    // 1:1 with phone-number privacy: the parser fell back to sourceUuid, so
    // the conversation keys by the lowercase-hyphenated ACI uuid.
    let m = make_msg_with_ts(
        "11111111-2222-3333-4444-555555555555",
        Some("hi"),
        None,
        false,
        2_000,
    );
    app.handle_signal_event(SignalEvent::MessageReceived(m));

    // Group: keyed by the base64 string with trailing "=" padding preserved
    // exactly as signal-cli renders it.
    let m = make_msg_with_ts(
        "+15551234567",
        Some("hi"),
        Some("dGVzdGdyb3VwaWQ="),
        false,
        3_000,
    );
    app.handle_signal_event(SignalEvent::MessageReceived(m));

    let mut ids: Vec<String> = app
        .db
        .load_conversations(10)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    ids.sort();
    assert_eq!(
        ids,
        vec![
            "+15551234567".to_string(),
            "11111111-2222-3333-4444-555555555555".to_string(),
            "dGVzdGdyb3VwaWQ=".to_string(),
        ],
        "DB conversation ids must be exactly the signal-cli formats (KTD-6)"
    );
    // The in-memory store keys on the same strings.
    for id in &ids {
        assert!(
            app.store.conversations.contains_key(id.as_str()),
            "store must key on {id}"
        );
    }
    assert!(app.store.conversations["dGVzdGdyb3VwaWQ="].is_group);
}

// --- U2 characterization: persisted-state assertions ---
//
// These assert state RELOADED FROM SQLITE through a fresh connection, not
// just in-memory state: the monotonic-status-guard incident showed that
// in-memory-only coverage hides DB bugs. Regression gate for the #640
// boundary refactor (docs/superpowers/plans/2026-07-07-native-backend-presage-plan.md,
// unit U2); do not weaken to make a refactor pass.

/// App backed by a file DB (unlike the in-memory `app()` fixture) so a test
/// can reopen the same file and assert what a fresh process would load.
/// Returns the app plus the DB path for reloading.
/// An edit of the message at `ts` in `conv_id`, set without the edit key:
/// it starts from no text, so every shortcode the composer holds converts.
fn edit_target(ts: i64, conv_id: &str) -> Option<crate::app::EditTarget> {
    Some(crate::app::EditTarget {
        timestamp_ms: ts,
        conv_id: conv_id.to_string(),
        original: String::new(),
    })
}

fn reply_target(ts: i64, conv_id: &str) -> Option<(String, String, MessageTarget)> {
    let target = MessageTarget {
        conv_id: conv_id.to_string(),
        author: RowAuthor::Ids(vec![conv_id.to_string()]),
        timestamp_ms: ts,
        row: 0,
        was_deleted: false,
    };
    Some((conv_id.to_string(), "hi".to_string(), target))
}

/// The (timestamp, conversation) an edit in progress targets.
fn edit_key(app: &App) -> Option<(i64, &str)> {
    app.editing_message
        .as_ref()
        .map(|e| (e.timestamp_ms, e.conv_id.as_str()))
}

fn app_with_file_db() -> (App, std::path::PathBuf) {
    let dir = crate::test_support::test_tempdir();
    let db_path = dir.join("siggy-test.db");
    let config_path = dir.join("config.toml");
    let db = Database::open(&db_path).expect("open file db");
    let mut app = App::new("+10000000000".to_string(), db, &config_path);
    app.set_connected();
    (app, db_path)
}

/// Reload a conversation's messages the way a restart would: through a
/// brand-new `Database::open` on the same file.
fn reload_messages(db_path: &std::path::Path, conv_id: &str) -> Vec<DisplayMessage> {
    let db = Database::open(db_path).expect("reopen file db");
    db.load_messages_page(conv_id, 50, 0).expect("load page")
}

// Pins: the #480 send-confirm rewrite persists. A message inserted with the
// local timestamp must, after SendTimestamp, reload with the server
// timestamp and status Sent.
#[test]
fn send_confirm_timestamp_rewrite_survives_reload() {
    let (mut app, db_path) = app_with_file_db();
    let conv_id = "+15551234567";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let local_ts = 1_700_000_000_000_i64;
    let server_ts = 1_700_000_000_450_i64;
    app.on_message_added(
        conv_id,
        outgoing_sending_msg(local_ts, "hello"),
        WireQuote::default(),
        0,
    );
    app.pending
        .sends
        .insert(SendToken::new("rpc-1"), (conv_id.to_string(), local_ts));

    app.handle_signal_event(SignalEvent::SendTimestamp {
        token: SendToken::new("rpc-1"),
        server_ts,
    });

    drop(app);
    let rows = reload_messages(&db_path, conv_id);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].timestamp_ms, server_ts,
        "DB row must carry the server timestamp after the rewrite"
    );
    assert_eq!(rows[0].status, Some(MessageStatus::Sent));
}

// Pins: the Sending -> Failed transition (which bypasses the monotonic
// status guard via mark_message_failed, #486) is persisted, not just
// applied in memory.
#[test]
fn send_failed_status_survives_reload() {
    let (mut app, db_path) = app_with_file_db();
    let conv_id = "+15551234567";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let local_ts = 1_700_000_000_000_i64;
    app.on_message_added(
        conv_id,
        outgoing_sending_msg(local_ts, "doomed"),
        WireQuote::default(),
        0,
    );
    app.pending
        .sends
        .insert(SendToken::new("rpc-1"), (conv_id.to_string(), local_ts));

    app.handle_signal_event(SignalEvent::SendFailed {
        token: SendToken::new("rpc-1"),
        why: Default::default(),
    });

    drop(app);
    let rows = reload_messages(&db_path, conv_id);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, Some(MessageStatus::Failed));
    assert_eq!(
        rows[0].timestamp_ms, local_ts,
        "a failed send keeps its local timestamp (no server rewrite happened)"
    );
}

// Pins: the receipt status ladder (Sent -> Delivered -> Read) is persisted
// step by step and survives reload.
#[test]
fn receipt_upgrades_persist_across_reload() {
    let (mut app, db_path) = app_with_file_db();
    let conv_id = "+15551234567";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let ts = 1_700_000_000_000_i64;
    let mut msg = outgoing_sending_msg(ts, "hello");
    msg.status = Some(MessageStatus::Sent);
    app.on_message_added(conv_id, msg, WireQuote::default(), 0);

    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: conv_id.to_string(),
        receipt_type: ReceiptKind::Delivery,
        timestamps: vec![ts],
    });
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: conv_id.to_string(),
        receipt_type: ReceiptKind::Read,
        timestamps: vec![ts],
    });

    drop(app);
    let rows = reload_messages(&db_path, conv_id);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, Some(MessageStatus::Read));
}

// Pins: an out-of-order receipt (Read first, Delivery second) must not
// downgrade the persisted status; the reloaded row stays Read.
#[test]
fn out_of_order_receipt_does_not_downgrade_after_reload() {
    let (mut app, db_path) = app_with_file_db();
    let conv_id = "+15551234567";
    app.store
        .get_or_create_conversation(conv_id, "Alice", false, &app.db);
    let ts = 1_700_000_000_000_i64;
    let mut msg = outgoing_sending_msg(ts, "hello");
    msg.status = Some(MessageStatus::Sent);
    app.on_message_added(conv_id, msg, WireQuote::default(), 0);

    // Read arrives before Delivery (receipts are not ordered on the wire).
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: conv_id.to_string(),
        receipt_type: ReceiptKind::Read,
        timestamps: vec![ts],
    });
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: conv_id.to_string(),
        receipt_type: ReceiptKind::Delivery,
        timestamps: vec![ts],
    });

    drop(app);
    let rows = reload_messages(&db_path, conv_id);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].status,
        Some(MessageStatus::Read),
        "late Delivery receipt must not downgrade the persisted Read status"
    );
}

// Pins: the persisted read marker (and therefore the unread count) survives
// reload, both through raw unread_count and through the real
// App::load_from_db startup path.
#[test]
fn read_marker_and_unread_count_survive_reload() {
    let (mut app, db_path) = app_with_file_db();
    let conv_id = "+15551234567";
    let mut m1 = make_msg_with_ts(conv_id, Some("one"), None, false, 1_000);
    m1.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m1));
    let m2 = make_msg_with_ts(conv_id, Some("two"), None, false, 2_000);
    app.handle_signal_event(SignalEvent::MessageReceived(m2));

    // Mark exactly the first message read, leaving the second unread.
    let first_rowid = app
        .db
        .max_rowid_up_to_timestamp(conv_id, 1_000)
        .unwrap()
        .expect("first row exists");
    app.db.save_read_marker(conv_id, first_rowid).unwrap();
    let config_path = db_path.parent().unwrap().join("config.toml");
    drop(app);

    let db = Database::open(&db_path).expect("reopen file db");
    assert_eq!(db.unread_count(conv_id).unwrap(), 1);

    // The production reload path agrees with the raw count.
    let mut fresh = App::new("+10000000000".to_string(), db, &config_path);
    fresh.load_from_db().unwrap();
    assert_eq!(fresh.store.conversations[conv_id].unread, 1);
    assert_eq!(fresh.store.conversations[conv_id].messages.len(), 2);
}

// --- #852: text styles survive a restart ---
//
// `style_ranges` are byte offsets into the stored (mention-resolved) body.
// Each test compares the live row with what a fresh App loads from the same
// file, through the production `load_from_db` path.

/// A fresh App over the same DB file, loaded the way startup loads it.
fn restart_852(db_path: &std::path::Path) -> App {
    let config_path = db_path.parent().unwrap().join("config.toml");
    let db = Database::open(db_path).expect("reopen file db");
    let mut fresh = App::new("+10000000000".to_string(), db, &config_path);
    fresh.load_from_db().unwrap();
    fresh
}

/// The in-memory message at `ts` in `conv_id`.
fn msg_852<'a>(app: &'a App, conv_id: &str, ts: i64) -> &'a DisplayMessage {
    let conv = &app.store.conversations[conv_id];
    &conv.messages[conv.find_msg_idx(ts).expect("message present")]
}

fn style(start: usize, length: usize, style: StyleType) -> TextStyle {
    TextStyle {
        start,
        length,
        style,
    }
}

/// Receive a styled 1:1 message from +1 ("Alice") at `ts`.
fn receive_styled_852(
    app: &mut App,
    ts: i64,
    body: &str,
    mentions: Vec<Mention>,
    styles: Vec<TextStyle>,
) {
    let mut m = make_msg_with_ts("+1", Some(body), None, false, ts);
    m.source_name = Some("Alice".to_string());
    m.mentions = mentions;
    m.text_styles = styles;
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

#[test]
fn styled_incoming_message_survives_reload() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_styled_852(
        &mut app,
        ts,
        "hello bold world",
        vec![],
        vec![
            style(6, 4, StyleType::Bold),
            style(11, 5, StyleType::Italic),
        ],
    );
    let live = msg_852(&app, "+1", ts).style_ranges.clone();
    assert_eq!(
        live,
        vec![(6, 10, StyleType::Bold), (11, 16, StyleType::Italic)]
    );
    drop(app);

    let fresh = restart_852(&db_path);
    assert_eq!(msg_852(&fresh, "+1", ts).style_ranges, live);
}

#[test]
fn styled_incoming_with_mention_survives_reload() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert("uuid-bob".to_string(), "Bob".to_string());
    let ts = 1_700_000_000_000;
    // "\u{FFFC} is bold" resolves to "@Bob is bold"; the style sits after
    // the mention, so its offset depends on the resolved name's length.
    receive_styled_852(
        &mut app,
        ts,
        "\u{FFFC} is bold",
        vec![Mention {
            start: 0,
            length: 1,
            uuid: "uuid-bob".to_string(),
        }],
        vec![style(5, 4, StyleType::Strikethrough)],
    );
    let live = msg_852(&app, "+1", ts).clone();
    assert_eq!(live.body, "@Bob is bold");
    assert_eq!(live.style_ranges, vec![(8, 12, StyleType::Strikethrough)]);
    drop(app);

    let mut fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, live.body);
    assert_eq!(reloaded.style_ranges, live.style_ranges);

    // The contact list arriving after startup resolves to the same name:
    // body and styles stay as they were.
    fresh.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+2".to_string()),
        name: Some("Bob".to_string()),
        uuid: Some("uuid-bob".to_string()),
        username: None,
        expiration_timer: None,
    }]));
    let after = msg_852(&fresh, "+1", ts);
    assert_eq!(after.body, "@Bob is bold");
    assert_eq!(after.style_ranges, live.style_ranges);
}

#[test]
fn styled_incoming_after_emoji_and_accent_survives_reload() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    // "café 😀 bold": é is 2 bytes / 1 UTF-16 unit, 😀 is 4 bytes / 2 units.
    // "bold" starts at UTF-16 offset 8, byte offset 11.
    receive_styled_852(
        &mut app,
        ts,
        "caf\u{e9} \u{1F600} bold",
        vec![],
        vec![style(8, 4, StyleType::Spoiler)],
    );
    let live = msg_852(&app, "+1", ts).style_ranges.clone();
    assert_eq!(live, vec![(11, 15, StyleType::Spoiler)]);
    drop(app);

    let fresh = restart_852(&db_path);
    assert_eq!(msg_852(&fresh, "+1", ts).style_ranges, live);
}

/// The message composed here at `ts` was sent, and the server kept its
/// timestamp. Only then can it be edited (#915).
fn sent_as_is(app: &mut App, conv_id: &str, ts: i64) {
    let token = SendToken::new("composed");
    let send = (conv_id.to_string(), ts);
    app.pending.sends.insert(token.clone(), send);
    app.handle_signal_event(SignalEvent::SendTimestamp {
        token,
        server_ts: ts,
    });
}

/// Send `text` from the composer in a fresh 1:1 with "+1"; returns the
/// message's timestamp.
fn compose_852(app: &mut App, text: &str) -> i64 {
    if !app.store.conversations.contains_key("+1") {
        app.store
            .get_or_create_conversation("+1", "Alice", false, &app.db);
    }
    app.active_conversation = Some("+1".to_string());
    app.input.buffer = text.to_string();
    app.input.cursor = app.input.buffer.len();
    let request = app.handle_input().expect("send request built");
    if let SendRequest::Message { local_ts_ms, .. } = request {
        sent_as_is(app, "+1", local_ts_ms);
    }
    app.store.conversations["+1"]
        .messages
        .last()
        .unwrap()
        .timestamp_ms
}

#[test]
fn outgoing_composer_styles_survive_reload() {
    let (mut app, db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "*bold* and _it_");
    let live = msg_852(&app, "+1", ts).style_ranges.clone();
    assert_eq!(
        live,
        vec![(0, 4, StyleType::Bold), (9, 11, StyleType::Italic)]
    );
    drop(app);

    let fresh = restart_852(&db_path);
    assert_eq!(msg_852(&fresh, "+1", ts).body, "bold and it");
    assert_eq!(msg_852(&fresh, "+1", ts).style_ranges, live);
}

#[test]
fn composer_edit_replaces_styles_and_unstyled_edit_clears_them() {
    let (mut app, db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "*bold* text");

    // An edit with different markup replaces the ranges.
    app.editing_message = edit_target(ts, "+1");
    compose_852(&mut app, "plain _new_");
    assert_eq!(
        msg_852(&app, "+1", ts).style_ranges,
        vec![(6, 9, StyleType::Italic)]
    );
    let fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "plain new");
    assert_eq!(reloaded.style_ranges, vec![(6, 9, StyleType::Italic)]);
    drop(fresh);

    // An edit without markup clears them.
    app.editing_message = edit_target(ts, "+1");
    compose_852(&mut app, "no styles now");
    assert!(msg_852(&app, "+1", ts).style_ranges.is_empty());
    drop(app);
    let fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "no styles now");
    assert!(reloaded.style_ranges.is_empty());
}

#[test]
fn incoming_edit_clears_styles() {
    // An edit without styles leaves the new body unstyled: the old ranges
    // must not be applied to it.
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_styled_852(
        &mut app,
        ts,
        "hello bold world",
        vec![],
        vec![style(6, 4, StyleType::Bold)],
    );
    app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: "+1".to_string(),
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        target_timestamp: ts,
        new_body: "日本語".to_string(),
        mentions: vec![],
        text_styles: vec![],
        new_timestamp: ts + 1,
        is_outgoing: false,
    });
    assert!(msg_852(&app, "+1", ts).style_ranges.is_empty());
    drop(app);

    let fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "日本語");
    assert!(reloaded.style_ranges.is_empty());
}

#[test]
fn remote_delete_clears_styles() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_styled_852(
        &mut app,
        ts,
        "hello bold world",
        vec![],
        vec![style(6, 4, StyleType::Bold)],
    );
    app.handle_signal_event(SignalEvent::RemoteDeleteReceived {
        conv_id: "+1".to_string(),
        sender: "+1".to_string(),
        target_timestamp: ts,
    });
    assert!(msg_852(&app, "+1", ts).style_ranges.is_empty());
    drop(app);

    let fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "[deleted]");
    assert!(reloaded.style_ranges.is_empty());
    // The column itself is cleared (load-time validation alone would hide
    // a stale range that happens to fit "[deleted]"): see
    // db::tests::mark_message_deleted_clears_style_ranges.
}

#[test]
fn scrollback_page_keeps_styles() {
    let (mut app, db_path) = app_with_file_db();
    let first_ts = 1_700_000_000_000;
    // One page more than the initial load, so the oldest (styled) message
    // only arrives through load_more_messages.
    for i in 0..=App::PAGE_SIZE as i64 {
        receive_styled_852(
            &mut app,
            first_ts + i,
            "hello bold world",
            vec![],
            vec![style(6, 4, StyleType::Bold)],
        );
    }
    drop(app);

    let mut fresh = restart_852(&db_path);
    assert!(
        fresh.store.conversations["+1"]
            .find_msg_idx(first_ts)
            .is_none(),
        "oldest message is beyond the first page"
    );
    fresh.active_conversation = Some("+1".to_string());
    fresh.load_more_messages();
    assert_eq!(
        msg_852(&fresh, "+1", first_ts).style_ranges,
        vec![(6, 10, StyleType::Bold)]
    );
}

/// Receive "\u{FFFC} is bold" with the mention of `uuid` unresolved, so the
/// body falls back to the truncated uuid; "bold" is struck through.
fn receive_unresolved_mention_852(app: &mut App, ts: i64, uuid: &str) {
    receive_styled_852(
        app,
        ts,
        "\u{FFFC} is bold",
        vec![Mention {
            start: 0,
            length: 1,
            uuid: uuid.to_string(),
        }],
        vec![style(5, 4, StyleType::Strikethrough)],
    );
}

fn resolve_bob_852(app: &mut App, uuid: &str) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+2".to_string()),
        name: Some("Bob".to_string()),
        uuid: Some(uuid.to_string()),
        username: None,
        expiration_timer: None,
    }]));
}

const BOB_UUID_852: &str = "bbbbbbbb-1111-4222-8333-444444444444";

#[rstest]
fn mention_resolved_later_moves_styles_with_the_body(mut app: App) {
    let ts = 1_700_000_000_000;
    receive_unresolved_mention_852(&mut app, ts, BOB_UUID_852);
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "@bbbbbbbb is bold");
    assert_eq!(live.style_ranges, vec![(13, 17, StyleType::Strikethrough)]);

    resolve_bob_852(&mut app, BOB_UUID_852);
    let after = msg_852(&app, "+1", ts);
    assert_eq!(after.body, "@Bob is bold");
    assert_eq!(after.style_ranges, vec![(8, 12, StyleType::Strikethrough)]);
}

#[test]
fn mention_resolved_after_reload_moves_styles_with_the_body() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_unresolved_mention_852(&mut app, ts, BOB_UUID_852);
    drop(app);

    // After a restart the contact list fills the name in. The styles must
    // follow the body exactly as they do live, and be stored that way.
    let mut fresh = restart_852(&db_path);
    resolve_bob_852(&mut fresh, BOB_UUID_852);
    let after = msg_852(&fresh, "+1", ts);
    assert_eq!(after.body, "@Bob is bold");
    assert_eq!(after.style_ranges, vec![(8, 12, StyleType::Strikethrough)]);
    drop(fresh);

    let again = restart_852(&db_path);
    let reloaded = msg_852(&again, "+1", ts);
    assert_eq!(reloaded.body, "@Bob is bold");
    assert_eq!(
        reloaded.style_ranges,
        vec![(8, 12, StyleType::Strikethrough)]
    );
}

#[test]
fn styles_between_two_resolved_mentions_follow_their_segments_after_reload() {
    // Two adjacent full-name mentions: "<m1> and <m2> rock", with "and" bold
    // and "rock" italic. Both mentions resolve to names containing spaces
    // after a restart; each style must stay on its word.
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let uuid_a = "aaaaaaaa-1111-4222-8333-444444444444";
    receive_styled_852(
        &mut app,
        ts,
        "\u{FFFC} and \u{FFFC} rock",
        vec![
            Mention {
                start: 0,
                length: 1,
                uuid: uuid_a.to_string(),
            },
            Mention {
                start: 6,
                length: 1,
                uuid: BOB_UUID_852.to_string(),
            },
        ],
        vec![style(2, 3, StyleType::Bold), style(8, 4, StyleType::Italic)],
    );
    assert_eq!(msg_852(&app, "+1", ts).body, "@aaaaaaaa and @bbbbbbbb rock");
    drop(app);

    let mut fresh = restart_852(&db_path);
    fresh.handle_signal_event(SignalEvent::ContactList(vec![
        Contact {
            number: Some("+3".to_string()),
            name: Some("Ann and Al".to_string()),
            uuid: Some(uuid_a.to_string()),
            username: None,
            expiration_timer: None,
        },
        Contact {
            number: Some("+2".to_string()),
            name: Some("Bob Jones".to_string()),
            uuid: Some(BOB_UUID_852.to_string()),
            username: None,
            expiration_timer: None,
        },
    ]));
    let after = msg_852(&fresh, "+1", ts);
    assert_eq!(after.body, "@Ann and Al and @Bob Jones rock");
    let words: Vec<&str> = after
        .style_ranges
        .iter()
        .map(|&(s, e, _)| &after.body[s..e])
        .collect();
    assert_eq!(words, vec!["and", "rock"]);
    assert_eq!(
        after.style_ranges,
        vec![(12, 15, StyleType::Bold), (27, 31, StyleType::Italic)]
    );
}

// --- #866: body / mention / delete updates touch only their own rows ---
//
// One message is several rows sharing a timestamp (text + one per
// attachment), and two group members can send in the same millisecond. A
// body or mention update must land on the message's text row only, and a
// delete on that message's rows only: never another row at that timestamp.

const GROUP_866: &str = "group866";
const ALICE_866: &str = "+15550000011";
const BOB_866: &str = "+15550000012";
const CAROL_UUID_866: &str = "cccccccc-1111-4222-8333-444444444444";

fn image_866(name: &str) -> Attachment {
    Attachment {
        id: format!("att-{name}"),
        content_type: "image/png".to_string(),
        filename: Some(name.to_string()),
        local_path: None,
        created_by_siggy: false,
        missing: None,
    }
}

/// Receive a message from `source` at `ts`, in `group` or 1:1. With
/// `mention`, the body's leading U+FFFC mentions that uuid.
fn receive_866(
    app: &mut App,
    source: &str,
    group: Option<&str>,
    ts: i64,
    body: Option<&str>,
    mention: Option<&str>,
    attachments: Vec<Attachment>,
) {
    let mut m = make_msg_with_ts(source, body, group, false, ts);
    if let Some(uuid) = mention {
        m.mentions = vec![Mention {
            start: 0,
            length: 1,
            uuid: uuid.to_string(),
        }];
    }
    m.attachments = attachments;
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

fn name_carol_866(app: &mut App, name: &str) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+15550000013".to_string()),
        name: Some(name.to_string()),
        uuid: Some(CAROL_UUID_866.to_string()),
        username: None,
        expiration_timer: None,
    }]));
}

/// `(sender_id, body, is_edited, is_deleted)` of every row at `ts`, in order.
fn rows_866(msgs: &[DisplayMessage], ts: i64) -> Vec<(String, String, bool, bool)> {
    msgs.iter()
        .filter(|m| m.timestamp_ms == ts && !m.is_system)
        .map(|m| {
            (
                m.sender_id.clone(),
                m.body.clone(),
                m.is_edited,
                m.is_deleted,
            )
        })
        .collect()
}

/// [`rows_866`] of a fresh load from the DB file, as after a restart.
fn reloaded_rows_866(
    db_path: &std::path::Path,
    conv_id: &str,
    ts: i64,
) -> Vec<(String, String, bool, bool)> {
    rows_866(&reload_messages(db_path, conv_id), ts)
}

/// A plain text message from `source` at `ts` in `GROUP_866`.
fn group_text_866(app: &mut App, source: &str, ts: i64, text: &str) {
    receive_866(app, source, Some(GROUP_866), ts, Some(text), None, vec![]);
}

fn row_866(sender: &str, body: &str, edited: bool, deleted: bool) -> (String, String, bool, bool) {
    (sender.to_string(), body.to_string(), edited, deleted)
}

fn live_rows_866(app: &App, conv_id: &str, ts: i64) -> Vec<(String, String, bool, bool)> {
    rows_866(&app.store.conversations[conv_id].messages, ts)
}

#[test]
fn mention_rebuild_leaves_the_image_row_of_its_message_intact() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_866(
        &mut app,
        ALICE_866,
        None,
        ts,
        Some("\u{FFFC} look"),
        Some(CAROL_UUID_866),
        vec![image_866("pic.png")],
    );
    let expected = |name: &str| {
        vec![
            row_866(ALICE_866, &format!("@{name} look"), false, false),
            row_866(ALICE_866, "[image: pic.png]", false, false),
        ]
    };
    assert_eq!(live_rows_866(&app, ALICE_866, ts), expected("cccccccc"));

    // Live: the contact list resolves the mention.
    name_carol_866(&mut app, "Carol");
    assert_eq!(live_rows_866(&app, ALICE_866, ts), expected("Carol"));
    drop(app);
    let reloaded = reload_messages(&db_path, ALICE_866);
    assert_eq!(rows_866(&reloaded, ts), expected("Carol"));
    let image = &reloaded[1];
    assert_eq!(image.body_raw, None, "no raw body stored on the image row");
    assert!(
        image.mentions.is_empty(),
        "no mentions stored on the image row"
    );

    // After a restart, a renamed contact re-resolves the mention again.
    let mut fresh = restart_852(&db_path);
    name_carol_866(&mut fresh, "Caroline");
    assert_eq!(live_rows_866(&fresh, ALICE_866, ts), expected("Caroline"));
    drop(fresh);
    assert_eq!(
        rows_866(&reload_messages(&db_path, ALICE_866), ts),
        expected("Caroline")
    );
}

#[test]
fn edit_of_text_and_attachment_message_changes_only_the_text_row() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_866(
        &mut app,
        ALICE_866,
        None,
        ts,
        Some("original"),
        None,
        vec![image_866("pic.png")],
    );

    edit_862(&mut app, ALICE_866, ALICE_866, ts, "fixed");

    let expected = vec![
        row_866(ALICE_866, "fixed", true, false),
        row_866(ALICE_866, "[image: pic.png]", false, false),
    ];
    assert_eq!(live_rows_866(&app, ALICE_866, ts), expected);
    drop(app);
    assert_eq!(reloaded_rows_866(&db_path, ALICE_866, ts), expected);
}

/// #880: phones can add a caption to a file later, and take it away.
#[rstest]
#[case::theirs(false)]
#[case::ours_from_the_phone(true)]
fn a_caption_comes_and_goes_with_edits(#[case] ours: bool, #[values(false, true)] off_page: bool) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let mut message = make_msg_with_ts(ALICE_866, None, None, false, ts);
    message.attachments = vec![image_866("a.png"), image_866("b.png")];
    if ours {
        message.source = app.account.clone();
        message.is_outgoing = true;
        message.destination = Some(ALICE_866.to_string());
    }
    app.handle_signal_event(SignalEvent::MessageReceived(message));
    receive_866(
        &mut app,
        ALICE_866,
        None,
        ts + 5,
        Some("next"),
        None,
        vec![],
    );
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: ALICE_866.to_string(),
        emoji: "👍".to_string(),
        sender: ALICE_866.to_string(),
        sender_name: None,
        target_author: if ours {
            app.account.clone()
        } else {
            ALICE_866.to_string()
        },
        target_timestamp: ts,
        is_remove: false,
    });
    app.active_conversation = Some(ALICE_866.to_string());
    app.mark_read();
    if off_page {
        app.store
            .conversations
            .get_mut(ALICE_866)
            .unwrap()
            .messages
            .retain(|m| m.timestamp_ms != ts);
        app.store.last_read_index.insert(ALICE_866.to_string(), 1);
    }
    let sender = if ours {
        app.account.clone()
    } else {
        ALICE_866.to_string()
    };
    let edit = |app: &mut App, text: &str, at: i64| {
        app.handle_signal_event(SignalEvent::EditReceived {
            conv_id: ALICE_866.to_string(),
            sender: sender.clone(),
            sender_name: None,
            target_timestamp: ts,
            new_body: text.to_string(),
            mentions: vec![],
            text_styles: vec![],
            new_timestamp: at,
            is_outgoing: ours,
        });
    };
    let shown = |app: &App| -> Vec<(String, bool, usize)> {
        let rows = app.store.conversations[ALICE_866].messages.iter();
        rows.map(|m| (m.body.clone(), m.is_edited, m.reactions.len()))
            .collect()
    };
    let row = |body: &str, edited, reactions| (body.to_string(), edited, reactions);

    // Nothing to take away yet.
    edit(&mut app, "", ts + 10);
    assert_eq!(db_rows_880(&app, ts), 2);
    for (at, text) in [(20, "late"), (30, "later"), (40, "")] {
        edit(&mut app, text, ts + at);
        let expected = [
            row("[image: a.png]", false, 0),
            row("[image: b.png]", false, 0),
            row(text, true, 1),
            row("next", false, 0),
        ];
        if !off_page {
            assert_eq!(shown(&app), expected);
            assert_eq!(app.store.last_read_index[ALICE_866], 4, "all still read");
        }
        let fresh = restart_852(&db_path);
        assert_eq!(shown(&fresh), expected);
        assert_eq!(fresh.store.conversations[ALICE_866].unread, 0);
    }
}

/// The caption shares its file's pin, and the pin's end (#932).
#[rstest]
fn a_late_caption_is_pinned_like_its_file(mut app: App) {
    let ts = 1_700_000_000_000;
    let file = vec![image_866("a.png")];
    receive_866(&mut app, ALICE_866, None, ts, None, None, file);
    let alice = RowAuthor::Ids(vec![ALICE_866.to_string()]);
    let until_ms = Some(5000);
    let pin = PinChange::Pin { until_ms };
    app.db
        .set_message_pinned(ALICE_866, ts, &alice, pin)
        .unwrap();
    edit_862(&mut app, ALICE_866, ALICE_866, ts, "late");
    assert_eq!(app.db.end_expired_pins(5000).unwrap().len(), 2);
}

fn db_rows_880(app: &App, ts: i64) -> usize {
    let rows = app.db.load_messages_page(ALICE_866, 50, 0).unwrap();
    rows.iter().filter(|m| m.timestamp_ms == ts).count()
}

/// Text without a file can't be edited away.
#[rstest]
fn an_empty_edit_of_a_text_is_ignored(mut app: App) {
    let ts = 1_700_000_000_000;
    receive_866(&mut app, ALICE_866, None, ts, Some("hello"), None, vec![]);
    edit_862(&mut app, ALICE_866, ALICE_866, ts, "");
    let expected = [row_866(ALICE_866, "hello", false, false)];
    assert_eq!(live_rows_866(&app, ALICE_866, ts), expected);
}

// --- #931: the same live as after a restart ---

/// What a chat shows of its messages, live and after a restart, and how many
/// are unread.
fn live_and_restarted_931(app: &App, db_path: &std::path::Path) -> [String; 2] {
    let fresh = restart_852(db_path);
    [app, &fresh].map(|app| {
        let conv = &app.store.conversations[GROUP_866];
        let rows = conv.messages.iter().map(|m| {
            let quote = m.quote.as_ref().map(|q| q.body.as_str());
            let emojis: Vec<_> = m.reactions.iter().map(|r| r.emoji.as_str()).collect();
            format!("{} {quote:?} {emojis:?}", m.body)
        });
        let rows: Vec<_> = rows.collect();
        let first_unread = app.store.last_read_index.get(GROUP_866).copied();
        format!(
            "{} unread from {}: {rows:?}",
            conv.unread,
            first_unread.unwrap_or(0)
        )
    })
}

#[test]
fn a_message_with_files_counts_once() {
    let (mut app, db_path) = app_with_file_db();
    let files = || vec![image_866("a.png"), image_866("b.png")];
    let group = Some(GROUP_866);
    receive_866(&mut app, ALICE_866, group, 1000, Some("one"), None, files());
    receive_866(&mut app, BOB_866, group, 1000, Some("two"), None, files());
    receive_866(&mut app, ALICE_866, group, 2000, None, None, files());
    let [live, restarted] = live_and_restarted_931(&app, &db_path);
    assert!(live.starts_with("3 unread from 0"), "{live}");
    assert_eq!(live, restarted);

    // Read up to the last one.
    app.active_conversation = Some(GROUP_866.to_string());
    app.mark_read();
    app.active_conversation = None;
    app.store.conversations.get_mut(GROUP_866).unwrap().unread = 0;
    receive_866(&mut app, BOB_866, group, 3000, Some("new"), None, files());
    let [live, restarted] = live_and_restarted_931(&app, &db_path);
    assert!(live.starts_with("1 unread from 8"), "{live}");
    assert_eq!(live, restarted);
}

#[test]
fn a_reply_without_text_shows_its_quote() {
    let (mut app, db_path) = app_with_file_db();
    let mut reply = make_msg_with_ts(ALICE_866, None, Some(GROUP_866), false, 2000);
    reply.attachments = vec![image_866("a.png"), image_866("b.png")];
    reply.quote = Some((1000, BOB_866.to_string(), "which one?".to_string()));
    app.handle_signal_event(SignalEvent::MessageReceived(reply));
    let [live, restarted] = live_and_restarted_931(&app, &db_path);
    assert_eq!(live.matches("which one?").count(), 1, "{live}");
    assert_eq!(live, restarted);
}

#[test]
fn a_reaction_that_comes_first_waits_for_its_message() {
    let (mut app, db_path) = app_with_file_db();
    group_text_866(&mut app, BOB_866, 1000, "earlier");
    name_carol_866(&mut app, "Carol");
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: GROUP_866.to_string(),
        emoji: "🎉".to_string(),
        sender: CAROL_UUID_866.to_string(),
        sender_name: Some("Carol".to_string()),
        target_author: ALICE_866.to_string(),
        target_timestamp: 2000,
        is_remove: false,
    });
    group_text_866(&mut app, ALICE_866, 2000, "we won");
    let message = msg_852(&app, GROUP_866, 2000);
    assert_eq!(message.reactions.len(), 1);
    assert_eq!(message.reactions[0].sender, "Carol");
    let [live, restarted] = live_and_restarted_931(&app, &db_path);
    assert_eq!(live, restarted);
}

#[test]
fn a_sticker_shows_once_its_pack_is_there() {
    use crate::handlers::stickers;
    use std::time::{Duration, Instant};
    let (mut app, db_path) = app_with_file_db();
    let sticker = |emoji: &str| crate::signal::types::Sticker {
        pack_id: "ab".to_string(),
        id: 1,
        emoji: Some(emoji.to_string()),
    };
    for (ts, emoji) in [(1000, "🎉"), (2000, "👍"), (3000, "🐟")] {
        let missing = sticker(emoji);
        let text = missing.placeholder();
        let mut message = make_msg_with_ts(ALICE_866, Some(&text), Some(GROUP_866), false, ts);
        message.missing_sticker = Some(missing);
        app.handle_signal_event(SignalEvent::MessageReceived(message));
    }
    delete_862(&mut app, GROUP_866, ALICE_866, 2000);
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    assert!(!stickers::look(&mut app, at(2), |_| None));
    // All but the fish are there, and still growing at first.
    let find = |size: u64| {
        move |s: &crate::signal::types::Sticker| {
            let is_fish = s.emoji.as_deref() == Some("🐟");
            (!is_fish).then(|| ("/tmp/ab/1".to_string(), size))
        }
    };
    for (secs, size) in [(4, 0), (6, 10), (8, 20)] {
        assert!(!stickers::look(&mut app, at(secs), find(size)), "{secs}");
    }
    assert!(!stickers::look(&mut app, at(8), find(20)), "once a second");
    assert!(stickers::look(&mut app, at(10), find(20)));
    let shown = |app: &App, ts| msg_852(app, GROUP_866, ts).body.clone();
    assert_eq!(shown(&app, 1000), "[image: sticker 🎉](file:///tmp/ab/1)");
    assert_eq!(
        msg_852(&app, GROUP_866, 1000).image_path.as_deref(),
        Some("/tmp/ab/1")
    );
    assert_eq!(shown(&app, 2000), "[deleted]");
    assert_eq!(shown(&app, 3000), "[Sticker: 🐟]");
    assert_eq!(shown(&restart_852(&db_path), 1000), shown(&app, 1000));
    // Given up.
    stickers::look(&mut app, at(300), |_| None);
    assert!(app.pending.stickers.is_empty());
}

#[test]
fn composer_edit_of_synced_text_and_attachment_message_changes_only_the_text_row() {
    // Our own message sent from another device: the sync transcript stores
    // it as a text row plus an attachment row, like an incoming one.
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let mut m = make_msg_with_ts(&app.account.clone(), Some("mine"), None, true, ts);
    m.destination = Some("+1".to_string());
    m.attachments = vec![image_866("pic.png")];
    app.handle_signal_event(SignalEvent::MessageReceived(m));
    let me = app.account.clone();

    app.editing_message = edit_target(ts, "+1");
    compose_852(&mut app, "mine fixed");

    let expected = vec![
        row_866(&me, "mine fixed", true, false),
        row_866(&me, "[image: pic.png]", false, false),
    ];
    assert_eq!(live_rows_866(&app, "+1", ts), expected);
    drop(app);
    assert_eq!(rows_866(&reload_messages(&db_path, "+1"), ts), expected);
}

#[test]
fn remote_delete_tombstones_the_text_and_attachment_rows_of_its_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_866(
        &mut app,
        ALICE_866,
        None,
        ts,
        Some("original"),
        None,
        vec![image_866("pic.png")],
    );

    delete_862(&mut app, ALICE_866, ALICE_866, ts);

    let expected = vec![
        row_866(ALICE_866, "[deleted]", false, true),
        row_866(ALICE_866, "[deleted]", false, true),
    ];
    assert_eq!(live_rows_866(&app, ALICE_866, ts), expected);
    drop(app);
    assert_eq!(reloaded_rows_866(&db_path, ALICE_866, ts), expected);
}

/// Alice then Bob post in `GROUP_866` in the same millisecond.
fn same_ms_pair_866(app: &mut App, ts: i64) {
    group_text_866(app, ALICE_866, ts, "from alice");
    group_text_866(app, BOB_866, ts, "from bob");
}

#[test]
fn same_ms_group_edit_changes_only_the_editors_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    same_ms_pair_866(&mut app, ts);

    // Alice's message is not the last row at `ts`: her edit must still
    // find it.
    edit_862(&mut app, GROUP_866, ALICE_866, ts, "alice fixed");
    let expected = vec![
        row_866(ALICE_866, "alice fixed", true, false),
        row_866(BOB_866, "from bob", false, false),
    ];
    assert_eq!(live_rows_866(&app, GROUP_866, ts), expected);
    assert_eq!(reloaded_rows_866(&db_path, GROUP_866, ts), expected);

    edit_862(&mut app, GROUP_866, BOB_866, ts, "bob fixed");
    let expected = vec![
        row_866(ALICE_866, "alice fixed", true, false),
        row_866(BOB_866, "bob fixed", true, false),
    ];
    assert_eq!(live_rows_866(&app, GROUP_866, ts), expected);
    drop(app);
    assert_eq!(reloaded_rows_866(&db_path, GROUP_866, ts), expected);
}

#[test]
fn same_ms_group_remote_delete_removes_only_the_deleters_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_866(
        &mut app,
        ALICE_866,
        Some(GROUP_866),
        ts,
        Some("from alice"),
        None,
        vec![image_866("a.png")],
    );
    receive_866(
        &mut app,
        BOB_866,
        Some(GROUP_866),
        ts,
        Some("from bob"),
        None,
        vec![image_866("b.png")],
    );

    delete_862(&mut app, GROUP_866, BOB_866, ts);

    let expected = vec![
        row_866(ALICE_866, "from alice", false, false),
        row_866(ALICE_866, "[image: a.png]", false, false),
        row_866(BOB_866, "[deleted]", false, true),
        row_866(BOB_866, "[deleted]", false, true),
    ];
    assert_eq!(live_rows_866(&app, GROUP_866, ts), expected);
    drop(app);
    assert_eq!(reloaded_rows_866(&db_path, GROUP_866, ts), expected);
}

#[test]
fn same_ms_group_mention_updates_stay_on_their_own_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    for (source, text) in [(ALICE_866, "from alice"), (BOB_866, "from bob")] {
        receive_866(
            &mut app,
            source,
            Some(GROUP_866),
            ts,
            Some(&format!("\u{FFFC} {text}")),
            Some(CAROL_UUID_866),
            vec![],
        );
    }
    let expected = |name: &str| {
        vec![
            row_866(ALICE_866, &format!("@{name} from alice"), false, false),
            row_866(BOB_866, &format!("@{name} from bob"), false, false),
        ]
    };

    name_carol_866(&mut app, "Carol");
    assert_eq!(live_rows_866(&app, GROUP_866, ts), expected("Carol"));
    drop(app);
    assert_eq!(
        rows_866(&reload_messages(&db_path, GROUP_866), ts),
        expected("Carol")
    );

    // Each row re-resolves from its own stored raw body after a restart.
    let mut fresh = restart_852(&db_path);
    name_carol_866(&mut fresh, "Caroline");
    assert_eq!(live_rows_866(&fresh, GROUP_866, ts), expected("Caroline"));
    drop(fresh);
    assert_eq!(
        rows_866(&reload_messages(&db_path, GROUP_866), ts),
        expected("Caroline")
    );
}

// --- #1020: another message in the millisecond of ours ---

/// Our message `body`, on its way in `GROUP_866`. Returns its token.
fn on_its_way_1020(app: &mut App, body: &str, ts: i64) -> SendToken {
    app.store
        .get_or_create_conversation(GROUP_866, "Group", true, &app.db);
    let message = outgoing_sending_msg(ts, body);
    app.on_message_added(GROUP_866, message, WireQuote::default(), 0);
    let token = SendToken::new(body);
    let send = (GROUP_866.to_string(), ts);
    app.pending.sends.insert(token.clone(), send);
    token
}

/// Alice's message at `ts`, or a notice.
fn twin_1020(app: &mut App, is_notice: bool, ts: i64) {
    if is_notice {
        let notice = DisplayMessage {
            sender: String::new(),
            is_system: true,
            status: None,
            ..outgoing_sending_msg(ts, "twin")
        };
        app.on_message_added(GROUP_866, notice, WireQuote::default(), 0);
    } else {
        group_text_866(app, ALICE_866, ts, "twin");
    }
}

fn answer_1020(app: &mut App, token: SendToken, server_ts: Option<i64>) {
    app.handle_signal_event(match server_ts {
        Some(server_ts) => SignalEvent::SendTimestamp { token, server_ts },
        None => SignalEvent::SendFailed {
            token,
            why: Default::default(),
        },
    });
}

/// Body, time and status of every message, by body.
fn statuses_1020(app: &App) -> Vec<(&str, i64, Option<MessageStatus>)> {
    let rows = app.store.conversations[GROUP_866].messages.iter();
    let mut rows: Vec<_> = rows
        .map(|m| (m.body.as_str(), m.timestamp_ms, m.status))
        .collect();
    rows.sort_by_key(|row| (row.0, row.1, row.2.map(|s| s.to_i32())));
    rows
}

#[rstest]
fn a_send_gets_its_outcome_beside_a_message_of_its_millisecond(
    #[values(false, true)] is_notice: bool,
    #[values(false, true)] arrives: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let token = on_its_way_1020(&mut app, "ours", ts);
    twin_1020(&mut app, is_notice, ts);
    answer_1020(&mut app, token, arrives.then_some(ts + 5));

    let ours = if arrives {
        ("ours", ts + 5, Some(MessageStatus::Sent))
    } else {
        ("ours", ts, Some(MessageStatus::Failed))
    };
    let expected = [ours, ("twin", ts, None)];
    assert_eq!(statuses_1020(&app), expected, "live");
    // A send without an outcome shows as failed there.
    let restarted = restart_852(&db_path);
    assert_eq!(statuses_1020(&restarted), expected, "after restart");
}

/// Two auto-replies, say. Which of them an answer is for isn't known, so they
/// get the answers in the order they were sent.
#[rstest]
#[case::both_arrive([Some(1), Some(2)])]
#[case::both_fail([None, None])]
#[case::first_fails([None, Some(2)])]
#[case::second_fails([Some(1), None])]
#[case::first_keeps_its_time([Some(0), None])]
fn two_sends_of_one_millisecond_both_get_an_outcome(#[case] answers: [Option<i64>; 2]) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let tokens = ["a", "b"].map(|body| on_its_way_1020(&mut app, body, ts));
    for (token, later) in tokens.into_iter().zip(answers) {
        answer_1020(&mut app, token, later.map(|ms| ts + ms));
    }
    let expected = |body, later: Option<i64>| match later {
        Some(ms) => (body, ts + ms, Some(MessageStatus::Sent)),
        None => (body, ts, Some(MessageStatus::Failed)),
    };
    let expected = [expected("a", answers[0]), expected("b", answers[1])];
    assert_eq!(statuses_1020(&app), expected, "live");
    let restarted = restart_852(&db_path);
    assert_eq!(statuses_1020(&restarted), expected, "after restart");
}

/// The other one was sent on the phone. Ours is still on its way, or has been
/// given up on (#1006).
#[rstest]
fn a_send_gets_its_outcome_beside_one_from_the_phone(
    mut app: App,
    #[values(false, true)] overdue: bool,
) {
    let ts = 1_700_000_000_000;
    let account = app.account.clone();
    let echo = make_msg_with_ts(&account, Some("phone"), Some(GROUP_866), true, ts);
    app.handle_signal_event(SignalEvent::MessageReceived(echo));
    let token = on_its_way_1020(&mut app, "ours", ts);
    if overdue {
        let token = token.clone();
        app.handle_signal_event(SignalEvent::SendOverdue { token });
    }
    answer_1020(&mut app, token, Some(ts + 5));
    let sent = Some(MessageStatus::Sent);
    let expected = [("ours", ts + 5, sent), ("phone", ts, sent)];
    assert_eq!(statuses_1020(&app), expected);
}

#[rstest]
fn a_receipt_finds_ours_beside_a_message_of_its_millisecond(
    #[values(false, true)] is_notice: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let token = on_its_way_1020(&mut app, "ours", ts - 5);
    answer_1020(&mut app, token, Some(ts));
    twin_1020(&mut app, is_notice, ts);
    for (receipt_type, status) in [
        (ReceiptKind::Delivery, MessageStatus::Delivered),
        (ReceiptKind::Read, MessageStatus::Read),
    ] {
        app.handle_signal_event(SignalEvent::ReceiptReceived {
            sender: ALICE_866.to_string(),
            receipt_type,
            timestamps: vec![ts],
        });
        let expected = [("ours", ts, Some(status)), ("twin", ts, None)];
        assert_eq!(statuses_1020(&app), expected, "live");
        let restarted = restart_852(&db_path);
        assert_eq!(statuses_1020(&restarted), expected, "after restart");
        assert!(app.pending.receipts.is_empty());
    }
}

/// Ours has expired before its outcome comes, say.
#[rstest]
fn an_outcome_leaves_the_message_of_someone_else_alone(
    #[values(false, true)] is_notice: bool,
    #[values(false, true)] arrives: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let token = on_its_way_1020(&mut app, "ours", ts);
    twin_1020(&mut app, is_notice, ts);
    let messages = &mut app.store.conversations.get_mut(GROUP_866).unwrap().messages;
    messages.retain(|m| !m.is_outgoing());
    answer_1020(&mut app, token, arrives.then_some(ts + 5));
    let twin = ("twin", ts, None);
    assert_eq!(statuses_1020(&app), [twin], "live");
    let restarted = restart_852(&db_path);
    assert!(statuses_1020(&restarted).contains(&twin), "after restart");
}

/// The receipt comes before the answer that tells when ours was sent.
#[rstest]
fn a_receipt_waits_for_ours_beside_a_message_of_its_millisecond(
    #[values(false, true)] is_notice: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let token = on_its_way_1020(&mut app, "ours", ts - 5);
    twin_1020(&mut app, is_notice, ts);
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: ALICE_866.to_string(),
        receipt_type: ReceiptKind::Read,
        timestamps: vec![ts],
    });
    answer_1020(&mut app, token, Some(ts));
    let expected = [("ours", ts, Some(MessageStatus::Read)), ("twin", ts, None)];
    assert_eq!(statuses_1020(&app), expected, "live");
    let restarted = restart_852(&db_path);
    assert_eq!(statuses_1020(&restarted), expected, "after restart");
}

/// The text and the photo of a message have a row each.
#[test]
fn a_receipt_is_for_every_row_of_our_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let account = app.account.clone();
    let mut echo = make_msg_with_ts(&account, Some("look"), Some(GROUP_866), true, ts);
    echo.attachments = vec![image_866("a.png")];
    app.handle_signal_event(SignalEvent::MessageReceived(echo));
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: ALICE_866.to_string(),
        receipt_type: ReceiptKind::Read,
        timestamps: vec![ts],
    });
    let read = Some(MessageStatus::Read);
    let expected = [("[image: a.png]", ts, read), ("look", ts, read)];
    assert_eq!(statuses_1020(&app), expected, "live");
    let restarted = restart_852(&db_path);
    assert_eq!(statuses_1020(&restarted), expected, "after restart");
}

#[rstest]
fn a_reaction_finds_its_message_among_those_of_its_millisecond(
    #[values(false, true)] to_ours: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    if to_ours {
        let token = on_its_way_1020(&mut app, "target", ts - 5);
        answer_1020(&mut app, token, Some(ts));
    } else {
        group_text_866(&mut app, ALICE_866, ts, "target");
    }
    group_text_866(&mut app, BOB_866, ts, "from bob");
    let target_author = if to_ours { &app.account } else { ALICE_866 };
    let target_author = target_author.to_string();
    for (is_remove, expected) in [(false, vec!["target"]), (true, vec![])] {
        app.handle_signal_event(SignalEvent::ReactionReceived {
            conv_id: GROUP_866.to_string(),
            emoji: "👍".to_string(),
            sender: BOB_866.to_string(),
            sender_name: None,
            target_author: target_author.clone(),
            target_timestamp: ts,
            is_remove,
        });
        for (when, app) in [("live", &app), ("after restart", &restart_852(&db_path))] {
            let rows = app.store.conversations[GROUP_866].messages.iter();
            let reacted: Vec<_> = rows
                .filter(|m| !m.reactions.is_empty())
                .map(|m| m.body.as_str())
                .collect();
            assert_eq!(reacted, expected, "{when}");
        }
    }
}

#[test]
fn a_quote_leads_to_its_message_among_those_of_its_millisecond() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    same_ms_pair_866(&mut app, ts);
    let mut quoting = make_msg_with_ts(BOB_866, Some("yes"), Some(GROUP_866), false, ts + 1);
    quoting.quote = Some((ts, ALICE_866.to_string(), "from alice".to_string()));
    app.handle_signal_event(SignalEvent::MessageReceived(quoting));
    let mut restarted = restart_852(&db_path);
    for (when, app) in [("live", &mut app), ("after restart", &mut restarted)] {
        app.active_conversation = Some(GROUP_866.to_string());
        app.scroll.focused_index = Some(2);
        app.jump_to_quote();
        assert_eq!(app.scroll.focused_index, Some(0), "{when}");
    }
}

/// Our message `body`, sent on the phone at `ts` to `GROUP_866`.
fn from_the_phone(app: &App, body: &str, ts: i64) -> SignalMessage {
    make_msg_with_ts(&app.account, Some(body), Some(GROUP_866), true, ts)
}

/// Ours is on its way, or has been given up on (#1006), and has only the time
/// it was written here. A message from the phone with that time is another
/// one, also with the same text. Delivered again, it is known.
#[rstest]
fn a_message_from_the_phone_is_kept_beside_ours_of_its_millisecond(
    #[values(false, true)] overdue: bool,
    #[values(false, true)] arrives: bool,
    #[values("ours", "phone")] text: &str,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let token = on_its_way_1020(&mut app, "ours", ts);
    if overdue {
        let token = token.clone();
        app.handle_signal_event(SignalEvent::SendOverdue { token });
    }
    let mut echo = from_the_phone(&app, text, ts);
    echo.attachments = vec![image_866("a.png")];
    for _ in 0..2 {
        app.handle_signal_event(SignalEvent::MessageReceived(echo.clone()));
    }
    answer_1020(&mut app, token, arrives.then_some(ts + 5));
    app.handle_signal_event(SignalEvent::MessageReceived(echo.clone()));

    let sent = Some(MessageStatus::Sent);
    let ours = if arrives {
        ("ours", ts + 5, sent)
    } else {
        ("ours", ts, Some(MessageStatus::Failed))
    };
    let mut expected = [("[image: a.png]", ts, sent), (text, ts, sent), ours];
    expected.sort_by_key(|row| (row.0, row.1, row.2.map(|s| s.to_i32())));
    assert_eq!(statuses_1020(&app), expected, "live");
    let mut restarted = restart_852(&db_path);
    assert_eq!(statuses_1020(&restarted), expected, "after restart");
    restarted.handle_signal_event(SignalEvent::MessageReceived(echo));
    assert_eq!(statuses_1020(&restarted), expected, "delivered again");
}

/// A receipt names the time a message was sent, which ours doesn't have yet.
#[test]
fn a_receipt_for_the_phones_message_is_not_for_ours_on_its_way() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let token = on_its_way_1020(&mut app, "ours", ts);
    let echo = from_the_phone(&app, "phone", ts);
    app.handle_signal_event(SignalEvent::MessageReceived(echo));
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: ALICE_866.to_string(),
        receipt_type: ReceiptKind::Read,
        timestamps: vec![ts],
    });
    let read = ("phone", ts, Some(MessageStatus::Read));
    let sending = ("ours", ts, Some(MessageStatus::Sending));
    assert_eq!(statuses_1020(&app), [sending, read]);
    answer_1020(&mut app, token, None);
    let expected = [("ours", ts, Some(MessageStatus::Failed)), read];
    assert_eq!(statuses_1020(&app), expected, "live");
    let restarted = restart_852(&db_path);
    assert_eq!(statuses_1020(&restarted), expected, "after restart");
}

/// Two messages of one millisecond failed, or had no outcome yet when siggy
/// was closed. The one that is sent again is the one that gets the outcome.
#[rstest]
fn a_resend_gets_its_outcome_beside_a_failed_message_of_its_millisecond(
    #[values("a", "b")] resent: &str,
    #[values(0, 1, 2)] answered: usize,
    #[values(false, true)] arrives: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let tokens = ["a", "b"].map(|body| on_its_way_1020(&mut app, body, ts));
    for token in tokens.into_iter().take(answered) {
        answer_1020(&mut app, token, None);
    }
    let mut app = restart_852(&db_path);
    let body = match resend_1020(&mut app, resent) {
        Some(SendRequest::Message { body, .. }) => body,
        _ => panic!("a message: {}", app.status_message),
    };
    assert_eq!(body, resent);
    let token = SendToken::new("again");
    let send = (GROUP_866.to_string(), ts);
    app.pending.sends.insert(token.clone(), send);
    answer_1020(&mut app, token, arrives.then_some(ts + 5));

    let expected = ["a", "b"].map(|body| {
        if arrives && body == resent {
            (body, ts + 5, Some(MessageStatus::Sent))
        } else {
            (body, ts, Some(MessageStatus::Failed))
        }
    });
    assert_eq!(statuses_1020(&app), expected, "live");
    let restarted = restart_852(&db_path);
    assert_eq!(statuses_1020(&restarted), expected, "after restart");
}

/// Select the message that shows `body` and send it again.
fn resend_1020(app: &mut App, body: &str) -> Option<SendRequest> {
    app.active_conversation = Some(GROUP_866.to_string());
    let rows = &app.store.conversations[GROUP_866].messages;
    app.scroll.focused_index = rows.iter().position(|m| m.body == body);
    assert!(app.scroll.focused_index.is_some(), "{body}");
    app.execute_action_by_hint(ActionMenuHint::Resend)
}

/// The file of one message never goes out with another, and is kept while
/// its own can be sent again.
#[rstest]
fn a_file_stays_with_its_message_beside_another_of_ours(
    #[values(false, true)] file_first: bool,
    #[values(false, true)] text_arrives: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let path = write_tmp_png("mine.png");
    let (text, photo) = ("just text", "[image: mine.png] look");
    for is_file in [file_first, !file_first] {
        let token = on_its_way_1020(&mut app, if is_file { photo } else { text }, ts);
        if is_file {
            let recorded = app.db.record_outgoing_attachment(GROUP_866, ts, &path);
            recorded.unwrap();
        }
        let arrives = text_arrives && !is_file;
        answer_1020(&mut app, token, arrives.then_some(ts));
    }
    let mut app = restart_852(&db_path);
    if !text_arrives {
        let request = resend_1020(&mut app, text);
        let Some(SendRequest::Message {
            body, attachment, ..
        }) = request
        else {
            panic!("a message: {}", app.status_message);
        };
        assert_eq!((body.as_str(), attachment), (text, None));
    }
    let request = resend_1020(&mut app, photo);
    let Some(SendRequest::Message {
        body, attachment, ..
    }) = request
    else {
        panic!("a message: {}", app.status_message);
    };
    assert_eq!(body, "look");
    assert_eq!(attachment.unwrap().to_string_lossy(), path);
}

/// Search for `query` in `GROUP_866` and press Enter on the hit in `author`'s
/// message. Returns the author and the text of the message it leads to.
fn jump_to_hit(app: &mut App, query: &str, author: &str) -> (String, String) {
    app.active_conversation = Some(GROUP_866.to_string());
    app.open_overlay(OverlayKind::Search);
    app.search.open(query.to_string(), Some(GROUP_866), &app.db);
    let name = match author {
        "you" => author.to_string(),
        id => crate::conversation_store::short_name(id),
    };
    let mut hits = app.search.results.iter();
    app.search.index = hits.position(|r| r.sender == name).expect("a hit");
    app.handle_search_key(KeyCode::Enter);
    let focused = app.scroll.focused_index.expect("a focused message");
    let m = &app.store.conversations[GROUP_866].messages[focused];
    let by = if m.is_outgoing() { "you" } else { &m.sender_id };
    (by.to_string(), m.body.clone())
}

/// Alice's message is a text and a photo, and Bob and we wrote in the same
/// millisecond. With `newer` messages after it, that millisecond can be split
/// between two pages of the history.
#[rstest]
#[case::the_text("sunset", ALICE_866, "sunset today")]
#[case::the_photo("a.png", ALICE_866, "[image: a.png]")]
#[case::the_word_from_alice("today", ALICE_866, "sunset today")]
#[case::the_word_from_bob("today", BOB_866, "today")]
#[case::ours("ours", "you", "ours")]
fn search_leads_to_the_hit_among_the_messages_of_its_millisecond(
    #[case] query: &str,
    #[case] author: &str,
    #[case] hit: &str,
    #[values(1, 96, 97, 98, 99, 150)] newer: i64,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    let photo = vec![image_866("a.png")];
    let text = Some("sunset today");
    receive_866(&mut app, ALICE_866, Some(GROUP_866), ts, text, None, photo);
    group_text_866(&mut app, BOB_866, ts, "today");
    let echo = from_the_phone(&app, "ours", ts);
    app.handle_signal_event(SignalEvent::MessageReceived(echo));
    group_text_866(&mut app, CAROL_UUID_866, ts, "last");
    for i in 1..=newer {
        group_text_866(&mut app, BOB_866, ts + i, "filler");
    }
    let mut restarted = restart_852(&db_path);
    for (when, app) in [("live", &mut app), ("after restart", &mut restarted)] {
        let found = jump_to_hit(app, query, author);
        assert_eq!(found, (author.to_string(), hit.to_string()), "{when}");
    }
}

/// Two people say the same in the same millisecond.
#[rstest]
fn search_leads_to_the_author_of_the_hit(#[values(ALICE_866, BOB_866)] author: &str) {
    let (mut app, _) = app_with_file_db();
    for person in [ALICE_866, BOB_866] {
        group_text_866(&mut app, person, 1_700_000_000_000, "yes!");
    }
    let found = jump_to_hit(&mut app, "yes!", author);
    assert_eq!(found, (author.to_string(), "yes!".to_string()));
}

#[test]
fn local_delete_tombstones_only_the_focused_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_866(
        &mut app,
        ALICE_866,
        Some(GROUP_866),
        ts,
        Some("from alice"),
        None,
        vec![image_866("a.png")],
    );
    group_text_866(&mut app, BOB_866, ts, "from bob");
    app.active_conversation = Some(GROUP_866.to_string());
    let idx = app.store.conversations[GROUP_866]
        .messages
        .iter()
        .position(|m| m.body == "from alice")
        .unwrap();
    app.scroll.focused_index = Some(idx);
    app.open_overlay(OverlayKind::DeleteConfirm);

    assert!(app.handle_delete_confirm_key(KeyCode::Char('l')).is_none());

    let expected = vec![
        row_866(ALICE_866, "[deleted]", false, true),
        row_866(ALICE_866, "[deleted]", false, true),
        row_866(BOB_866, "from bob", false, false),
    ];
    assert_eq!(live_rows_866(&app, GROUP_866, ts), expected);
    drop(app);
    assert_eq!(reloaded_rows_866(&db_path, GROUP_866, ts), expected);
}

#[test]
fn deleted_message_with_a_mention_stays_deleted_when_the_mention_resolves() {
    // A tombstone drops the raw body and mentions with the text, so a later
    // contact list has nothing to re-resolve back into the deleted row.
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_866(
        &mut app,
        ALICE_866,
        None,
        ts,
        Some("\u{FFFC} secret"),
        Some(CAROL_UUID_866),
        vec![],
    );
    delete_862(&mut app, ALICE_866, ALICE_866, ts);
    let expected = vec![row_866(ALICE_866, "[deleted]", false, true)];

    name_carol_866(&mut app, "Carol");
    assert_eq!(live_rows_866(&app, ALICE_866, ts), expected);
    drop(app);
    assert_eq!(reloaded_rows_866(&db_path, ALICE_866, ts), expected);

    let mut fresh = restart_852(&db_path);
    name_carol_866(&mut fresh, "Caroline");
    assert_eq!(live_rows_866(&fresh, ALICE_866, ts), expected);
    drop(fresh);
    assert_eq!(reloaded_rows_866(&db_path, ALICE_866, ts), expected);
}

#[test]
fn legacy_rows_without_sender_id_keep_conversation_timestamp_matching() {
    // Rows from before the sender_id column (schema v6) can't be scoped to
    // an author, so they keep the old (conversation, timestamp) matching:
    // every legacy row at the timestamp changes, as before. A same-ms row
    // that does carry a sender_id is still left alone.
    let (app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    app.db
        .upsert_conversation(GROUP_866, "Group", true)
        .unwrap();
    for body in ["original", "[image: pic.png]"] {
        app.db
            .insert_message(
                GROUP_866,
                "Alice",
                "2023-11-14T22:13:20+00:00",
                body,
                false,
                None,
                ts,
            )
            .unwrap();
    }
    drop(app);
    let mut app = restart_852(&db_path);
    app.store
        .contact_names
        .insert(ALICE_866.to_string(), "Alice".to_string());
    group_text_866(&mut app, BOB_866, ts, "from bob");

    edit_862(&mut app, GROUP_866, ALICE_866, ts, "fixed");
    let expected = vec![
        row_866("", "fixed", true, false),
        row_866("", "fixed", true, false),
        row_866(BOB_866, "from bob", false, false),
    ];
    assert_eq!(live_rows_866(&app, GROUP_866, ts), expected);
    assert_eq!(reloaded_rows_866(&db_path, GROUP_866, ts), expected);

    delete_862(&mut app, GROUP_866, ALICE_866, ts);
    let expected = vec![
        row_866("", "[deleted]", true, true),
        row_866("", "[deleted]", true, true),
        row_866(BOB_866, "from bob", false, false),
    ];
    assert_eq!(live_rows_866(&app, GROUP_866, ts), expected);
    drop(app);
    assert_eq!(reloaded_rows_866(&db_path, GROUP_866, ts), expected);
}

// --- U6 (#640): incoming replay idempotency ---
//
// At-least-once delivery (reconnect replays, the native backend's ack
// window) must be safe: a replayed envelope may not duplicate rows or
// re-fire side effects. These lock the behavior end to end through
// handle_signal_event.

#[rstest]
fn replayed_incoming_message_is_fully_suppressed(mut app: App) {
    app.sync.active = false;
    let msg = make_msg_with_ts("+1", Some("hi"), None, false, 5_000);
    app.handle_signal_event(SignalEvent::MessageReceived(msg.clone()));
    assert_eq!(app.store.conversations["+1"].messages.len(), 1);
    assert_eq!(app.store.conversations["+1"].unread, 1);

    // Archive the conversation and put another on top of the sidebar so the
    // replay's suppressed side effects are observable.
    app.store.conversations.get_mut("+1").unwrap().archived = true;
    let other = make_msg_with_ts("+2", Some("yo"), None, false, 6_000);
    app.handle_signal_event(SignalEvent::MessageReceived(other));
    assert_eq!(app.store.conversation_order[0], "+2");

    // Replay the first envelope verbatim.
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    let conv = &app.store.conversations["+1"];
    assert_eq!(conv.messages.len(), 1, "no duplicate in-memory row");
    assert_eq!(conv.unread, 1, "no unread inflation on replay");
    assert!(
        conv.archived,
        "replay must not unarchive (#611 side effect)"
    );
    assert_eq!(
        app.store.conversation_order[0], "+2",
        "replay must not bump the conversation in the sidebar"
    );
    assert_eq!(
        app.db.load_messages_page("+1", 50, 0).unwrap().len(),
        1,
        "exactly one persisted row"
    );
}

#[rstest]
fn same_timestamp_distinct_senders_in_group_both_survive(mut app: App) {
    // Sender-chosen client clocks collide across senders routinely in a
    // group; the dedup key includes sender_id precisely so this is NOT a
    // duplicate (a wrong dedup is unrecoverable).
    let m1 = make_msg_with_ts("+1", Some("from alice"), Some("grp"), false, 7_000);
    let m2 = make_msg_with_ts("+2", Some("from bob"), Some("grp"), false, 7_000);
    app.handle_signal_event(SignalEvent::MessageReceived(m1));
    app.handle_signal_event(SignalEvent::MessageReceived(m2));
    assert_eq!(app.store.conversations["grp"].messages.len(), 2);
    assert_eq!(app.db.load_messages_page("grp", 50, 0).unwrap().len(), 2);
}

#[rstest]
fn attachment_message_rows_survive_and_replay_dedups(mut app: App) {
    // One incoming message = several rows (body + one per attachment), all
    // sharing (conv, sender_id, timestamp). entry_seq keeps them distinct
    // under the dedup index; a replayed envelope re-derives the same seqs
    // and every row conflict-skips.
    let mut msg = make_msg_with_ts("+1", Some("look at this"), None, false, 8_000);
    msg.attachments.push(Attachment {
        id: "att-1".to_string(),
        content_type: "application/pdf".to_string(),
        filename: Some("doc.pdf".to_string()),
        local_path: None,
        created_by_siggy: false,
        missing: None,
    });
    app.handle_signal_event(SignalEvent::MessageReceived(msg.clone()));
    assert_eq!(
        app.store.conversations["+1"].messages.len(),
        2,
        "body row + attachment row"
    );
    assert_eq!(app.db.load_messages_page("+1", 50, 0).unwrap().len(), 2);

    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert_eq!(app.store.conversations["+1"].messages.len(), 2);
    assert_eq!(app.db.load_messages_page("+1", 50, 0).unwrap().len(), 2);
}

#[rstest]
fn own_sync_echo_replay_inserts_once(mut app: App) {
    // The sync transcript of your own send (from another device) is an
    // outgoing-shaped row OUTSIDE the dedup index (#480 rewrites outgoing
    // timestamps); the app-level exists-check catches its replay instead.
    let mut echo = make_msg_with_ts("+10000000000", Some("sent elsewhere"), None, true, 9_000);
    echo.destination = Some("+2".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(echo.clone()));
    assert_eq!(app.store.conversations["+2"].messages.len(), 1);

    app.handle_signal_event(SignalEvent::MessageReceived(echo));
    assert_eq!(
        app.store.conversations["+2"].messages.len(),
        1,
        "replayed sync echo must not duplicate"
    );
    assert_eq!(app.db.load_messages_page("+2", 50, 0).unwrap().len(), 1);
}

/// Our own message, sent to Alice from another device.
fn own_echo_915(text: Option<&str>, photos: &[&str]) -> SignalMessage {
    let mut echo = make_msg_with_ts("+10000000000", text, None, true, T0_913);
    echo.destination = Some(OURS_915.conv().to_string());
    echo.attachments = photos.iter().map(|name| image_866(name)).collect();
    echo
}

/// The message's bodies, the same live and after a restart.
fn own_bodies_915(app: &App, db_path: &std::path::Path) -> Vec<String> {
    let bodies = |app: &App| -> Vec<String> {
        let messages = &app.store.conversations[OURS_915.conv()].messages;
        messages.iter().map(|m| m.body.clone()).collect()
    };
    let live = bodies(app);
    assert_eq!(bodies(&restart_852(db_path)), live, "after restart");
    live
}

/// The transcript of our own message is delivered again after the message
/// was edited or deleted: it is still the same message (#915).
#[rstest]
fn a_replayed_own_message_is_known_whatever_became_of_it(
    #[values(
        (Some("v0"), &[][..]),
        (Some("v0"), &["a.png", "b.png"][..]),
        (None, &["a.png", "b.png"][..])
    )]
    message: (Option<&str>, &[&str]),
    #[values("untouched", "edited", "deleted")] became: &str,
) {
    let (text, photos) = message;
    let (mut app, db_path) = app_914();
    let echo = own_echo_915(text, photos);
    app.handle_signal_event(SignalEvent::MessageReceived(echo.clone()));
    let rows = photos.len() + usize::from(text.is_some());
    assert_eq!(own_bodies_915(&app, &db_path).len(), rows);
    match became {
        "edited" => OURS_915.edit(&mut app, T0_913, T1_915),
        "deleted" => OURS_915.delete(&mut app, T0_913),
        _ => {}
    }
    let before = own_bodies_915(&app, &db_path);
    app.handle_signal_event(SignalEvent::MessageReceived(echo.clone()));
    assert_eq!(own_bodies_915(&app, &db_path), before);
    let mut app = restart_852(&db_path);
    app.handle_signal_event(SignalEvent::MessageReceived(echo));
    assert_eq!(own_bodies_915(&app, &db_path), before);
}

/// siggy stopped after storing the first row of our message. The transcript
/// comes again and brings the others, also if the text was edited since.
#[rstest]
fn a_replayed_own_message_brings_its_missing_rows(#[values(false, true)] edited: bool) {
    let (mut app, db_path) = app_914();
    app.handle_signal_event(SignalEvent::MessageReceived(own_echo_915(Some("v0"), &[])));
    if edited {
        OURS_915.edit(&mut app, T0_913, T1_915);
    }
    let whole = own_echo_915(Some("v0"), &["a.png", "b.png"]);
    app.handle_signal_event(SignalEvent::MessageReceived(whole));
    let text = if edited { "v1" } else { "v0" };
    assert_eq!(
        own_bodies_915(&app, &db_path),
        [text, "[image: a.png]", "[image: b.png]"]
    );
}

/// Rows from before schema v16 are not numbered.
#[test]
fn a_replayed_own_message_is_known_without_row_numbers() {
    let (mut app, db_path) = app_914();
    let echo = own_echo_915(Some("v0"), &["a.png", "b.png"]);
    app.handle_signal_event(SignalEvent::MessageReceived(echo.clone()));
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .execute("UPDATE messages SET entry_seq = 0", [])
        .unwrap();
    OURS_915.edit(&mut app, T0_913, T1_915);
    app.handle_signal_event(SignalEvent::MessageReceived(echo));
    assert_eq!(
        own_bodies_915(&app, &db_path),
        ["v1", "[image: a.png]", "[image: b.png]"]
    );
}

/// Two messages written here in the same millisecond (two auto-replies,
/// say) are two messages.
#[test]
fn messages_sent_here_in_one_millisecond_are_all_shown() {
    let (mut app, db_path) = app_914();
    app.handle_signal_event(SignalEvent::MessageReceived(own_echo_915(Some("v0"), &[])));
    let mut reply = msg_852(&app, OURS_915.conv(), T0_913).clone();
    reply.status = Some(MessageStatus::Sending);
    reply.timestamp_ms = T1_915;
    for body in ["one", "two"] {
        let reply = DisplayMessage {
            body: body.to_string(),
            ..reply.clone()
        };
        let added = app.on_message_added(OURS_915.conv(), reply, WireQuote::default(), 0);
        assert!(added.is_some(), "{body}");
    }
    assert_eq!(own_bodies_915(&app, &db_path), ["v0", "one", "two"]);
}

#[rstest]
fn replayed_message_does_not_refire_triggers(mut app: App) {
    app.store
        .contact_names
        .insert("+1".to_string(), "Alice".to_string());
    // The trigger engine's own rails (cooldown) are per-rule; the U6 newness
    // gate must stop a replayed envelope from even reaching evaluation.
    app.triggers = crate::trigger::TriggerEngine::from_toml_str(
        "[[trigger]]\nmatch = \"ping\"\nreply = \"pong\"\nrate_limit_secs = 0\n",
        0,
    );
    let msg = make_msg_with_ts("+1", Some("ping"), None, false, 10_000);
    app.handle_signal_event(SignalEvent::MessageReceived(msg.clone()));
    assert_eq!(app.pending.trigger_sends.len(), 1);

    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert_eq!(
        app.pending.trigger_sends.len(),
        1,
        "replay must not queue a second auto-reply"
    );
}

// --- KTD-6 late-contact-sync re-key (#642 U11 stage 3) ---
// A message can arrive before contact sync supplies the sender's number
// (the native engine hits this on every freshly linked device). The
// conversation keys by ACI uuid at that point; when the ContactList later
// maps that uuid to an E.164, the uuid conversation must fold into the
// number-keyed one or history splits across two sidebar entries.

const RACE_UUID: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const RACE_NUMBER: &str = "+15551234567";

fn uuid_keyed_message(ts_ms: i64, body: &str) -> SignalMessage {
    SignalMessage {
        source: RACE_UUID.to_string(),
        source_uuid: Some(RACE_UUID.to_string()),
        timestamp: chrono::DateTime::from_timestamp_millis(ts_ms).unwrap(),
        body: Some(body.to_string()),
        ..Default::default()
    }
}

fn race_contact() -> Contact {
    Contact {
        number: Some(RACE_NUMBER.to_string()),
        name: Some("Ada".to_string()),
        uuid: Some(RACE_UUID.to_string()),
        username: None,
        expiration_timer: None,
    }
}

#[rstest]
fn late_contact_sync_rekeys_uuid_conversation_to_e164() {
    let (mut app, db_path) = app_with_file_db();
    app.handle_signal_event(SignalEvent::MessageReceived(uuid_keyed_message(
        1_700_000_000_000,
        "arrived before sync",
    )));
    assert!(app.store.conversations.contains_key(RACE_UUID));
    let unread_before = app.store.conversations[RACE_UUID].unread;

    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));

    assert!(
        !app.store.conversations.contains_key(RACE_UUID),
        "uuid-keyed conversation must be retired"
    );
    let conv = &app.store.conversations[RACE_NUMBER];
    assert_eq!(conv.name, "Ada");
    assert_eq!(conv.messages.len(), 1);
    assert_eq!(conv.unread, unread_before, "unread survives the re-key");
    assert!(
        !app.store
            .conversation_order
            .iter()
            .any(|id| id == RACE_UUID),
        "sidebar order drops the retired key"
    );
    // What a restart would load: rows live under the E.164 key only.
    assert_eq!(reload_messages(&db_path, RACE_NUMBER).len(), 1);
    assert!(reload_messages(&db_path, RACE_UUID).is_empty());
}

#[rstest]
fn rekey_merges_into_existing_number_conversation_in_order() {
    let (mut app, db_path) = app_with_file_db();
    // The number-keyed conversation already exists (e.g. the user messaged
    // them on another device after sync partially landed)...
    let number_msg = SignalMessage {
        source: RACE_NUMBER.to_string(),
        timestamp: chrono::DateTime::from_timestamp_millis(1_700_000_000_500).unwrap(),
        body: Some("later, number-keyed".to_string()),
        ..Default::default()
    };
    app.handle_signal_event(SignalEvent::MessageReceived(number_msg));
    // ...and an EARLIER message had landed under the uuid key.
    app.handle_signal_event(SignalEvent::MessageReceived(uuid_keyed_message(
        1_700_000_000_000,
        "earlier, uuid-keyed",
    )));
    assert_eq!(
        app.store.conversations.len(),
        2,
        "history is split pre-sync"
    );

    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));

    assert_eq!(app.store.conversations.len(), 1, "split healed");
    let conv = &app.store.conversations[RACE_NUMBER];
    assert_eq!(conv.messages.len(), 2);
    assert_eq!(
        conv.messages[0].body, "earlier, uuid-keyed",
        "merged messages interleave chronologically"
    );
    assert_eq!(conv.messages[1].body, "later, number-keyed");
    assert_eq!(reload_messages(&db_path, RACE_NUMBER).len(), 2);
}

#[rstest]
fn rekey_follows_the_active_conversation() {
    let (mut app, _db_path) = app_with_file_db();
    app.handle_signal_event(SignalEvent::MessageReceived(uuid_keyed_message(
        1_700_000_000_000,
        "hi",
    )));
    app.active_conversation = Some(RACE_UUID.to_string());

    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));

    assert_eq!(
        app.active_conversation.as_deref(),
        Some(RACE_NUMBER),
        "the open chat must not dangle on a retired key"
    );
}

/// What the sidebar and the settings of a chat say, now and after a restart.
fn chat_state(app: &App, id: &str) -> (bool, i64, Option<MuteState>, usize, Vec<String>) {
    let chat = &app.store.conversations[id];
    let mute = app.active_mute(id, Utc::now()).copied();
    let order = app.store.conversation_order.clone();
    (
        chat.accepted,
        chat.expiration_timer,
        mute,
        chat.unread,
        order,
    )
}

/// The other id of a chat keeps what the user set for it.
#[rstest]
#[case::new_chat(false)]
#[case::both_exist(true)]
fn rekey_keeps_mute_timer_and_place(#[case] both: bool) {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .contact_names
        .insert(RACE_UUID.to_string(), "Ada".to_string());
    app.store
        .contact_names
        .insert("+1".to_string(), "Bo".to_string());
    let bo = make_msg_with_ts("+1", Some("hello"), None, false, 1_600_000_000_000);
    if both {
        let mut early = uuid_keyed_message(1_500_000_000_000, "number-keyed");
        (early.source, early.source_uuid) = (RACE_NUMBER.to_string(), None);
        app.store
            .contact_names
            .insert(RACE_NUMBER.to_string(), "Ada".to_string());
        app.handle_signal_event(SignalEvent::MessageReceived(early));
    }
    app.handle_signal_event(SignalEvent::MessageReceived(bo));
    let msg = uuid_keyed_message(1_700_000_000_000, "hi");
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    app.apply_mute(RACE_UUID, Some(MuteState::Permanent));
    let chat = app.store.conversations.get_mut(RACE_UUID).unwrap();
    chat.expiration_timer = 60;
    app.db.update_expiration_timer(RACE_UUID, 60).unwrap();

    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));

    let order = vec![RACE_NUMBER.to_string(), "+1".to_string()];
    let unread = if both { 2 } else { 1 };
    let expected = (true, 60, Some(MuteState::Permanent), unread, order);
    assert_eq!(chat_state(&app, RACE_NUMBER), expected);
    assert_eq!(chat_state(&restart_852(&db_path), RACE_NUMBER), expected);
    assert!(!app.muted_conversations.contains_key(RACE_UUID));
}

/// Of two mutes the longer one stays.
#[rstest]
#[case(None, Some(5), Some(5))]
#[case(Some(5), None, Some(5))]
#[case(Some(5), Some(9), Some(9))]
#[case(Some(9), Some(5), Some(9))]
#[case(Some(0), Some(5), Some(0))]
#[case(Some(5), Some(0), Some(0))]
#[case(None, Some(-5), None)]
#[case(None, None, None)]
fn rekey_keeps_the_longer_mute(
    #[case] number: Option<i64>,
    #[case] uuid: Option<i64>,
    #[case] kept: Option<i64>,
) {
    // Hours from now, 0 for good.
    let now = DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap();
    let mute = |hours: i64| match hours {
        0 => MuteState::Permanent,
        hours => MuteState::Until(now + chrono::Duration::hours(hours)),
    };
    let (mut app, db_path) = app_with_file_db();
    for (id, hours) in [(RACE_NUMBER, number), (RACE_UUID, uuid)] {
        app.store
            .get_or_create_conversation(id, "Ada", false, &app.db);
        app.apply_mute(id, hours.map(mute));
    }
    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));
    for app in [&app, &restart_852(&db_path)] {
        assert_eq!(
            app.active_mute(RACE_NUMBER, now).copied(),
            kept.map(mute),
            "{number:?} {uuid:?}"
        );
    }
}

/// Learning someone's number doesn't accept their request, or they would see
/// it as read. Being a contact with a name does.
#[rstest]
#[case::no_name(None, false)]
#[case::contact(Some("Ada"), true)]
fn rekey_does_not_accept_a_request(#[case] name: Option<&str>, #[case] accepted: bool) {
    let (mut app, db_path) = app_with_file_db();
    let msg = uuid_keyed_message(1_700_000_000_000, "hi");
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(!app.store.conversations[RACE_UUID].accepted);
    let contact = Contact {
        name: name.map(str::to_string),
        ..race_contact()
    };
    app.handle_signal_event(SignalEvent::ContactList(vec![contact]));
    for app in [&app, &restart_852(&db_path)] {
        assert_eq!(app.store.conversations[RACE_NUMBER].accepted, accepted);
    }
}

/// A request under the number, and the accepted chat under the uuid.
#[rstest]
fn rekey_into_a_request_accepts_it_for_good() {
    let (mut app, db_path) = app_with_file_db();
    for id in [RACE_NUMBER, RACE_UUID] {
        app.store
            .get_or_create_conversation(id, "Ada", false, &app.db);
    }
    let request = app.store.conversations.get_mut(RACE_NUMBER).unwrap();
    request.accepted = false;
    app.db.update_accepted(RACE_NUMBER, false).unwrap();
    let contact = Contact {
        name: None,
        ..race_contact()
    };
    app.handle_signal_event(SignalEvent::ContactList(vec![contact]));
    for app in [&app, &restart_852(&db_path)] {
        assert!(app.store.conversations[RACE_NUMBER].accepted);
    }
}

/// #1020: an archived chat stays archived, unless the other one was in the list.
#[rstest]
#[case::only_uuid(None, true, true)]
#[case::both(Some(true), true, true)]
#[case::number_in_list(Some(false), true, false)]
#[case::uuid_in_list(Some(true), false, false)]
#[case::none(None, false, false)]
fn rekey_keeps_the_archive(
    #[case] number: Option<bool>,
    #[case] uuid: bool,
    #[case] archived: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    for (id, state) in [(RACE_NUMBER, number), (RACE_UUID, Some(uuid))] {
        let Some(state) = state else { continue };
        app.store
            .get_or_create_conversation(id, "Ada", false, &app.db);
        app.store.conversations.get_mut(id).unwrap().archived = state;
        app.db.set_archived(id, state).unwrap();
    }
    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));
    for app in [&app, &restart_852(&db_path)] {
        assert_eq!(app.store.conversations[RACE_NUMBER].archived, archived);
    }
}

/// Unread messages stay unread, whichever chat was read. There is one marker
/// for both, so a read message after the first unread one counts again.
#[rstest]
#[case::uuid_read(RACE_UUID, 0, 4)]
#[case::number_read(RACE_NUMBER, 1, 3)]
fn rekey_loses_no_unread_message(
    #[case] read: &str,
    #[case] first_unread: i64,
    #[case] unread: usize,
) {
    let (mut app, db_path) = app_with_file_db();
    for (i, id) in [RACE_NUMBER, RACE_UUID, RACE_NUMBER, RACE_UUID]
        .into_iter()
        .enumerate()
    {
        app.store
            .contact_names
            .insert(id.to_string(), "Ada".to_string());
        let mut msg = uuid_keyed_message(1_700_000_000_000 + i as i64, "hi");
        msg.source = id.to_string();
        msg.source_uuid = None;
        app.handle_signal_event(SignalEvent::MessageReceived(msg));
    }
    app.join_conversation(read);
    app.join_conversation("+1");
    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));

    for app in [&app, &restart_852(&db_path)] {
        let chat = &app.store.conversations[RACE_NUMBER];
        assert_eq!(chat.unread, unread);
        let first = &chat.messages[app.store.last_read_index[RACE_NUMBER]];
        assert_eq!(first.timestamp_ms - 1_700_000_000_000, first_unread);
    }
}

/// A prompt that was opened on one chat doesn't delete the bigger one that it
/// becomes part of.
#[rstest]
#[case::command(OverlayKind::DeleteConversationConfirm, 'y', true)]
#[case::request(OverlayKind::MessageRequest, 'd', true)]
#[case::same_chat(OverlayKind::DeleteConversationConfirm, 'y', false)]
fn rekey_closes_a_delete_prompt(
    #[case] prompt: OverlayKind,
    #[case] yes: char,
    #[case] both: bool,
) {
    let (mut app, db_path) = app_with_file_db();
    if both {
        let mut old = uuid_keyed_message(1_600_000_000_000, "history");
        (old.source, old.source_uuid) = (RACE_NUMBER.to_string(), None);
        app.handle_signal_event(SignalEvent::MessageReceived(old));
    }
    let new = uuid_keyed_message(1_700_000_000_000, "hi");
    app.handle_signal_event(SignalEvent::MessageReceived(new));
    app.join_conversation(RACE_UUID);
    app.close_overlay();
    app.open_overlay(prompt);

    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));
    assert_eq!(app.is_overlay(prompt), !both);
    if both {
        assert!(app.status_message.contains("merged"));
    }
    if app.has_overlay() {
        app.handle_overlay_key(KeyCode::Char(yes));
    }
    let left = if both { 2 } else { 0 };
    let fresh = restart_852(&db_path);
    let chat = fresh.store.conversations.get(RACE_NUMBER);
    assert_eq!(chat.map_or(0, |chat| chat.messages.len()), left);
}

/// Votes move with their poll. If one person voted under both ids, the vote
/// under the number stays.
#[rstest]
fn rekey_keeps_poll_votes() {
    let (mut app, db_path) = app_with_file_db();
    for (id, voter, option) in [
        (RACE_UUID, "+1", 0),
        (RACE_UUID, "+2", 0),
        (RACE_NUMBER, "+2", 1),
    ] {
        app.store
            .get_or_create_conversation(id, "Ada", false, &app.db);
        let vote = crate::signal::types::PollVote {
            voter: voter.to_string(),
            voter_name: None,
            option_indexes: vec![option],
            vote_count: 1,
        };
        app.db.upsert_poll_vote(id, 5, &vote).unwrap();
    }
    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));
    let fresh = restart_852(&db_path);
    let votes = fresh.db.load_poll_votes(RACE_NUMBER, 5).unwrap();
    let mut votes: Vec<_> = votes
        .iter()
        .map(|v| (v.voter.as_str(), v.option_indexes[0]))
        .collect();
    votes.sort_unstable();
    assert_eq!(votes, [("+1", 0), ("+2", 1)]);
    assert!(fresh.db.load_poll_votes(RACE_UUID, 5).unwrap().is_empty());
}

/// In tmux siggy can't know what the terminal has, so it sends images again
/// after a chat switch.
#[rstest]
#[case::terminal(false)]
#[case::tmux(true)]
fn a_chat_switch_sends_images_again_in_tmux(mut app: App, #[case] in_tmux: bool) {
    app.image.in_tmux = in_tmux;
    app.image.kitty_sent.insert(1, 10, 5);
    app.join_conversation("+1");
    assert_eq!(app.image.kitty_sent.show(1, 10, 5), !in_tmux);
}

/// All of the older messages can still be paged in.
#[rstest]
fn rekey_can_still_load_older_messages() {
    let (mut app, db_path) = app_with_file_db();
    app.db.upsert_conversation(RACE_UUID, "Ada", false).unwrap();
    app.db
        .upsert_conversation(RACE_NUMBER, "Ada", false)
        .unwrap();
    for i in 0..250_i64 {
        let ts = 1_700_000_000_000 + i;
        let id = if i % 10 == 0 { RACE_NUMBER } else { RACE_UUID };
        let time = DateTime::from_timestamp_millis(ts).unwrap().to_rfc3339();
        app.db
            .insert_message(id, "Ada", &time, &i.to_string(), false, None, ts)
            .unwrap();
    }
    app = restart_852(&db_path);
    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));
    app.join_conversation(RACE_NUMBER);
    for _ in 0..4 {
        app.load_more_messages();
    }
    let messages = &app.store.conversations[RACE_NUMBER].messages;
    let bodies: Vec<&str> = messages.iter().map(|m| m.body.as_str()).collect();
    let all: Vec<String> = (0..250).map(|i| i.to_string()).collect();
    assert_eq!(bodies, all);
}

#[rstest]
fn contact_sync_without_prior_uuid_conversation_rekeys_nothing(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));
    assert!(
        app.store.conversations.is_empty(),
        "re-key never conjures conversations from nothing"
    );
}

// --- #748: demo conversations must exist in the DB ---

#[rstest]
fn demo_conversations_are_persisted_to_db(mut app: App) {
    app.is_demo = true;
    app.populate_demo_data(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());

    let in_db: std::collections::HashSet<String> = app
        .db
        .load_conversations(0)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    for id in &app.store.conversation_order {
        assert!(in_db.contains(id), "demo conversation {id} missing from DB");
    }
}

#[rstest]
fn demo_send_does_not_raise_db_error(mut app: App) {
    app.is_demo = true;
    app.populate_demo_data(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
    let conv_id = app.active_conversation.clone().expect("demo opens a chat");

    app.input.buffer = "hello".to_string();
    app.input.cursor = app.input.buffer.len();
    let req = app.handle_input();

    assert!(matches!(req, Some(SendRequest::Message { .. })));
    assert!(
        !app.status_message.contains("DB error"),
        "unexpected status: {}",
        app.status_message
    );
    let last = app.store.conversations[&conv_id].messages.last().unwrap();
    assert_eq!(last.body, "hello");
}

// --- #750: paste temp dir must not leak ---

#[rstest]
fn app_new_does_not_create_paste_temp_dir(app: App) {
    assert!(
        !app.paste_temp_path.exists(),
        "App::new must not create {} eagerly",
        app.paste_temp_path.display()
    );
}

#[rstest]
fn dropping_app_removes_paste_temp_dir_and_files(mut app: App) {
    let img_data = arboard::ImageData {
        width: 1,
        height: 1,
        bytes: std::borrow::Cow::Owned(vec![255, 0, 0, 255]),
    };
    app.active_conversation = Some("test-conv".to_string());
    app.handle_clipboard_image(img_data);
    let file = app
        .pending_attachment
        .clone()
        .expect("paste attaches a file");
    let dir = app.paste_temp_path.to_path_buf();
    assert!(file.exists() && file.starts_with(&dir));

    drop(app);

    assert!(!dir.exists(), "{} should be removed on drop", dir.display());
}

// --- #733: emoji picker Esc/Enter/Tab ---

/// Route a key press exactly like the main loop does: global keybindings
/// first, then the active overlay if the global layer didn't consume it.
fn press_key(app: &mut App, modifiers: KeyModifiers, code: KeyCode) -> Option<SendRequest> {
    if app.handle_global_key(modifiers, code) {
        return None;
    }
    app.handle_overlay_key(code).1
}

/// Two conversations with +1 active, so a conversation switch is observable.
fn two_conversations(app: &mut App) {
    app.store
        .get_or_create_conversation("+1", "Alice", false, &app.db);
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.active_conversation = Some("+1".to_string());
}

fn open_input_emoji_picker(app: &mut App) {
    app.emoji_picker
        .open(crate::domain::EmojiPickerSource::Input, None);
    app.open_overlay(OverlayKind::EmojiPicker);
}

#[rstest]
fn emoji_picker_esc_closes_input_picker(mut app: App) {
    open_input_emoji_picker(&mut app);
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Esc);
    assert!(!app.is_overlay(OverlayKind::EmojiPicker));
    assert!(!app.has_overlay());
}

#[rstest]
fn emoji_picker_enter_inserts_and_closes(mut app: App) {
    open_input_emoji_picker(&mut app);
    let expected = app
        .emoji_picker
        .selected_emoji()
        .expect("first category has emoji")
        .to_string();
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Enter);
    assert_eq!(app.input.buffer, expected);
    assert_eq!(app.input.cursor, expected.len());
    assert!(!app.is_overlay(OverlayKind::EmojiPicker));
    assert!(!app.has_overlay());
}

#[rstest]
fn emoji_picker_tab_cycles_category_not_conversation(mut app: App) {
    two_conversations(&mut app);
    open_input_emoji_picker(&mut app);
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Tab);
    assert_eq!(app.emoji_picker.category_index, 1);
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
    assert!(app.is_overlay(OverlayKind::EmojiPicker));
}

#[rstest]
fn emoji_picker_backtab_cycles_category_not_conversation(mut app: App) {
    two_conversations(&mut app);
    open_input_emoji_picker(&mut app);
    press_key(&mut app, KeyModifiers::SHIFT, KeyCode::BackTab);
    assert_eq!(
        app.emoji_picker.category_index,
        crate::domain::CATEGORIES.len() - 1
    );
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
    assert!(app.is_overlay(OverlayKind::EmojiPicker));
}

#[rstest]
fn tab_without_overlay_switches_conversation(mut app: App) {
    two_conversations(&mut app);
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Tab);
    assert_eq!(app.active_conversation.as_deref(), Some("+2"));
    press_key(&mut app, KeyModifiers::SHIFT, KeyCode::BackTab);
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
}

#[rstest]
fn tab_switches_past_message_request_overlay(mut app: App) {
    // MessageRequest auto-opens on unaccepted conversations; it must not
    // trap Tab/Shift+Tab cycling (#733 design decision).
    two_conversations(&mut app);
    app.store.conversations.get_mut("+2").unwrap().accepted = false;
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Tab);
    assert_eq!(app.active_conversation.as_deref(), Some("+2"));
    assert!(app.is_overlay(OverlayKind::MessageRequest));
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Tab);
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
    assert!(!app.has_overlay());
    press_key(&mut app, KeyModifiers::SHIFT, KeyCode::BackTab);
    assert!(app.is_overlay(OverlayKind::MessageRequest));
    press_key(&mut app, KeyModifiers::SHIFT, KeyCode::BackTab);
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
}

#[rstest]
fn tab_in_settings_toggles_setting_not_conversation(mut app: App) {
    two_conversations(&mut app);
    app.open_overlay(OverlayKind::Settings);
    app.settings_overlay.index = 0;
    let before = (SETTINGS[0].get)(&app);
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Tab);
    assert_eq!(
        (SETTINGS[0].get)(&app),
        !before,
        "Tab must toggle the setting"
    );
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
    assert!(app.is_overlay(OverlayKind::Settings));
}

#[rstest]
fn tab_switches_and_clears_sidebar_filter(mut app: App) {
    // Documented (#240): Tab/Shift+Tab switching clears the sidebar filter.
    two_conversations(&mut app);
    for (modifiers, code, expected) in [
        (KeyModifiers::NONE, KeyCode::Tab, "+2"),
        (KeyModifiers::SHIFT, KeyCode::BackTab, "+1"),
    ] {
        app.open_overlay(OverlayKind::SidebarFilter);
        app.sidebar_filter.query = "b".to_string();
        press_key(&mut app, modifiers, code);
        assert_eq!(app.active_conversation.as_deref(), Some(expected));
        assert!(!app.is_overlay(OverlayKind::SidebarFilter));
        assert!(app.sidebar_filter.query.is_empty());
    }
}

#[rstest]
fn reaction_emoji_picker_esc_returns_to_reaction_picker(mut app: App) {
    app.open_overlay(OverlayKind::ReactionPicker);
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Char('e'));
    assert!(app.is_overlay(OverlayKind::EmojiPicker));
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Esc);
    assert!(app.is_overlay(OverlayKind::ReactionPicker));
}

#[rstest]
fn reaction_emoji_picker_enter_closes(mut app: App) {
    app.open_overlay(OverlayKind::ReactionPicker);
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Char('e'));
    press_key(&mut app, KeyModifiers::NONE, KeyCode::Enter);
    assert!(!app.has_overlay());
}

// --- Manual update check (#753): fake fetchers only, never the network ---

mod update_check_tests {
    use super::*;
    use crate::config::InstallMethodSetting;
    use crate::update_check::{CHECKING_MESSAGE, DISABLED_MESSAGE, FetchError, Fetcher};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    const CURRENT: &str = env!("CARGO_PKG_VERSION");

    fn release_json(tag: &str) -> String {
        format!(
            r#"{{"tag_name":"{tag}","html_url":"https://github.com/johnsideserf/siggy/releases/tag/{tag}"}}"#
        )
    }

    /// Fake fetcher returning `result`, plus a count of how often it ran.
    fn counting_fetcher(result: Result<String, FetchError>) -> (Fetcher, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let fetcher: Fetcher = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            result.clone()
        });
        (fetcher, calls)
    }

    fn install_fake(app: &mut App, result: Result<String, FetchError>) -> Arc<AtomicUsize> {
        let (fetcher, calls) = counting_fetcher(result);
        app.media.update_check.fetcher = fetcher;
        // Fixed method so the upgrade command is deterministic.
        app.media.update_check.install_method = InstallMethodSetting::Brew;
        calls
    }

    fn wait_for_check(app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !app.poll_update_check() {
            assert!(Instant::now() < deadline, "update check never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn run_update_command(app: &mut App) {
        app.input.buffer = "/update".to_string();
        app.input.cursor = app.input.buffer.len();
        app.handle_input();
    }

    #[rstest]
    fn up_to_date_via_command_opens_about(mut app: App) {
        let calls = install_fake(&mut app, Ok(release_json(&format!("v{CURRENT}"))));
        run_update_command(&mut app);
        assert!(app.is_overlay(OverlayKind::About));
        assert_eq!(app.status_message, CHECKING_MESSAGE);
        assert!(app.media.update_check.is_checking());

        wait_for_check(&mut app);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            app.status_message,
            format!("You're up to date (v{CURRENT})")
        );
        let Some(Ok(report)) = &app.media.update_check.result else {
            panic!("expected a report");
        };
        assert!(!report.update_available());
        assert_eq!(
            report.detection_line,
            "install_method set in config (\"brew\")"
        );
        assert!(app.is_overlay(OverlayKind::About));
    }

    #[rstest]
    fn newer_release_via_about_key(mut app: App) {
        let calls = install_fake(&mut app, Ok(release_json("v999.0.0")));
        app.open_overlay(OverlayKind::About);
        press_key(&mut app, KeyModifiers::NONE, KeyCode::Char('u'));
        assert!(app.is_overlay(OverlayKind::About), "u must not close About");
        assert_eq!(app.status_message, CHECKING_MESSAGE);

        wait_for_check(&mut app);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            app.status_message,
            format!("v999.0.0 available (you have v{CURRENT})")
        );
        let Some(Ok(report)) = &app.media.update_check.result else {
            panic!("expected a report");
        };
        assert!(report.update_available());
        assert_eq!(
            report.release_url,
            "https://github.com/johnsideserf/siggy/releases/tag/v999.0.0"
        );
        assert_eq!(
            app.media.update_check.copy_text(),
            Some("brew upgrade siggy")
        );
        assert!(app.is_overlay(OverlayKind::About));

        // Any other key still closes About.
        press_key(&mut app, KeyModifiers::NONE, KeyCode::Char('x'));
        assert!(!app.has_overlay());
    }

    #[rstest]
    #[case(Err(FetchError::RateLimited), "rate limit")]
    #[case(Err(FetchError::Offline("connection failed".into())), "offline")]
    #[case(Ok("<html>".to_string()), "unexpected response")]
    fn errors_give_a_one_line_status(
        mut app: App,
        #[case] fetched: Result<String, FetchError>,
        #[case] needle: &str,
    ) {
        install_fake(&mut app, fetched);
        app.check_for_updates(true);
        wait_for_check(&mut app);
        assert!(
            app.status_message.starts_with("Update check failed"),
            "{}",
            app.status_message
        );
        assert!(
            app.status_message.contains(needle),
            "{}",
            app.status_message
        );
        assert!(!app.status_message.contains('\n'));
        assert!(matches!(app.media.update_check.result, Some(Err(_))));
        assert_eq!(app.media.update_check.copy_text(), None);
        // `c` without a successful result just closes the overlay.
        press_key(&mut app, KeyModifiers::NONE, KeyCode::Char('c'));
        assert!(!app.has_overlay());
    }

    #[rstest]
    fn auto_detection_line_is_reported(mut app: App) {
        install_fake(&mut app, Ok(release_json("v999.0.0")));
        app.media.update_check.install_method = InstallMethodSetting::Auto;
        app.check_for_updates(false);
        assert!(!app.has_overlay());
        wait_for_check(&mut app);
        let Some(Ok(report)) = &app.media.update_check.result else {
            panic!("expected a report");
        };
        assert!(
            report.detection_line.starts_with("Detected: ")
                || report
                    .detection_line
                    .starts_with("Couldn't detect your install method"),
            "{}",
            report.detection_line
        );
    }

    #[rstest]
    fn disabled_hides_and_blocks_everything(mut app: App) {
        let calls = install_fake(&mut app, Ok(release_json("v999.0.0")));
        app.media.update_check.enabled = false;

        run_update_command(&mut app);
        assert_eq!(app.status_message, DISABLED_MESSAGE);
        assert!(
            !app.has_overlay(),
            "/update must not open About when disabled"
        );

        app.open_overlay(OverlayKind::About);
        press_key(&mut app, KeyModifiers::NONE, KeyCode::Char('u'));
        assert!(!app.has_overlay(), "u is just 'any key' when disabled");
        assert!(!app.media.update_check.is_checking());

        // Hidden from autocomplete...
        app.input.buffer = "/up".to_string();
        app.input.cursor = 3;
        app.update_autocomplete();
        let visible: Vec<&str> = app
            .autocomplete
            .command_candidates
            .iter()
            .map(|&i| crate::input::COMMANDS[i].name)
            .collect();
        assert!(!visible.contains(&"/update"), "{visible:?}");
        // ...and from the palette.
        app.palette.query = "update".to_string();
        app.refresh_palette_filter();
        assert!(!app.palette.filtered.iter().any(|item| matches!(
            item,
            PaletteItem::Command { name, .. } if *name == "/update"
        )));

        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[rstest]
    fn enabled_shows_in_autocomplete_and_palette(mut app: App) {
        app.input.buffer = "/upd".to_string();
        app.input.cursor = 4;
        app.update_autocomplete();
        assert!(
            app.autocomplete
                .command_candidates
                .iter()
                .any(|&i| crate::input::COMMANDS[i].name == "/update")
        );
        app.palette.query = "update".to_string();
        app.refresh_palette_filter();
        assert!(app.palette.filtered.iter().any(|item| matches!(
            item,
            PaletteItem::Command { name, .. } if *name == "/update"
        )));
    }

    #[test]
    fn construction_and_startup_never_fetch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        let db = Database::open_in_memory().unwrap();
        let mut app = App::new("+10000000000".to_string(), db, &config_path);
        // App::new spawned nothing: the default (real) fetcher was never run.
        assert!(!app.media.update_check.is_checking());
        assert!(app.media.update_check.result.is_none());

        let (fetcher, calls) = counting_fetcher(Ok(release_json("v999.0.0")));
        app.media.update_check.fetcher = fetcher;

        // The startup steps run_app performs on App, then a burst of normal
        // backend events, main-loop polls and a rendered frame.
        let config = crate::config::Config::default();
        app.apply_settings_from_config(&config);
        app.media.update_check.enabled = config.update_check;
        app.media.update_check.install_method = config.install_method;
        app.load_from_db().unwrap();
        app.set_connected();
        app.handle_signal_event(SignalEvent::ContactList(vec![]));
        app.handle_signal_event(SignalEvent::GroupList(vec![]));
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        for _ in 0..3 {
            assert!(!app.poll_update_check());
            assert!(!app.poll_preview_fetch());
            terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        }
        // Opening and closing About (without `u`) doesn't check either.
        app.open_overlay(OverlayKind::About);
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        press_key(&mut app, KeyModifiers::NONE, KeyCode::Esc);

        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(!app.media.update_check.is_checking());
        assert!(app.media.update_check.result.is_none());
    }
}

// --- #787: attachment files of expired / remotely deleted messages ---
//
// siggy deletes the copy it made in download_dir when a disappearing
// message expires or its sender remotely deletes it. Only files siggy itself
// copied for that message (provenance, `attachment_files`) are candidates;
// a file outside download_dir or still referenced by a surviving message is
// kept. "Delete for me" keeps the file.

mod attachment_cleanup_787 {
    use super::*;
    use crate::signal::types::LinkPreview;
    use crate::test_support::test_tempdir;

    /// Receive a message from "+1" at `ts` through the real event path.
    /// `files` are attachments as `(path, created_by_siggy)`; `preview` is an
    /// optional link-preview image the same way; `expires` is the
    /// disappearing timer in seconds (0 = none).
    pub(super) fn receive(
        app: &mut App,
        ts: i64,
        body: Option<&str>,
        files: &[(&Path, bool)],
        preview: Option<(&Path, bool)>,
        expires: i64,
    ) {
        let mut m = make_msg_with_ts("+1", body, None, false, ts);
        m.source_name = Some("Alice".to_string());
        m.expires_in_seconds = expires;
        m.attachments = files
            .iter()
            .enumerate()
            .map(|(i, (p, created))| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                let content_type = if name.ends_with(".png") {
                    "image/png"
                } else {
                    "application/pdf"
                };
                Attachment {
                    id: format!("att{i}"),
                    content_type: content_type.to_string(),
                    filename: Some(name),
                    local_path: Some(path_str(p)),
                    created_by_siggy: *created,
                    missing: None,
                }
            })
            .collect();
        m.previews = preview
            .map(|(p, created)| LinkPreview {
                url: "https://example.com".to_string(),
                title: Some("Example".to_string()),
                description: None,
                image_path: Some(path_str(p)),
                image_created_by_siggy: created,
            })
            .into_iter()
            .collect();
        app.handle_signal_event(SignalEvent::MessageReceived(m));
    }

    /// Run the message at `ts` in "+1" past its timer, in the DB and in
    /// memory, without waiting.
    pub(super) fn expire_now(app: &mut App, ts: i64) {
        app.db.backdate_expiration("+1", ts).unwrap();
        if let Some(conv) = app.store.conversations.get_mut("+1") {
            for m in conv.messages.iter_mut().filter(|m| m.timestamp_ms == ts) {
                m.expiration_start_ms = 1;
            }
        }
    }

    pub(super) fn remote_delete(app: &mut App, sender: &str, ts: i64) {
        app.handle_signal_event(SignalEvent::RemoteDeleteReceived {
            conv_id: "+1".to_string(),
            sender: sender.to_string(),
            target_timestamp: ts,
        });
    }

    /// Same shape `path_to_file_uri` writes into attachment bodies.
    fn file_uri(p: &Path) -> String {
        let s = p.to_string_lossy().replace('\\', "/");
        if s.starts_with('/') {
            format!("file://{s}")
        } else {
            format!("file:///{s}")
        }
    }

    pub(super) fn put_file(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, b"data").unwrap();
        p
    }

    pub(super) fn path_str(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    /// Point the app's download dir at a fresh temp dir.
    pub(super) fn with_download_dir(app: &mut App) -> PathBuf {
        let dl = test_tempdir();
        app.media.download_dir = dl.clone();
        dl
    }

    /// Persist one long-expired row directly (no in-memory copy).
    pub(super) fn insert_expired_row(app: &App, conv: &str, ts: i64, body: &str) {
        app.db
            .insert_message_full(
                conv,
                "Alice",
                "2025-01-01T00:00:00Z",
                body,
                false,
                None,
                ts,
                "+1",
                None,
                None,
                None,
                1,
                1,
                0,
                &[],
                false,
            )
            .unwrap();
    }

    pub(super) fn image_body(p: &Path) -> String {
        let name = p.file_name().unwrap().to_string_lossy();
        format!("[image: {name}]({})", file_uri(p))
    }

    #[rstest]
    fn expired_image_file_is_deleted(mut app: App) {
        let dl = with_download_dir(&mut app);
        let img = put_file(&dl, "a.png");
        let ts = 1_700_000_001_000;
        receive(&mut app, ts, None, &[(&img, true)], None, 60);
        assert_eq!(
            app.db.attachment_file_owner(&path_str(&img)),
            Some(("+1".to_string(), ts)),
            "provenance recorded on receive"
        );
        expire_now(&mut app, ts);

        assert!(app.sweep_expired_messages());

        assert!(!img.exists(), "expired attachment copy must be deleted");
        assert_eq!(app.db.attachment_file_owner(&path_str(&img)), None);
    }

    #[rstest]
    fn startup_sweep_deletes_db_only_expired_row_and_file(mut app: App) {
        let dl = with_download_dir(&mut app);
        let img = put_file(&dl, "old.png");
        app.db.upsert_conversation("+1", "Alice", false).unwrap();
        insert_expired_row(&app, "+1", 1000, &image_body(&img));
        app.db
            .record_attachment_files("+1", 1000, &[path_str(&img)])
            .unwrap();
        assert_eq!(app.expiring_msg_count, 0);

        app.load_from_db().unwrap();

        assert!(!img.exists(), "file of a row that expired while closed");
        assert!(
            app.db.load_messages_page("+1", 10, 0).unwrap().is_empty(),
            "expired row is purged"
        );
    }

    #[rstest]
    fn expired_link_preview_image_is_deleted(mut app: App) {
        let dl = with_download_dir(&mut app);
        let thumb = put_file(&dl, "preview.jpg");
        let ts = 1_700_000_002_000;
        receive(
            &mut app,
            ts,
            Some("look https://example.com"),
            &[],
            Some((&thumb, true)),
            60,
        );
        expire_now(&mut app, ts);

        app.sweep_expired_messages();

        assert!(!thumb.exists(), "link-preview image must be deleted");
    }

    /// One file, two messages: A copied it (owner), B reused it (#793).
    /// Returns (file, ts_a, ts_b).
    fn shared_file_setup(app: &mut App) -> (PathBuf, i64, i64) {
        let dl = with_download_dir(app);
        let img = put_file(&dl, "same.png");
        let (ts_a, ts_b) = (1_700_000_003_000, 1_700_000_003_500);
        receive(app, ts_a, None, &[(&img, true)], None, 60);
        receive(app, ts_b, None, &[(&img, false)], None, 60);
        (img, ts_a, ts_b)
    }

    #[rstest]
    fn shared_file_is_kept_until_the_owner_expires_last(mut app: App) {
        let (img, ts_a, ts_b) = shared_file_setup(&mut app);

        expire_now(&mut app, ts_b);
        app.sweep_expired_messages();
        assert!(img.exists(), "the reuser expiring never deletes the file");

        expire_now(&mut app, ts_a);
        app.sweep_expired_messages();
        assert!(!img.exists(), "owner expired and no reference is left");
    }

    /// Guard (conservative until #793): when the owner expires while
    /// another message still uses the file, the file is kept, and the
    /// reuser (no provenance) never deletes it later either.
    #[rstest]
    fn shared_file_is_kept_when_the_owner_expires_first(mut app: App) {
        let (img, ts_a, ts_b) = shared_file_setup(&mut app);

        expire_now(&mut app, ts_a);
        app.sweep_expired_messages();
        assert!(img.exists(), "still referenced by the second message");

        expire_now(&mut app, ts_b);
        app.sweep_expired_messages();
        assert!(img.exists(), "the reuser has no provenance");
    }

    /// Guard (conservative until #793): the owner is remote-deleted by its
    /// author while another message still uses the file, so it is kept.
    #[rstest]
    fn shared_file_is_kept_when_the_owner_is_remote_deleted(mut app: App) {
        let (img, ts_a, ts_b) = shared_file_setup(&mut app);

        remote_delete(&mut app, "+1", ts_a);

        assert!(img.exists(), "still referenced by the second message");
        assert_eq!(
            app.db.attachment_file_owner(&path_str(&img)),
            None,
            "the owner's provenance row was consumed"
        );
        assert!(
            !app.store.conversations["+1"]
                .messages
                .iter()
                .find(|m| m.timestamp_ms == ts_b)
                .unwrap()
                .is_deleted,
            "the second message is untouched"
        );
    }

    /// Guard: provenance pointing outside download_dir never deletes.
    #[rstest]
    fn expired_provenance_outside_download_dir_keeps_file(mut app: App) {
        let _dl = with_download_dir(&mut app);
        let elsewhere = test_tempdir();
        let original = put_file(&elsewhere, "mine.pdf");
        let ts = 1_700_000_004_000;
        receive(&mut app, ts, None, &[(&original, true)], None, 60);
        expire_now(&mut app, ts);

        app.sweep_expired_messages();

        assert!(original.exists(), "the user's own file must survive");
    }

    /// Guard: a symlink inside download_dir is judged by its target.
    #[cfg(unix)]
    #[rstest]
    fn symlink_in_download_dir_does_not_delete_its_target(mut app: App) {
        let dl = with_download_dir(&mut app);
        let elsewhere = test_tempdir();
        let target = put_file(&elsewhere, "secret.png");
        let link = dl.join("link.png");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let ts = 1_700_000_004_500;
        receive(&mut app, ts, None, &[(&link, true)], None, 60);
        expire_now(&mut app, ts);

        app.sweep_expired_messages();

        assert!(target.exists(), "symlink target outside download_dir kept");
    }

    /// Text + two images + a link preview from "+1" at `ts`, all copied by
    /// siggy into `dl`. Returns the file paths.
    fn receive_text_and_two_images(app: &mut App, dl: &Path, ts: i64) -> Vec<PathBuf> {
        let a = put_file(dl, "one.png");
        let b = put_file(dl, "two.png");
        let thumb = put_file(dl, "thumb.jpg");
        receive(
            app,
            ts,
            Some("look https://example.com"),
            &[(&a, true), (&b, true)],
            Some((&thumb, true)),
            0,
        );
        vec![a, b, thumb]
    }

    #[rstest]
    fn remote_delete_by_author_clears_all_rows_and_files(mut app: App) {
        let dl = with_download_dir(&mut app);
        let ts = 1_700_000_005_000;
        let files = receive_text_and_two_images(&mut app, &dl, ts);
        let rows = app.store.conversations["+1"]
            .messages
            .iter()
            .filter(|m| m.timestamp_ms == ts)
            .count();
        assert_eq!(rows, 3, "text row + one row per image");

        remote_delete(&mut app, "+1", ts);

        for m in app.store.conversations["+1"]
            .messages
            .iter()
            .filter(|m| m.timestamp_ms == ts)
        {
            assert!(m.is_deleted, "every row of the message is deleted");
            assert_eq!(m.body, "[deleted]");
            assert!(m.image_path.is_none() && m.image_lines.is_none());
            assert!(m.preview.is_none() && m.preview_image_path.is_none());
        }
        for f in &files {
            assert!(!f.exists(), "{} must be deleted", f.display());
        }
        for m in app.db.load_messages_page("+1", 10, 0).unwrap() {
            assert!(m.preview.is_none(), "DB link_preview cleared");
        }
    }

    #[rstest]
    fn remote_delete_by_non_author_deletes_nothing(mut app: App) {
        let dl = with_download_dir(&mut app);
        let ts = 1_700_000_006_000;
        let files = receive_text_and_two_images(&mut app, &dl, ts);

        remote_delete(&mut app, "+2", ts);

        for f in &files {
            assert!(f.exists(), "{} must be kept", f.display());
        }
        assert!(
            app.store.conversations["+1"]
                .messages
                .iter()
                .all(|m| !m.is_deleted)
        );
    }

    /// How an attack message goes away: its author remote-deletes it, or
    /// its disappearing timer runs out.
    fn make_it_go_away(app: &mut App, ts: i64, by_remote_delete: bool) {
        if by_remote_delete {
            remote_delete(app, "+1", ts);
        } else {
            expire_now(app, ts);
            app.sweep_expired_messages();
        }
    }

    /// Attack (b): the sender sends a real attachment named like a file the
    /// user already has in download_dir. Since #793 `parse_attachment`
    /// saves it under a suffixed name instead of reusing the user's file:
    /// deleting the message removes the attacker's copy and keeps the user's.
    #[rstest]
    #[case::remote_delete(true)]
    #[case::expiry(false)]
    fn attack_reused_existing_file_is_kept(mut app: App, #[case] by_remote_delete: bool) {
        let dl = with_download_dir(&mut app);
        let secret = put_file(&dl, "secret.pdf"); // the user's, unreferenced
        let src = test_tempdir().join("incoming");
        std::fs::write(&src, b"attacker's bytes").unwrap();
        let json = serde_json::json!({
            "id": "abcdefgh12345678",
            "contentType": "application/pdf",
            "filename": "secret.pdf",
            "file": path_str(&src),
        });
        let att = crate::signal::parse::helpers::parse_attachment(&json, &dl).unwrap();
        let theirs = PathBuf::from(att.local_path.unwrap());
        assert_ne!(theirs, secret, "the incoming file gets its own name");
        assert!(att.created_by_siggy);
        let ts = 1_700_000_008_000;
        receive(&mut app, ts, None, &[(&theirs, true)], None, 60);

        make_it_go_away(&mut app, ts, by_remote_delete);

        assert!(secret.exists(), "the user's file is not siggy's to delete");
        assert_eq!(std::fs::read(&secret).unwrap(), b"data");
        assert!(!theirs.exists(), "the attacker's own copy is deleted");
    }

    /// Attack (a): a TEXT body shaped like an attachment row, naming an
    /// unreferenced user file in download_dir.
    #[rstest]
    #[case::remote_delete(true)]
    #[case::expiry(false)]
    fn attack_forged_attachment_body_is_kept(mut app: App, #[case] by_remote_delete: bool) {
        let dl = with_download_dir(&mut app);
        let secret = put_file(&dl, "secret.pdf");
        let ts = 1_700_000_009_000;
        let forged = format!("[attachment: secret.pdf]({})", file_uri(&secret));
        receive(&mut app, ts, Some(&forged), &[], None, 60);

        make_it_go_away(&mut app, ts, by_remote_delete);

        assert!(secret.exists(), "a body is never a deletion candidate");
    }

    /// Provenance is written once: a replay of the owning message and a
    /// later message claiming the same path don't move ownership.
    #[rstest]
    fn provenance_is_recorded_once_and_not_stolen(mut app: App) {
        let dl = with_download_dir(&mut app);
        let img = put_file(&dl, "pic.png");
        let (ts_a, ts_b) = (1_700_000_010_000, 1_700_000_010_500);
        receive(&mut app, ts_a, None, &[(&img, true)], None, 0);
        // Replay of the very same message (worst case: still flagged).
        receive(&mut app, ts_a, None, &[(&img, true)], None, 0);
        let rows = app.store.conversations["+1"]
            .messages
            .iter()
            .filter(|m| m.timestamp_ms == ts_a)
            .count();
        assert_eq!(rows, 1, "replay is deduplicated");
        // A different message claiming the same path.
        receive(&mut app, ts_b, None, &[(&img, true)], None, 0);
        assert_eq!(
            app.db.attachment_file_owner(&path_str(&img)),
            Some(("+1".to_string(), ts_a)),
            "first owner wins"
        );

        remote_delete(&mut app, "+1", ts_b);
        assert!(img.exists(), "B is not the owner and A still uses it");

        remote_delete(&mut app, "+1", ts_a);
        assert!(!img.exists(), "the owner's delete removes it");
    }

    /// Guard: "delete for me" keeps the downloaded file (passes on master).
    #[rstest]
    #[case('y')]
    #[case('l')]
    fn local_delete_keeps_file(mut app: App, #[case] key: char) {
        let dl = with_download_dir(&mut app);
        let ts = 1_700_000_007_000;
        let files = receive_text_and_two_images(&mut app, &dl, ts);
        app.active_conversation = Some("+1".to_string());
        let idx = app.store.conversations["+1"]
            .messages
            .iter()
            .position(|m| m.image_path.is_some())
            .unwrap();
        app.scroll.focused_index = Some(idx);
        app.open_overlay(OverlayKind::DeleteConfirm);

        app.handle_overlay_key(KeyCode::Char(key));

        assert!(app.store.conversations["+1"].messages[idx].is_deleted);
        for f in &files {
            assert!(f.exists(), "{} must be kept", f.display());
        }
    }
}

// --- #788: on-disk image thumbnail cache ---
//
// Renders go through the real `ensure_active_images` + background task.
// Every test points the cache at a temp dir; `App::new` never sets one.

mod thumb_cache_788 {
    use super::attachment_cleanup_787::{
        expire_now, image_body, insert_expired_row, path_str, put_file, receive, remote_delete,
        with_download_dir,
    };
    use super::*;
    use crate::domain::ThumbRecord;
    use crate::test_support::test_tempdir;
    use crate::thumb_cache::thumb_file;
    use std::time::Duration;

    const CAP_W: u32 = 10;
    const CAP_H: u32 = 5;

    fn write_jpeg(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let path = dir.join(name);
        image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        })
        .save(&path)
        .expect("write jpeg");
        path
    }

    /// Point the cache at a fresh temp dir (not created yet) and use small
    /// render caps. Returns the cache dir.
    fn with_cache(app: &mut App) -> PathBuf {
        let dir = test_tempdir().join("thumbs");
        app.image.thumbs.dir = Some(dir.clone());
        app.image.image_mode = crate::domain::ImageMode::Halfblock;
        app.image.image_max_width = CAP_W;
        app.image.image_max_height = CAP_H;
        dir
    }

    /// One image message showing `path` at ts 1000 in the active "+1".
    fn show_image(app: &mut App, path: &str) {
        app.store
            .get_or_create_conversation("+1", "Alice", false, &app.db);
        let conv = app.store.conversations.get_mut("+1").unwrap();
        conv.messages.clear();
        let mut m = outgoing_sending_msg(1000, "[image: photo.jpg]");
        m.image_path = Some(path.to_string());
        conv.messages.push(m);
        app.active_conversation = Some("+1".to_string());
        app.scroll.offset = 0;
    }

    /// What one background render reported.
    struct Rendered {
        from_cache: bool,
        thumb: Option<ThumbRecord>,
        rows: usize,
    }

    /// Render the image message once through `ensure_active_images` and
    /// the real background task, apply the result, and return what the
    /// task reported. `mutate` runs before the result is applied.
    fn render_with(app: &mut App, mutate: impl FnOnce(&mut App)) -> Rendered {
        for m in &mut app.store.conversations.get_mut("+1").unwrap().messages {
            m.image_lines = None;
        }
        app.image.scan_signature = None;
        app.ensure_active_images();
        let r = app
            .image
            .image_render_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("render result");
        let out = Rendered {
            from_cache: r.from_cache,
            thumb: r.thumb.clone(),
            rows: r.lines.as_ref().map_or(0, |l| l.len()),
        };
        mutate(app);
        app.image.image_render_tx.send(r).unwrap();
        app.ensure_active_images();
        out
    }

    fn render(app: &mut App) -> Rendered {
        render_with(app, |_| {})
    }

    fn rows(app: &App) -> Vec<crate::db::ThumbRow> {
        app.db.thumb_rows_lru().unwrap()
    }

    /// Seed one cache entry: an index row plus a `bytes`-sized file.
    fn seed(app: &App, dir: &Path, key: &str, src: &str, bytes: usize, last_used_ms: i64) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(thumb_file(dir, key), vec![0u8; bytes]).unwrap();
        app.db
            .thumb_touch(key, src, bytes as u64, last_used_ms)
            .unwrap();
    }

    fn png_count(dir: &Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |d| {
            d.flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".png"))
                .count()
        })
    }

    #[rstest]
    fn app_new_has_no_cache_dir(app: App) {
        // Tests (and anything that never sets a dir) can't reach ~/.cache.
        assert!(app.image.thumbs.dir.is_none());
        assert!(app.thumb_cache_dir().is_none());
    }

    #[rstest]
    #[tokio::test]
    async fn miss_writes_thumb_and_row_then_hit_uses_it(mut app: App) {
        let dir = with_cache(&mut app);
        let src = write_jpeg(&test_tempdir(), "photo.jpg", 2000, 1500);
        show_image(&mut app, &path_str(&src));

        let miss = render(&mut app);
        assert!(!miss.from_cache);
        let rec = miss.thumb.expect("miss writes a thumbnail");
        let file = thumb_file(&dir, &rec.key);
        assert_eq!(image::image_dimensions(&file).unwrap(), (80, 60));
        let r = rows(&app);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].key, rec.key);
        assert_eq!(r[0].src_path, crate::db::thumb_src_key(&path_str(&src)));
        assert_eq!(r[0].bytes, std::fs::metadata(&file).unwrap().len());
        let first_use = r[0].last_used_ms;

        let hit = render(&mut app);
        assert!(hit.from_cache, "second render decodes the thumbnail");
        assert_eq!(hit.thumb.unwrap().key, rec.key);
        assert_eq!(rows(&app).len(), 1);
        assert!(rows(&app)[0].last_used_ms >= first_use, "LRU touched");

        // The cached render takes the cells the original would (and the
        // placeholder reserved): sized from the original's dims.
        let (_, cells_h) =
            crate::image_render::halfblock_cell_size(2000, 1500, CAP_W, CAP_H).unwrap();
        assert_eq!(miss.rows, cells_h as usize);
        assert_eq!(hit.rows, cells_h as usize);
        let msg = &app.store.conversations["+1"].messages[0];
        assert_eq!(msg.image_dims, Some((2000, 1500)), "original dims");
    }

    #[rstest]
    #[tokio::test]
    async fn edited_original_is_a_miss_with_a_new_key(mut app: App) {
        with_cache(&mut app);
        let tmp = test_tempdir();
        let src = write_jpeg(&tmp, "photo.jpg", 2000, 1500);
        show_image(&mut app, &path_str(&src));
        let old = render(&mut app).thumb.unwrap().key;

        // New content, new size: the key changes (mtime may not).
        write_jpeg(&tmp, "photo.jpg", 1200, 900);
        let after = render(&mut app);

        assert!(!after.from_cache, "edited original must not hit");
        assert_ne!(after.thumb.unwrap().key, old);
    }

    #[rstest]
    #[tokio::test]
    async fn incognito_reads_and_writes_nothing(mut app: App) {
        let dir = with_cache(&mut app);
        app.incognito = true;
        let src = write_jpeg(&test_tempdir(), "photo.jpg", 2000, 1500);
        show_image(&mut app, &path_str(&src));

        let r = render(&mut app);

        assert!(!r.from_cache && r.thumb.is_none());
        assert!(r.rows > 0, "the image still renders");
        assert!(!dir.exists(), "no cache dir in incognito");
        assert!(rows(&app).is_empty(), "no index rows in incognito");
    }

    #[rstest]
    #[tokio::test]
    async fn disabled_cache_neither_reads_nor_writes(mut app: App) {
        let dir = with_cache(&mut app);
        let src = write_jpeg(&test_tempdir(), "photo.jpg", 2000, 1500);
        show_image(&mut app, &path_str(&src));
        render(&mut app); // fills the cache
        assert_eq!(png_count(&dir), 1);

        app.image.thumbs.enabled = false;
        let r = render(&mut app);

        assert!(!r.from_cache, "disabled cache must not read the thumbnail");
        assert!(r.thumb.is_none());
        assert_eq!(png_count(&dir), 1, "and writes nothing new");
        assert_eq!(rows(&app).len(), 1, "existing files are kept");
    }

    #[rstest]
    #[tokio::test]
    async fn thumb_of_a_message_deleted_mid_render_is_discarded(mut app: App) {
        let dir = with_cache(&mut app);
        let src = write_jpeg(&test_tempdir(), "photo.jpg", 2000, 1500);
        show_image(&mut app, &path_str(&src));

        let r = render_with(&mut app, |app| {
            app.store
                .conversations
                .get_mut("+1")
                .unwrap()
                .messages
                .clear();
        });

        let key = r.thumb.expect("the task wrote one").key;
        assert!(rows(&app).is_empty(), "not indexed");
        // The file removal runs on the blocking pool.
        for _ in 0..500 {
            if !thumb_file(&dir, &key).exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!thumb_file(&dir, &key).exists(), "file dropped");
    }

    #[rstest]
    fn new_thumb_over_the_cap_evicts_lru_to_ninety_percent(mut app: App) {
        let dir = with_cache(&mut app);
        seed(&app, &dir, "oldest", "/s/a.jpg", 100, 1);
        seed(&app, &dir, "older", "/s/b.jpg", 100, 2);
        seed(&app, &dir, "mid", "/s/c.jpg", 300, 3);
        app.image.thumbs.max_bytes = 900;
        std::fs::write(thumb_file(&dir, "new"), vec![0u8; 500]).unwrap();

        // Total 1000 > 900: trim to <= 810, least recently used first.
        app.record_thumbs(vec![ThumbRecord {
            key: "new".to_string(),
            src_path: "/s/d.jpg".to_string(),
            bytes: 500,
        }]);

        let keys: Vec<String> = rows(&app).into_iter().map(|r| r.key).collect();
        assert_eq!(keys, vec!["mid", "new"]);
        assert!(app.db.thumb_total_bytes().unwrap() <= 810);
        // No runtime in this test, so the file work ran inline.
        assert!(!thumb_file(&dir, "oldest").exists());
        assert!(!thumb_file(&dir, "older").exists());
        assert!(thumb_file(&dir, "mid").exists());
        assert!(thumb_file(&dir, "new").exists());
    }

    #[rstest]
    fn startup_sweep_removes_stale_rows_strays_and_orphans(mut app: App) {
        let dir = with_cache(&mut app);
        let tmp = test_tempdir();
        let live_src = put_file(&tmp, "live.jpg");
        let gone_src = tmp.join("gone.jpg");
        seed(&app, &dir, "live", &path_str(&live_src), 10, 1);
        seed(&app, &dir, "orphan", &path_str(&gone_src), 10, 2);
        seed(&app, &dir, "nofile", &path_str(&live_src), 10, 3);
        std::fs::remove_file(thumb_file(&dir, "nofile")).unwrap();
        std::fs::write(thumb_file(&dir, "stray"), b"x").unwrap();

        app.start_thumb_sweep();
        app.drain_thumb_events();

        let keys: Vec<String> = rows(&app).into_iter().map(|r| r.key).collect();
        assert_eq!(keys, vec!["live"]);
        assert!(thumb_file(&dir, "live").exists());
        assert!(!thumb_file(&dir, "orphan").exists(), "original gone");
        assert!(!thumb_file(&dir, "stray").exists(), "no index row");
    }

    #[rstest]
    fn clearcache_empties_dir_and_rows_and_reports(mut app: App) {
        let dir = with_cache(&mut app);
        seed(&app, &dir, "a", "/s/a.jpg", 1000, 1);
        seed(&app, &dir, "b", "/s/b.jpg", 2000, 2);

        app.input.buffer = "/clearcache".to_string();
        app.input.cursor = app.input.buffer.len();
        app.handle_input();
        app.drain_thumb_events();

        assert!(rows(&app).is_empty());
        assert_eq!(png_count(&dir), 0);
        assert_eq!(app.status_message, "Image cache cleared (0.0 MB freed)");
    }

    #[rstest]
    fn clearcache_works_with_the_cache_turned_off(mut app: App) {
        // Turning the cache off keeps files; /clearcache is how they go.
        let dir = with_cache(&mut app);
        app.image.thumbs.enabled = false;
        seed(&app, &dir, "a", "/s/a.jpg", 3 * 1024 * 1024, 1);

        app.clear_thumb_cache();
        app.drain_thumb_events();

        assert_eq!(png_count(&dir), 0);
        assert_eq!(app.status_message, "Image cache cleared (3.0 MB freed)");
    }

    // --- privacy: thumbnails go with their message (#787 / #794 hooks) ---

    #[rstest]
    fn expired_image_evicts_its_thumbnail(mut app: App) {
        let dir = with_cache(&mut app);
        let dl = with_download_dir(&mut app);
        let img = put_file(&dl, "a.png");
        let ts = 1_700_000_101_000;
        receive(&mut app, ts, None, &[(&img, true)], None, 60);
        seed(&app, &dir, "k-a", &path_str(&img), 10, 1);
        seed(&app, &dir, "k-other", "/elsewhere/b.png", 10, 2);
        expire_now(&mut app, ts);

        assert!(app.sweep_expired_messages());

        assert!(!img.exists(), "#787: the original goes");
        assert!(!thumb_file(&dir, "k-a").exists(), "and its thumbnail");
        let keys: Vec<String> = rows(&app).into_iter().map(|r| r.key).collect();
        assert_eq!(keys, vec!["k-other"], "unrelated thumbnails stay");
    }

    /// The #794 hook itself: every file `remove_attachment_files` deletes
    /// loses its thumbnails, with no message rows involved.
    #[rstest]
    fn remove_attachment_files_evicts_thumbnails_of_deleted_files(mut app: App) {
        let dir = with_cache(&mut app);
        let dl = with_download_dir(&mut app);
        let img = put_file(&dl, "a.png");
        seed(&app, &dir, "k", &path_str(&img), 10, 1);
        seed(&app, &dir, "k-kept", "/elsewhere/b.png", 10, 2);

        app.remove_attachment_files(vec![path_str(&img)]);

        assert!(!img.exists());
        assert!(!thumb_file(&dir, "k").exists());
        let keys: Vec<String> = rows(&app).into_iter().map(|r| r.key).collect();
        assert_eq!(keys, vec!["k-kept"]);
    }

    #[rstest]
    fn expired_image_siggy_does_not_own_evicts_thumbnail_keeps_original(mut app: App) {
        // E.g. a photo you sent from ~/Pictures: never deleted (#787), but
        // our cached copy is.
        let dir = with_cache(&mut app);
        with_download_dir(&mut app);
        let elsewhere = test_tempdir();
        let img = put_file(&elsewhere, "mine.png");
        let ts = 1_700_000_102_000;
        receive(&mut app, ts, None, &[(&img, false)], None, 60);
        seed(&app, &dir, "k", &path_str(&img), 10, 1);
        expire_now(&mut app, ts);

        app.sweep_expired_messages();

        assert!(img.exists(), "not siggy's file");
        assert!(!thumb_file(&dir, "k").exists());
        assert!(rows(&app).is_empty());
    }

    /// A message that expired while siggy was closed, never loaded into
    /// memory: the startup purge in `load_from_db` evicts its thumbnail
    /// from the DB row alone. The image is outside the download dir with
    /// no provenance row, so the #794 hook can't be what evicts it.
    #[rstest]
    fn startup_purge_evicts_thumbnail_of_db_only_expired_message(mut app: App) {
        let dir = with_cache(&mut app);
        with_download_dir(&mut app);
        let img = put_file(&test_tempdir(), "sent.png");
        app.db.upsert_conversation("+1", "Alice", false).unwrap();
        insert_expired_row(&app, "+1", 1000, &image_body(&img));
        seed(&app, &dir, "k", &path_str(&img), 10, 1);
        seed(&app, &dir, "k-other", "/elsewhere/b.png", 10, 2);
        assert!(app.store.conversations.is_empty(), "nothing loaded yet");

        app.load_from_db().unwrap();

        assert!(
            app.db.load_messages_page("+1", 10, 0).unwrap().is_empty(),
            "expired row is purged"
        );
        assert!(img.exists(), "not siggy's file");
        assert!(!thumb_file(&dir, "k").exists(), "its thumbnail is deleted");
        let keys: Vec<String> = rows(&app).into_iter().map(|r| r.key).collect();
        assert_eq!(keys, vec!["k-other"]);
    }

    #[rstest]
    fn expired_link_preview_image_evicts_its_thumbnail(mut app: App) {
        let dir = with_cache(&mut app);
        let dl = with_download_dir(&mut app);
        let thumb = put_file(&dl, "preview.jpg");
        let ts = 1_700_000_103_000;
        receive(
            &mut app,
            ts,
            Some("look https://example.com"),
            &[],
            Some((&thumb, true)),
            60,
        );
        seed(&app, &dir, "k", &path_str(&thumb), 10, 1);
        expire_now(&mut app, ts);

        app.sweep_expired_messages();

        assert!(!thumb_file(&dir, "k").exists());
        assert!(rows(&app).is_empty());
    }

    #[rstest]
    fn remote_delete_evicts_thumbnail(mut app: App) {
        let dir = with_cache(&mut app);
        let dl = with_download_dir(&mut app);
        let img = put_file(&dl, "a.png");
        let ts = 1_700_000_104_000;
        receive(&mut app, ts, None, &[(&img, true)], None, 0);
        seed(&app, &dir, "k", &path_str(&img), 10, 1);

        remote_delete(&mut app, "+1", ts);

        assert!(!thumb_file(&dir, "k").exists());
        assert!(rows(&app).is_empty());
    }

    #[rstest]
    fn remote_delete_of_an_image_siggy_does_not_own_evicts_thumbnail(mut app: App) {
        let dir = with_cache(&mut app);
        with_download_dir(&mut app);
        let img = put_file(&test_tempdir(), "theirs.png");
        let ts = 1_700_000_105_000;
        receive(&mut app, ts, None, &[(&img, false)], None, 0);
        seed(&app, &dir, "k", &path_str(&img), 10, 1);

        remote_delete(&mut app, "+1", ts);

        assert!(img.exists());
        assert!(!thumb_file(&dir, "k").exists());
    }

    /// Guard: a rejected remote delete (not the author) evicts nothing.
    #[rstest]
    fn remote_delete_by_non_author_keeps_thumbnail(mut app: App) {
        let dir = with_cache(&mut app);
        let dl = with_download_dir(&mut app);
        let img = put_file(&dl, "a.png");
        let ts = 1_700_000_106_000;
        receive(&mut app, ts, None, &[(&img, true)], None, 0);
        seed(&app, &dir, "k", &path_str(&img), 10, 1);

        remote_delete(&mut app, "+2", ts);

        assert!(thumb_file(&dir, "k").exists());
        assert_eq!(rows(&app).len(), 1);
    }

    #[rstest]
    fn deleting_a_conversation_evicts_its_thumbnails(mut app: App) {
        let dir = with_cache(&mut app);
        let dl = with_download_dir(&mut app);
        let img = put_file(&dl, "a.png");
        receive(&mut app, 1_700_000_107_000, None, &[(&img, true)], None, 0);
        seed(&app, &dir, "k", &path_str(&img), 10, 1);
        seed(&app, &dir, "k-other", "/elsewhere/b.png", 10, 2);
        app.active_conversation = Some("+1".to_string());

        app.delete_active_conversation();

        assert!(!thumb_file(&dir, "k").exists());
        let keys: Vec<String> = rows(&app).into_iter().map(|r| r.key).collect();
        assert_eq!(keys, vec!["k-other"]);
    }

    // --- settings ---

    #[test]
    fn image_cache_toggle_round_trips_through_config() {
        let dir = test_tempdir();
        let path = dir.join("config.toml");
        std::fs::write(&path, "theme = \"Nord\"\n").unwrap();
        let mut app = App::new(
            "+10000000000".to_string(),
            Database::open_in_memory().unwrap(),
            &path,
        );
        assert!(app.setting_value(crate::app::SETTING_IMAGE_CACHE));

        app.toggle_setting(crate::app::SETTING_IMAGE_CACHE);
        assert!(!app.image.thumbs.enabled);
        app.save_settings();

        let written = crate::config::Config::load_from(&path, None).unwrap();
        assert!(!written.image_cache);
        assert_eq!(written.image_cache_max_mb, 200);
        let mut fresh = App::new(
            "+10000000000".to_string(),
            Database::open_in_memory().unwrap(),
            &path,
        );
        fresh.apply_settings_from_config(&written);
        assert!(!fresh.image.thumbs.enabled);
    }

    #[test]
    fn config_without_cache_keys_uses_defaults() {
        let c: crate::config::Config = toml::from_str("theme = \"Nord\"\n").unwrap();
        assert!(c.image_cache);
        assert_eq!(c.image_cache_max_mb, 200);
        let c: crate::config::Config =
            toml::from_str("image_cache = false\nimage_cache_max_mb = 50\n").unwrap();
        assert!(!c.image_cache);
        assert_eq!(c.image_cache_max_mb, 50);
    }

    #[rstest]
    fn settings_label_shows_the_cache_size(mut app: App) {
        let dir = with_cache(&mut app);
        seed(&app, &dir, "a", "/s/a.jpg", 12_897_484, 1);

        app.open_overlay(OverlayKind::Settings);

        let backend = ratatui::backend::TestBackend::new(100, 40);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let text: String = (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(text.contains("Image cache (12.3 MB)"), "{text}");
    }

    /// Bench (#788): cold (empty cache) vs warm renders of N large JPEGs
    /// through the real `ensure_active_images` path on a multi-thread
    /// runtime. Run in release:
    /// `cargo test --release thumb_cache_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark; run explicitly in release"]
    fn thumb_cache_bench() {
        const N: usize = 12;
        let tmp = test_tempdir();
        let paths: Vec<String> = (0..N)
            .map(|i| path_str(&write_jpeg(&tmp, &format!("bench-{i}.jpg"), 4000, 3000)))
            .collect();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = rt.enter();
        let mut app = App::new(
            "+10000000000".to_string(),
            Database::open_in_memory().unwrap(),
            &tmp.join("config.toml"),
        );
        app.image.image_mode = crate::domain::ImageMode::Halfblock;
        app.image.thumbs.dir = Some(tmp.join("cache"));
        app.store
            .get_or_create_conversation("+1", "Alice", false, &app.db);
        app.active_conversation = Some("+1".to_string());
        app.scroll.offset = 0;

        let run = |app: &mut App| -> Duration {
            let conv = app.store.conversations.get_mut("+1").unwrap();
            conv.messages.clear();
            for (i, p) in paths.iter().enumerate() {
                let mut m = outgoing_sending_msg(1000 + i as i64, "[image: bench.jpg]");
                m.image_path = Some(p.clone());
                conv.messages.push(m);
            }
            app.image.scan_signature = None;
            let start = std::time::Instant::now();
            loop {
                app.ensure_active_images();
                if app.store.conversations["+1"]
                    .messages
                    .iter()
                    .all(|m| m.image_lines.is_some())
                {
                    break start.elapsed();
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let cold = run(&mut app);
        let warm = run(&mut app);
        app.image.thumbs.enabled = false;
        let uncached = run(&mut app);
        println!(
            "thumb_cache_bench: N={N} 4000x3000 JPEG, caps {}x{} cells, concurrency {}: \
             cache off {} ms, cold {} ms, warm {} ms ({} thumbs)",
            app.image.image_max_width,
            app.image.image_max_height,
            crate::image_render::max_render_concurrency(),
            uncached.as_millis(),
            cold.as_millis(),
            warm.as_millis(),
            rows(&app).len()
        );
    }
}

// --- #798: the help overlay scrolls instead of clipping ---
//
// The help text is taller than a normal terminal. The popup keeps a pinned
// footer row and scrolls its content with j/k, PageUp/PageDown (Ctrl+d/u),
// g/G (Home/End) and the mouse wheel; any other key closes it.

mod help_scroll_798 {
    use super::*;

    /// Footer text shown while the help content overflows the popup.
    const SCROLL_FOOTER: &str = "any other key closes";

    /// Draw a frame at `width` x `height` and return the buffer rows.
    fn draw_rows(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::draw(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    /// A normal-size terminal on which the help content overflows.
    fn draw(app: &mut App) -> Vec<String> {
        draw_rows(app, 80, 24)
    }

    fn row_of(rows: &[String], needle: &str) -> Option<usize> {
        rows.iter().position(|r| r.contains(needle))
    }

    /// Row of the pinned scroll footer; panics with the screen if it's missing.
    fn footer_row(rows: &[String]) -> usize {
        row_of(rows, SCROLL_FOOTER)
            .unwrap_or_else(|| panic!("scroll footer missing:\n{}", rows.join("\n")))
    }

    /// Open help the way a user does: type `/help` and submit it.
    fn open_help(app: &mut App) {
        app.input.buffer = "/help".to_string();
        app.input.cursor = app.input.buffer.len();
        app.handle_input();
        assert!(app.is_overlay(OverlayKind::Help));
    }

    fn key(app: &mut App, code: KeyCode) {
        press_key(app, KeyModifiers::NONE, code);
    }

    #[rstest]
    #[case::vim(KeyCode::Char('G'), KeyCode::Char('g'))]
    #[case::home_end(KeyCode::End, KeyCode::Home)]
    fn help_scrolls_to_bottom_and_back_to_top(
        mut app: App,
        #[case] bottom: KeyCode,
        #[case] top: KeyCode,
    ) {
        open_help(&mut app);
        let rows = draw(&mut app);
        footer_row(&rows);
        assert!(row_of(&rows, "Commands").is_some());
        assert!(
            row_of(&rows, "CLI Options").is_none(),
            "80x24 must not fit the whole help:\n{}",
            rows.join("\n")
        );

        key(&mut app, bottom);
        let rows = draw(&mut app);
        footer_row(&rows);
        assert!(app.is_overlay(OverlayKind::Help));
        assert!(
            row_of(&rows, "CLI Options").is_some(),
            "{}",
            rows.join("\n")
        );
        assert!(row_of(&rows, "--setup").is_some());
        assert!(row_of(&rows, "Commands").is_none());

        key(&mut app, top);
        let rows = draw(&mut app);
        footer_row(&rows);
        assert!(row_of(&rows, "Commands").is_some(), "{}", rows.join("\n"));
        assert!(row_of(&rows, "CLI Options").is_none());
    }

    #[rstest]
    fn help_j_and_k_scroll_by_one_line(mut app: App) {
        open_help(&mut app);
        let rows = draw(&mut app);
        let part = row_of(&rows, "/part").unwrap();

        key(&mut app, KeyCode::Char('j'));
        let rows = draw(&mut app);
        assert_eq!(row_of(&rows, "/part"), Some(part - 1));
        assert!(row_of(&rows, "Commands").is_none());

        key(&mut app, KeyCode::Down);
        let rows = draw(&mut app);
        assert_eq!(row_of(&rows, "/part"), Some(part - 2));

        key(&mut app, KeyCode::Char('k'));
        key(&mut app, KeyCode::Up);
        let rows = draw(&mut app);
        assert_eq!(row_of(&rows, "/part"), Some(part));
        assert!(app.is_overlay(OverlayKind::Help));
    }

    /// PageUp/PageDown are global message-scroll bindings; while help is
    /// open they must page the help instead (routed like main.rs does).
    #[rstest]
    #[case::page_keys(
        (KeyModifiers::NONE, KeyCode::PageDown),
        (KeyModifiers::NONE, KeyCode::PageUp)
    )]
    #[case::ctrl_d_u(
        (KeyModifiers::CONTROL, KeyCode::Char('d')),
        (KeyModifiers::CONTROL, KeyCode::Char('u'))
    )]
    fn help_page_keys_move_by_content_height_minus_one(
        mut app: App,
        #[case] down: (KeyModifiers, KeyCode),
        #[case] up: (KeyModifiers, KeyCode),
    ) {
        open_help(&mut app);
        let before = draw(&mut app);
        let top = row_of(&before, "Commands").unwrap();
        let content_height = footer_row(&before) - top;
        // Popup interior only: the chat pane beside it differs per row.
        let left = before[top][..before[top].find("  Commands").unwrap()]
            .chars()
            .count();
        let interior = |row: &str| row.chars().skip(left).take(40).collect::<String>();
        let last_content_row = interior(&before[top + content_height - 1]);

        press_key(&mut app, down.0, down.1);
        let rows = draw(&mut app);
        assert!(app.is_overlay(OverlayKind::Help));
        assert_eq!(
            interior(&rows[top]),
            last_content_row,
            "the old last row should now be the first"
        );
        assert_eq!(app.scroll.offset, 0, "message list must not scroll");

        press_key(&mut app, up.0, up.1);
        assert_eq!(draw(&mut app), before);
        assert!(app.is_overlay(OverlayKind::Help));
    }

    #[rstest]
    fn help_offset_clamps_to_last_page(mut app: App) {
        open_help(&mut app);
        draw(&mut app);
        for _ in 0..500 {
            key(&mut app, KeyCode::Char('j'));
        }
        let rows = draw(&mut app);
        let footer = footer_row(&rows);
        assert!(
            rows[footer - 1].contains("--setup"),
            "last CLI option should sit on the last content row:\n{}",
            rows.join("\n")
        );

        // The draw clamped the offset to the max, so one `k` moves the
        // view up by exactly one line instead of being absorbed.
        key(&mut app, KeyCode::Char('k'));
        let rows = draw(&mut app);
        assert!(rows[footer - 1].contains("--demo"), "{}", rows.join("\n"));
        assert!(row_of(&rows, "--setup").is_none());
    }

    #[rstest]
    fn help_reopens_at_the_top(mut app: App) {
        open_help(&mut app);
        draw(&mut app);
        for _ in 0..5 {
            key(&mut app, KeyCode::Char('j'));
        }
        let rows = draw(&mut app);
        assert!(app.is_overlay(OverlayKind::Help));
        assert!(row_of(&rows, "Commands").is_none());

        key(&mut app, KeyCode::Esc);
        assert!(!app.has_overlay());

        open_help(&mut app);
        let rows = draw(&mut app);
        assert!(row_of(&rows, "Commands").is_some(), "{}", rows.join("\n"));
    }

    /// Guard (passes on master too): keys that aren't scroll keys close help.
    #[rstest]
    #[case(KeyCode::Char('x'))]
    #[case(KeyCode::Char('q'))]
    #[case(KeyCode::Char('?'))]
    #[case(KeyCode::Esc)]
    #[case(KeyCode::Enter)]
    fn help_other_keys_close(mut app: App, #[case] code: KeyCode) {
        open_help(&mut app);
        draw(&mut app);
        key(&mut app, code);
        assert!(!app.has_overlay());
    }

    #[rstest]
    fn help_mouse_wheel_scrolls_three_lines(mut app: App) {
        open_help(&mut app);
        let rows = draw(&mut app);
        let settings = row_of(&rows, "/settings").unwrap();

        app.handle_mouse_event(mouse_scroll_down(40, 12));
        let rows = draw(&mut app);
        assert_eq!(row_of(&rows, "/settings"), Some(settings - 3));

        app.handle_mouse_event(mouse_scroll_up(40, 12));
        let rows = draw(&mut app);
        assert_eq!(row_of(&rows, "/settings"), Some(settings));
        assert!(app.is_overlay(OverlayKind::Help));
    }

    /// On a terminal tall enough for everything, nothing scrolls and the
    /// footer still reads "Press any key to close".
    #[rstest]
    fn help_fits_on_a_tall_terminal(mut app: App) {
        open_help(&mut app);
        let rows = draw_rows(&mut app, 100, 70);
        assert!(
            row_of(&rows, "Press any key to close").is_some(),
            "{}",
            rows.join("\n")
        );
        assert!(row_of(&rows, SCROLL_FOOTER).is_none());
        let commands = row_of(&rows, "Commands").unwrap();
        assert!(row_of(&rows, "--setup").is_some());

        key(&mut app, KeyCode::Char('j'));
        let rows = draw_rows(&mut app, 100, 70);
        assert_eq!(row_of(&rows, "Commands"), Some(commands));
    }
}

// Demo message styles are byte ranges. Off-by-N ranges render as styling that
// starts or ends mid-word ("it'*s so much clean*er"), which shows up in every
// screenshot taken from `--demo`.
#[rstest]
fn demo_style_and_mention_ranges_cover_whole_words(mut app: App) {
    app.is_demo = true;
    app.populate_demo_data(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());

    let mut checked = 0;
    for conv in app.store.conversations.values() {
        for msg in &conv.messages {
            let body = &msg.body;
            let ranges = msg
                .style_ranges
                .iter()
                .map(|&(s, e, _)| (s, e))
                .chain(msg.mention_ranges.iter().copied());
            for (start, end) in ranges {
                checked += 1;
                let ctx = format!("{:?} range {start}..{end} in {body:?}", conv.name);
                assert!(start < end && end <= body.len(), "out of bounds: {ctx}");
                assert!(
                    body.is_char_boundary(start) && body.is_char_boundary(end),
                    "not on a char boundary: {ctx}"
                );
                let inner = &body[start..end];
                assert_eq!(inner.trim(), inner, "range has edge whitespace: {ctx}");
                let before = body[..start].chars().next_back();
                let after = body[end..].chars().next();
                assert!(
                    !before.is_some_and(char::is_alphanumeric)
                        && !after.is_some_and(char::is_alphanumeric),
                    "range splits a word: {ctx}"
                );
            }
        }
    }
    assert!(
        checked >= 5,
        "expected demo ranges to check, found {checked}"
    );
}

// --- #867 / #868: edits carry mentions + styles; the mention rebuild only
// re-resolves what it can reproduce, and highlights survive a restart ---

const ALICE_UUID_867: &str = "aaaaaaaa-1111-4222-8333-444444444444";
const DAVE_UUID_867: &str = "dddddddd-1111-4222-8333-444444444444";

/// A contact list naming `uuid` `name` (number `number`).
fn contact_list_867(app: &mut App, number: &str, uuid: &str, name: &str) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(number.to_string()),
        name: Some(name.to_string()),
        uuid: Some(uuid.to_string()),
        username: None,
        expiration_timer: None,
    }]));
}

/// An incoming edit from +1 of the message at `ts`.
fn incoming_edit_867(
    app: &mut App,
    ts: i64,
    body: &str,
    mentions: Vec<Mention>,
    styles: Vec<TextStyle>,
) {
    app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: "+1".to_string(),
        sender: "+1".to_string(),
        sender_name: Some("Alice".to_string()),
        target_timestamp: ts,
        new_body: body.to_string(),
        mentions,
        text_styles: styles,
        new_timestamp: ts + 1,
        is_outgoing: false,
    });
}

fn mention_867(start: usize, uuid: &str) -> Mention {
    Mention {
        start,
        length: 1,
        uuid: uuid.to_string(),
    }
}

/// The text each of `msg`'s mention ranges covers.
fn mention_texts_867(msg: &DisplayMessage) -> Vec<&str> {
    msg.mention_ranges
        .iter()
        .map(|&(s, e)| &msg.body[s..e])
        .collect()
}

/// The text each of `msg`'s style ranges covers, with its style.
fn styled_texts_867(msg: &DisplayMessage) -> Vec<(&str, StyleType)> {
    msg.style_ranges
        .iter()
        .map(|&(s, e, st)| (&msg.body[s..e], st))
        .collect()
}

#[test]
fn incoming_edit_with_style_and_mention_is_resolved_and_styled() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "Bob".to_string());
    let ts = 1_700_000_000_000;
    receive_styled_852(&mut app, ts, "plain", vec![], vec![]);

    // "bold \u{FFFC}" with "bold" bold and the placeholder mentioning Bob.
    incoming_edit_867(
        &mut app,
        ts,
        "bold \u{FFFC}",
        vec![mention_867(5, BOB_UUID_852)],
        vec![style(0, 4, StyleType::Bold)],
    );
    let live = msg_852(&app, "+1", ts).clone();
    assert_eq!(live.body, "bold @Bob");
    assert!(live.is_edited);
    assert_eq!(styled_texts_867(&live), vec![("bold", StyleType::Bold)]);
    assert_eq!(mention_texts_867(&live), vec!["@Bob"]);
    drop(app);

    // Reload: same body, styles and mention highlight.
    let mut fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts).clone();
    assert_eq!(reloaded.body, "bold @Bob");
    assert!(reloaded.is_edited);
    assert_eq!(reloaded.style_ranges, live.style_ranges);
    assert_eq!(reloaded.mention_ranges, live.mention_ranges);

    // The edited raw body was stored, so a rename re-resolves the edit.
    contact_list_867(&mut fresh, "+2", BOB_UUID_852, "Robert");
    let renamed = msg_852(&fresh, "+1", ts);
    assert_eq!(renamed.body, "bold @Robert");
    assert_eq!(styled_texts_867(renamed), vec![("bold", StyleType::Bold)]);
    assert_eq!(mention_texts_867(renamed), vec!["@Robert"]);
}

#[test]
fn incoming_edit_then_rename_keeps_the_edited_text() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_styled_852(
        &mut app,
        ts,
        "\u{FFFC} hi",
        vec![mention_867(0, CAROL_UUID_866)],
        vec![],
    );
    assert_eq!(msg_852(&app, "+1", ts).body, "@cccccccc hi");

    // The edit keeps the mention but changes the text around it.
    incoming_edit_867(
        &mut app,
        ts,
        "\u{FFFC} edited *now*",
        vec![mention_867(0, CAROL_UUID_866)],
        vec![style(9, 5, StyleType::Italic)],
    );
    assert_eq!(msg_852(&app, "+1", ts).body, "@cccccccc edited *now*");

    contact_list_867(&mut app, "+3", CAROL_UUID_866, "Carol");
    let after = msg_852(&app, "+1", ts);
    assert_eq!(after.body, "@Carol edited *now*");
    assert!(after.is_edited);
    assert_eq!(styled_texts_867(after), vec![("*now*", StyleType::Italic)]);
    drop(app);

    let fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "@Carol edited *now*");
    assert_eq!(
        styled_texts_867(reloaded),
        vec![("*now*", StyleType::Italic)]
    );
    assert_eq!(mention_texts_867(reloaded), vec!["@Carol"]);
}

#[test]
fn incoming_edit_without_mentions_clears_them() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_styled_852(
        &mut app,
        ts,
        "\u{FFFC} hi",
        vec![mention_867(0, CAROL_UUID_866)],
        vec![],
    );
    incoming_edit_867(&mut app, ts, "no mention now", vec![], vec![]);
    let live = msg_852(&app, "+1", ts);
    assert!(live.body_raw.is_none());
    assert!(live.mentions.is_empty());
    assert!(live.mention_ranges.is_empty());

    contact_list_867(&mut app, "+3", CAROL_UUID_866, "Carol");
    assert_eq!(msg_852(&app, "+1", ts).body, "no mention now");
    drop(app);

    let mut fresh = restart_852(&db_path);
    contact_list_867(&mut fresh, "+3", CAROL_UUID_866, "Carol");
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "no mention now");
    assert!(reloaded.body_raw.is_none());
    assert!(reloaded.mentions.is_empty());
}

/// Compose `text` in the 1:1 with "+1", with `@{name}` a picked mention of
/// `uuid`.
fn compose_mention_867(app: &mut App, text: &str, name: &str, uuid: &str) -> i64 {
    app.autocomplete.pending_mentions = vec![(name.to_string(), Some(uuid.to_string()))];
    compose_852(app, text)
}

#[test]
fn composer_edit_then_rename_keeps_the_edited_text() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    let ts = compose_mention_867(&mut app, "hey @Alice", "Alice", ALICE_UUID_867);

    app.editing_message = edit_target(ts, "+1");
    compose_mention_867(&mut app, "*bye* @Alice", "Alice", ALICE_UUID_867);
    assert_eq!(msg_852(&app, "+1", ts).body, "bye @Alice");

    contact_list_867(&mut app, "+1", ALICE_UUID_867, "Alicia");
    let after = msg_852(&app, "+1", ts);
    assert_eq!(after.body, "bye @Alicia");
    assert!(after.is_edited);
    assert_eq!(styled_texts_867(after), vec![("bye", StyleType::Bold)]);
    assert_eq!(mention_texts_867(after), vec!["@Alicia"]);
    drop(app);

    let fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "bye @Alicia");
    assert_eq!(styled_texts_867(reloaded), vec![("bye", StyleType::Bold)]);
    assert_eq!(mention_texts_867(reloaded), vec!["@Alicia"]);
}

#[test]
fn composer_edit_without_mentions_clears_them() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    let ts = compose_mention_867(&mut app, "hey @Alice", "Alice", ALICE_UUID_867);

    app.editing_message = edit_target(ts, "+1");
    compose_852(&mut app, "just text");
    let live = msg_852(&app, "+1", ts);
    assert!(live.body_raw.is_none());
    assert!(live.mentions.is_empty());
    assert!(live.mention_ranges.is_empty());

    contact_list_867(&mut app, "+1", ALICE_UUID_867, "Alicia");
    assert_eq!(msg_852(&app, "+1", ts).body, "just text");
    drop(app);

    let mut fresh = restart_852(&db_path);
    contact_list_867(&mut fresh, "+1", ALICE_UUID_867, "Alicia");
    assert_eq!(msg_852(&fresh, "+1", ts).body, "just text");
}

#[test]
fn outgoing_mention_with_attachment_keeps_its_prefix_through_a_contact_list() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    let ts = compose_mention_867(&mut app, "*hey* @Alice", "Alice", ALICE_UUID_867);
    let live = msg_852(&app, "+1", ts).clone();
    assert_eq!(live.body, "[image: photo.jpg] hey @Alice");
    assert_eq!(styled_texts_867(&live), vec![("hey", StyleType::Bold)]);

    // Same name: nothing changes.
    contact_list_867(&mut app, "+1", ALICE_UUID_867, "Alice");
    let same = msg_852(&app, "+1", ts);
    assert_eq!(same.body, "[image: photo.jpg] hey @Alice");
    assert_eq!(styled_texts_867(same), vec![("hey", StyleType::Bold)]);
    assert_eq!(mention_texts_867(same), vec!["@Alice"]);

    // A rename re-resolves the mention and keeps the prefix.
    contact_list_867(&mut app, "+1", ALICE_UUID_867, "Alicia");
    let renamed = msg_852(&app, "+1", ts);
    assert_eq!(renamed.body, "[image: photo.jpg] hey @Alicia");
    assert!(!renamed.is_edited);
    assert_eq!(styled_texts_867(renamed), vec![("hey", StyleType::Bold)]);
    assert_eq!(mention_texts_867(renamed), vec!["@Alicia"]);
    drop(app);

    let mut fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts).clone();
    assert_eq!(reloaded.body, "[image: photo.jpg] hey @Alicia");
    assert_eq!(mention_texts_867(&reloaded), vec!["@Alicia"]);
    contact_list_867(&mut fresh, "+1", ALICE_UUID_867, "Alicia");
    let again = msg_852(&fresh, "+1", ts);
    assert_eq!(again.body, "[image: photo.jpg] hey @Alicia");
    assert_eq!(styled_texts_867(again), vec![("hey", StyleType::Bold)]);
}

#[test]
fn outgoing_mention_of_an_unknown_uuid_is_not_rewritten() {
    // Dave was picked from a member list, but no contact list names his
    // uuid: the rebuild has nothing better than the name already shown.
    let (mut app, db_path) = app_with_file_db();
    let ts = compose_mention_867(&mut app, "hi @Dave _now_", "Dave", DAVE_UUID_867);
    let live = msg_852(&app, "+1", ts).clone();
    assert_eq!(live.body, "hi @Dave now");

    contact_list_867(&mut app, "+1", ALICE_UUID_867, "Alice");
    let after = msg_852(&app, "+1", ts);
    assert_eq!(after.body, "hi @Dave now");
    assert_eq!(styled_texts_867(after), vec![("now", StyleType::Italic)]);
    drop(app);

    let mut fresh = restart_852(&db_path);
    contact_list_867(&mut fresh, "+1", ALICE_UUID_867, "Alice");
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "hi @Dave now");
    assert_eq!(styled_texts_867(reloaded), vec![("now", StyleType::Italic)]);
    assert_eq!(mention_texts_867(reloaded), vec!["@Dave"]);

    // Once a contact list does name him, the mention follows.
    contact_list_867(&mut fresh, "+4", DAVE_UUID_867, "David");
    let named = msg_852(&fresh, "+1", ts);
    assert_eq!(named.body, "hi @David now");
    assert_eq!(styled_texts_867(named), vec![("now", StyleType::Italic)]);
}

#[test]
fn mention_highlights_survive_a_restart() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "Bob".to_string());
    app.store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    let ts_in = 1_700_000_000_000;
    receive_styled_852(
        &mut app,
        ts_in,
        "\u{FFFC} is *bold*",
        vec![mention_867(0, BOB_UUID_852)],
        vec![style(5, 6, StyleType::Bold)],
    );
    let ts_out = compose_mention_867(&mut app, "hey @Alice", "Alice", ALICE_UUID_867);
    drop(app);

    // No contact list yet: the highlights come from the stored rows alone.
    let fresh = restart_852(&db_path);
    let incoming = msg_852(&fresh, "+1", ts_in);
    assert_eq!(incoming.body, "@Bob is *bold*");
    assert_eq!(mention_texts_867(incoming), vec!["@Bob"]);
    assert_eq!(
        styled_texts_867(incoming),
        vec![("*bold*", StyleType::Bold)]
    );
    let outgoing = msg_852(&fresh, "+1", ts_out);
    assert_eq!(outgoing.body, "hey @Alice");
    assert_eq!(mention_texts_867(outgoing), vec!["@Alice"]);
}

#[test]
fn mention_highlights_set_by_a_contact_list_that_changes_nothing() {
    // A body whose mention spans can't be recovered from the stored rows
    // alone ("@A x @B x @C" is "<m1> x <m2>" with m1 "@A" or "@A x @B")
    // gets them once the names are known and reproduce the stored body.
    let (mut app, db_path) = app_with_file_db();
    let uuid_x = "eeeeeeee-1111-4222-8333-444444444444";
    app.store
        .uuid_to_name
        .insert(uuid_x.to_string(), "A x @B".to_string());
    app.store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "C".to_string());
    let ts = 1_700_000_000_000;
    receive_styled_852(
        &mut app,
        ts,
        "\u{FFFC} x \u{FFFC}",
        vec![mention_867(0, uuid_x), mention_867(4, BOB_UUID_852)],
        vec![],
    );
    assert_eq!(msg_852(&app, "+1", ts).body, "@A x @B x @C");
    drop(app);

    let mut fresh = restart_852(&db_path);
    assert!(
        msg_852(&fresh, "+1", ts).mention_ranges.is_empty(),
        "ambiguous: not guessed at load"
    );
    fresh.handle_signal_event(SignalEvent::ContactList(vec![
        Contact {
            number: Some("+5".to_string()),
            name: Some("A x @B".to_string()),
            uuid: Some(uuid_x.to_string()),
            username: None,
            expiration_timer: None,
        },
        Contact {
            number: Some("+2".to_string()),
            name: Some("C".to_string()),
            uuid: Some(BOB_UUID_852.to_string()),
            username: None,
            expiration_timer: None,
        },
    ]));
    let after = msg_852(&fresh, "+1", ts);
    assert_eq!(after.body, "@A x @B x @C");
    assert_eq!(mention_texts_867(after), vec!["@A x @B", "@C"]);
}

// --- #875: a composer edit keeps an outgoing attachment's body prefix ---

/// Edit our message at `ts` in the 1:1 with "+1" to `text`, with `picks`
/// as the composer's picked mentions; returns the wire edit.
fn edit_875(app: &mut App, ts: i64, text: &str, picks: &[(&str, &str)]) -> SendRequest {
    app.autocomplete.pending_mentions = picks
        .iter()
        .map(|(n, u)| (n.to_string(), Some(u.to_string())))
        .collect();
    app.editing_message = edit_target(ts, "+1");
    app.input.buffer = text.to_string();
    app.input.cursor = app.input.buffer.len();
    app.handle_input().expect("edit request built")
}

fn edit_body_875(req: &SendRequest) -> &str {
    let SendRequest::Edit { body, .. } = req else {
        panic!("expected SendRequest::Edit");
    };
    body
}

#[test]
fn composer_edit_of_image_message_keeps_its_prefix() {
    let (mut app, db_path) = app_with_file_db();
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    let ts = compose_852(&mut app, "hi");
    assert_eq!(msg_852(&app, "+1", ts).body, "[image: photo.jpg] hi");

    let req = edit_875(&mut app, ts, "*bye*", &[]);
    assert_eq!(
        edit_body_875(&req),
        "bye",
        "the wire edit is the caption only"
    );
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "[image: photo.jpg] bye");
    assert!(live.is_edited);
    assert_eq!(styled_texts_867(live), vec![("bye", StyleType::Bold)]);
    drop(app);

    let fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "[image: photo.jpg] bye");
    assert_eq!(styled_texts_867(reloaded), vec![("bye", StyleType::Bold)]);
}

#[test]
fn composer_edit_of_file_message_keeps_its_prefix() {
    let (mut app, db_path) = app_with_file_db();
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/notes.pdf"));
    let ts = compose_852(&mut app, "hi");
    assert_eq!(msg_852(&app, "+1", ts).body, "[attachment: notes.pdf] hi");

    edit_875(&mut app, ts, "bye", &[]);
    assert_eq!(msg_852(&app, "+1", ts).body, "[attachment: notes.pdf] bye");
    drop(app);

    let fresh = restart_852(&db_path);
    assert_eq!(
        msg_852(&fresh, "+1", ts).body,
        "[attachment: notes.pdf] bye"
    );
}

#[test]
fn composer_edit_of_attachment_message_resolves_its_mention() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    let ts = compose_852(&mut app, "hi");

    let req = edit_875(&mut app, ts, "*bye* @Alice", &[("Alice", ALICE_UUID_867)]);
    let SendRequest::Edit { body, mentions, .. } = &req else {
        panic!("expected SendRequest::Edit");
    };
    assert_eq!(body, "bye \u{FFFC}");
    assert_eq!(mentions, &vec![(4, ALICE_UUID_867.to_string())]);
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "[image: photo.jpg] bye @Alice");
    assert_eq!(
        live.body_raw.as_deref(),
        Some("[image: photo.jpg] bye \u{FFFC}")
    );
    assert_eq!(mention_texts_867(live), vec!["@Alice"]);
    assert_eq!(styled_texts_867(live), vec![("bye", StyleType::Bold)]);

    contact_list_867(&mut app, "+1", ALICE_UUID_867, "Alicia");
    let renamed = msg_852(&app, "+1", ts);
    assert_eq!(renamed.body, "[image: photo.jpg] bye @Alicia");
    assert_eq!(mention_texts_867(renamed), vec!["@Alicia"]);
    assert_eq!(styled_texts_867(renamed), vec![("bye", StyleType::Bold)]);
    drop(app);

    let mut fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "[image: photo.jpg] bye @Alicia");
    assert_eq!(mention_texts_867(reloaded), vec!["@Alicia"]);
    assert_eq!(styled_texts_867(reloaded), vec![("bye", StyleType::Bold)]);
    contact_list_867(&mut fresh, "+1", ALICE_UUID_867, "Ali");
    let again = msg_852(&fresh, "+1", ts);
    assert_eq!(again.body, "[image: photo.jpg] bye @Ali");
    assert_eq!(mention_texts_867(again), vec!["@Ali"]);
}

#[test]
fn starting_an_edit_of_attachment_message_loads_only_its_caption() {
    let (mut app, _db_path) = app_with_file_db();
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    let ts = compose_852(&mut app, "hi there");
    crate::handlers::keys::execute_edit(&mut app);
    assert_eq!(edit_key(&app), Some((ts, "+1")));
    assert_eq!(app.input.buffer, "hi there");

    // Sending the loaded caption unchanged keeps the body as it was.
    let req = app.handle_input().expect("edit request built");
    assert_eq!(edit_body_875(&req), "hi there");
    assert_eq!(msg_852(&app, "+1", ts).body, "[image: photo.jpg] hi there");
}

#[test]
fn edit_adds_a_caption_to_a_captionless_attachment_message() {
    let (mut app, db_path) = app_with_file_db();
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    let ts = compose_852(&mut app, "");
    assert_eq!(msg_852(&app, "+1", ts).body, "[image: photo.jpg]");
    crate::handlers::keys::execute_edit(&mut app);
    assert_eq!(app.input.buffer, "");

    let req = edit_875(&mut app, ts, "late caption", &[]);
    assert_eq!(edit_body_875(&req), "late caption");
    assert_eq!(
        msg_852(&app, "+1", ts).body,
        "[image: photo.jpg] late caption"
    );
    drop(app);
    let fresh = restart_852(&db_path);
    assert_eq!(
        msg_852(&fresh, "+1", ts).body,
        "[image: photo.jpg] late caption"
    );
}

/// The phone knows nothing of the label that siggy puts before a caption.
#[test]
fn a_phone_edit_keeps_the_label_of_a_file_sent_from_here() {
    let (mut app, db_path) = app_with_file_db();
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    let ts = compose_852(&mut app, "hi there");
    let account = app.account.clone();
    for (at, text, expected) in [
        (1, "see 🎉 bold", "[image: photo.jpg] see 🎉 bold"),
        (2, "", "[image: photo.jpg]"),
    ] {
        app.handle_signal_event(SignalEvent::EditReceived {
            conv_id: "+1".to_string(),
            sender: account.clone(),
            sender_name: None,
            target_timestamp: ts,
            new_body: text.to_string(),
            mentions: vec![],
            text_styles: match text {
                "" => vec![],
                _ => vec![style(7, 4, StyleType::Bold)],
            },
            new_timestamp: ts + at,
            is_outgoing: true,
        });
        for app in [&app, &restart_852(&db_path)] {
            let message = msg_852(app, "+1", ts);
            assert_eq!(message.body, expected);
            for (start, end, _) in &message.style_ranges {
                assert_eq!(&message.body[*start..*end], "bold");
            }
            assert_eq!(message.style_ranges.is_empty(), text.is_empty());
        }
    }
}

#[test]
fn edit_of_plain_text_that_looks_bracketed_is_left_whole() {
    // A bracket the user typed mid-text is not an attachment prefix: the
    // edit replaces the body whole, as before.
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "plain [image: x] text");
    edit_875(&mut app, ts, "new", &[]);
    assert_eq!(msg_852(&app, "+1", ts).body, "new");
}

// --- #876: picked mentions bind to their own @Name, never inside another ---

const AL_UUID_876: &str = "a1a1a1a1-1111-4222-8333-444444444444";

fn picks_876(picks: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
    picks
        .iter()
        .map(|(n, u)| (n.to_string(), Some(u.to_string())))
        .collect()
}

/// Wire body and mentions of `text` composed with `picks`.
fn wire_876(app: &mut App, text: &str, picks: &[(&str, &str)]) -> (String, Vec<(usize, String)>) {
    app.autocomplete.pending_mentions = picks_876(picks);
    let wire = crate::handlers::input::compose_text(app, text).wire(app);
    (wire.body, wire.mentions)
}

/// Send `text` with `picks`; the local echo's highlighted mention texts.
fn sent_mentions_876(app: &mut App, text: &str, picks: &[(&str, &str)]) -> Vec<String> {
    app.autocomplete.pending_mentions = picks_876(picks);
    let ts = compose_852(app, text);
    mention_texts_867(msg_852(app, "+1", ts))
        .into_iter()
        .map(String::from)
        .collect()
}

#[rstest]
#[case::longer_first(&[("Al", AL_UUID_876), ("Alice", ALICE_UUID_867)])]
#[case::shorter_first(&[("Alice", ALICE_UUID_867), ("Al", AL_UUID_876)])]
fn overlapping_picked_names_bind_to_their_own_mention(
    mut app: App,
    #[case] picks: &[(&str, &str)],
) {
    let (wire, mentions) = wire_876(&mut app, "@Alice @Al", picks);
    assert_eq!(wire, "\u{FFFC} \u{FFFC}");
    assert_eq!(
        mentions,
        vec![
            (0, ALICE_UUID_867.to_string()),
            (2, AL_UUID_876.to_string())
        ]
    );
    let (wire, mentions) = wire_876(&mut app, "@Al @Alice", picks);
    assert_eq!(wire, "\u{FFFC} \u{FFFC}");
    assert_eq!(
        mentions,
        vec![
            (0, AL_UUID_876.to_string()),
            (2, ALICE_UUID_867.to_string())
        ]
    );

    assert_eq!(
        sent_mentions_876(&mut app, "@Alice @Al", picks),
        vec!["@Alice", "@Al"]
    );
    assert_eq!(
        sent_mentions_876(&mut app, "@Al @Alice", picks),
        vec!["@Al", "@Alice"]
    );
}

#[rstest]
fn a_name_that_prefixes_another_with_a_space_binds_longest_first(mut app: App) {
    let picks = &[("Al", AL_UUID_876), ("Al Smith", ALICE_UUID_867)];
    let (wire, mentions) = wire_876(&mut app, "@Al Smith @Al", picks);
    assert_eq!(wire, "\u{FFFC} \u{FFFC}");
    assert_eq!(
        mentions,
        vec![
            (0, ALICE_UUID_867.to_string()),
            (2, AL_UUID_876.to_string())
        ]
    );
    assert_eq!(
        sent_mentions_876(&mut app, "@Al Smith @Al", picks),
        vec!["@Al Smith", "@Al"]
    );
}

#[rstest]
fn the_same_name_picked_twice_binds_both_mentions(mut app: App) {
    let picks = &[("Al", AL_UUID_876), ("Al", AL_UUID_876)];
    let (wire, mentions) = wire_876(&mut app, "@Al and @Al!", picks);
    assert_eq!(wire, "\u{FFFC} and \u{FFFC}!");
    assert_eq!(
        mentions,
        vec![(0, AL_UUID_876.to_string()), (6, AL_UUID_876.to_string())]
    );
    assert_eq!(
        sent_mentions_876(&mut app, "@Al and @Al!", picks),
        vec!["@Al", "@Al"]
    );
}

#[rstest]
fn a_typed_name_that_was_not_picked_stays_plain_text(mut app: App) {
    // Only Alice was picked: the typed "@Al" is text.
    let picks = &[("Alice", ALICE_UUID_867)];
    let (wire, mentions) = wire_876(&mut app, "@Al @Alice", picks);
    assert_eq!(wire, "@Al \u{FFFC}");
    assert_eq!(mentions, vec![(4, ALICE_UUID_867.to_string())]);
    assert_eq!(
        sent_mentions_876(&mut app, "@Al @Alice", picks),
        vec!["@Alice"]
    );

    // Only Al was picked: "@Alice" (typed) does not contain it.
    let picks = &[("Al", AL_UUID_876)];
    let (wire, mentions) = wire_876(&mut app, "@Alice hi @Al", picks);
    assert_eq!(wire, "@Alice hi \u{FFFC}");
    assert_eq!(mentions, vec![(10, AL_UUID_876.to_string())]);
    assert_eq!(
        sent_mentions_876(&mut app, "@Alice hi @Al", picks),
        vec!["@Al"]
    );

    // Nor does an address that happens to contain it.
    let (wire, mentions) = wire_876(&mut app, "mail x@Al.org", picks);
    assert_eq!(wire, "mail x@Al.org");
    assert!(mentions.is_empty());
}

#[rstest]
fn a_picked_mention_inside_markup_still_binds(mut app: App) {
    let picks = &[("Al", AL_UUID_876)];
    let (wire, mentions) = wire_876(&mut app, "*@Al*", picks);
    assert_eq!(wire, "\u{FFFC}");
    assert_eq!(mentions, vec![(0, AL_UUID_876.to_string())]);
}

// --- starting an edit restores the message's picked mentions ---

/// Route a key exactly like the main loop: global keybindings, then the
/// active overlay, then the Normal/Insert handler.
fn route_key_edit(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    if app.handle_global_key(KeyModifiers::NONE, code) {
        return None;
    }
    let (handled, req) = app.handle_overlay_key(code);
    if handled {
        return req;
    }
    match app.mode {
        InputMode::Normal => app.handle_normal_key(KeyModifiers::NONE, code),
        InputMode::Insert => app.handle_insert_key(KeyModifiers::NONE, code),
    }
}

/// Focus our message at `ts` in "+1" and press the edit key (Normal `e`).
fn start_edit_by_key(app: &mut App, ts: i64) {
    app.active_conversation = Some("+1".to_string());
    app.autocomplete.pending_mentions.clear();
    app.input.buffer.clear();
    app.input.cursor = 0;
    let idx = app.store.conversations["+1"].find_msg_idx(ts).unwrap();
    app.scroll.focused_index = Some(idx);
    app.mode = InputMode::Normal;
    assert!(route_key_edit(app, KeyCode::Char('e')).is_none());
    assert_eq!(edit_key(app), Some((ts, "+1")));
    assert_eq!(app.mode, InputMode::Insert);
}

/// A key that edits the composer sends at most a typing indicator.
fn assert_composer_key(req: Option<SendRequest>) {
    assert!(
        matches!(req, None | Some(SendRequest::Typing { .. })),
        "a composer key sent something other than a typing indicator"
    );
}

fn type_keys(app: &mut App, text: &str) {
    for c in text.chars() {
        assert_composer_key(route_key_edit(app, KeyCode::Char(c)));
    }
}

fn backspace_keys(app: &mut App, n: usize) {
    for _ in 0..n {
        assert_composer_key(route_key_edit(app, KeyCode::Backspace));
    }
}

/// Press Enter; returns the edit's wire body and mentions.
fn send_edit_by_key(app: &mut App) -> (String, Vec<(usize, String)>) {
    match route_key_edit(app, KeyCode::Enter) {
        Some(SendRequest::Edit { body, mentions, .. }) => (body, mentions),
        _ => panic!("expected SendRequest::Edit"),
    }
}

/// Compose "hi @Alice and @Bob" in "+1" with both picked; Alice and Bob
/// are named contacts.
fn compose_two_mentions(app: &mut App) -> i64 {
    app.store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    app.store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "Bob".to_string());
    app.autocomplete.pending_mentions = vec![
        ("Alice".to_string(), Some(ALICE_UUID_867.to_string())),
        ("Bob".to_string(), Some(BOB_UUID_852.to_string())),
    ];
    let ts = compose_852(app, "hi @Alice and @Bob");
    assert_eq!(
        mention_texts_867(msg_852(app, "+1", ts)),
        vec!["@Alice", "@Bob"]
    );
    ts
}

#[test]
fn edit_by_key_keeps_the_messages_mentions() {
    let (mut app, db_path) = app_with_file_db();
    let ts = compose_two_mentions(&mut app);

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, "hi @Alice and @Bob");
    type_keys(&mut app, " ok");
    let (wire, mentions) = send_edit_by_key(&mut app);
    assert_eq!(wire, "hi \u{FFFC} and \u{FFFC} ok");
    assert_eq!(
        mentions,
        vec![
            (3, ALICE_UUID_867.to_string()),
            (9, BOB_UUID_852.to_string())
        ]
    );
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "hi @Alice and @Bob ok");
    assert!(live.is_edited);
    assert_eq!(mention_texts_867(live), vec!["@Alice", "@Bob"]);
    assert_eq!(live.mentions.len(), 2);
    drop(app);

    // After a restart (the row reloads without live mention ranges), a
    // second edit by key still keeps them, and a rename re-resolves them.
    let mut fresh = restart_852(&db_path);
    fresh
        .store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    fresh
        .store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "Bob".to_string());
    start_edit_by_key(&mut fresh, ts);
    assert_eq!(fresh.input.buffer, "hi @Alice and @Bob ok");
    type_keys(&mut fresh, "!");
    let (_, mentions) = send_edit_by_key(&mut fresh);
    assert_eq!(mentions.len(), 2);
    contact_list_867(&mut fresh, "+1", ALICE_UUID_867, "Alicia");
    let renamed = msg_852(&fresh, "+1", ts);
    assert_eq!(renamed.body, "hi @Alicia and @Bob ok!");
    assert_eq!(mention_texts_867(renamed), vec!["@Alicia", "@Bob"]);
}

#[test]
fn edit_by_key_that_deletes_a_mention_drops_only_that_one() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_two_mentions(&mut app);

    start_edit_by_key(&mut app, ts);
    backspace_keys(&mut app, " and @Bob".len());
    type_keys(&mut app, " bye");
    let (wire, mentions) = send_edit_by_key(&mut app);
    assert_eq!(wire, "hi \u{FFFC} bye");
    assert_eq!(mentions, vec![(3, ALICE_UUID_867.to_string())]);
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "hi @Alice bye");
    assert_eq!(mention_texts_867(live), vec!["@Alice"]);
    assert_eq!(live.mentions.len(), 1);
}

#[test]
fn edit_by_key_that_breaks_a_mentions_name_drops_only_that_one() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_two_mentions(&mut app);

    start_edit_by_key(&mut app, ts);
    backspace_keys(&mut app, 1);
    type_keys(&mut app, "!");
    let (wire, mentions) = send_edit_by_key(&mut app);
    assert_eq!(wire, "hi \u{FFFC} and @Bo!");
    assert_eq!(mentions, vec![(3, ALICE_UUID_867.to_string())]);
    assert_eq!(mention_texts_867(msg_852(&app, "+1", ts)), vec!["@Alice"]);
}

#[test]
fn edit_by_key_of_attachment_message_keeps_prefix_and_mention() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    app.autocomplete.pending_mentions =
        vec![("Alice".to_string(), Some(ALICE_UUID_867.to_string()))];
    let ts = compose_852(&mut app, "hey @Alice");

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, "hey @Alice");
    type_keys(&mut app, " now");
    let (wire, mentions) = send_edit_by_key(&mut app);
    assert_eq!(wire, "hey \u{FFFC} now");
    assert_eq!(mentions, vec![(4, ALICE_UUID_867.to_string())]);
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "[image: photo.jpg] hey @Alice now");
    assert_eq!(mention_texts_867(live), vec!["@Alice"]);
    drop(app);

    let fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, "[image: photo.jpg] hey @Alice now");
    assert_eq!(mention_texts_867(reloaded), vec!["@Alice"]);
}

#[test]
fn edit_by_key_keeps_a_mention_of_an_unnamed_uuid_as_shown() {
    // Dave was picked from a member list; no contact names his uuid, so
    // the message shows the picked name, and the edit must keep it bound.
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_mention_867(&mut app, "hi @Dave", "Dave", DAVE_UUID_867);

    start_edit_by_key(&mut app, ts);
    type_keys(&mut app, "!");
    let (wire, mentions) = send_edit_by_key(&mut app);
    assert_eq!(wire, "hi \u{FFFC}!");
    assert_eq!(mentions, vec![(3, DAVE_UUID_867.to_string())]);
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "hi @Dave!");
    assert_eq!(mention_texts_867(live), vec!["@Dave"]);
}

#[test]
fn edit_by_key_drops_stale_picks_from_the_composer() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "hi @Al");
    // A pick left from a draft the edit replaces must not bind in it.
    app.active_conversation = Some("+1".to_string());
    let idx = app.store.conversations["+1"].find_msg_idx(ts).unwrap();
    app.scroll.focused_index = Some(idx);
    app.mode = InputMode::Normal;
    app.autocomplete.pending_mentions = vec![("Al".to_string(), Some(AL_UUID_876.to_string()))];
    route_key_edit(&mut app, KeyCode::Char('e'));
    assert!(app.autocomplete.pending_mentions.is_empty());
    let (wire, mentions) = send_edit_by_key(&mut app);
    assert_eq!(wire, "hi @Al");
    assert!(mentions.is_empty());
}

// --- #880: an edit started by key keeps styles; an edit can drop a caption ---

/// Press Enter on an edit; returns the wire edit request.
fn send_edit_req_880(app: &mut App) -> SendRequest {
    match route_key_edit(app, KeyCode::Enter) {
        Some(req @ SendRequest::Edit { .. }) => req,
        _ => panic!("expected SendRequest::Edit"),
    }
}

/// An edit request's wire (body, mentions, styles).
type EditWire880<'a> = (
    &'a str,
    &'a Vec<(usize, String)>,
    &'a Vec<(usize, usize, StyleType)>,
);

/// The wire (body, mentions, styles) of an edit request.
fn edit_wire_880(req: &SendRequest) -> EditWire880<'_> {
    let SendRequest::Edit {
        body,
        mentions,
        text_styles,
        ..
    } = req
    else {
        panic!("expected SendRequest::Edit");
    };
    (body, mentions, text_styles)
}

const ALL_STYLES_880: &str = "*bold* _it_ ~gone~ `code` ||spoil|| plain";

#[test]
fn edit_by_key_without_changes_round_trips_every_style() {
    let (mut app, db_path) = app_with_file_db();
    let ts = compose_852(&mut app, ALL_STYLES_880);
    let sent = msg_852(&app, "+1", ts).clone();
    let expected_styles = vec![
        (0, 4, StyleType::Bold),
        (5, 2, StyleType::Italic),
        (8, 4, StyleType::Strikethrough),
        (13, 4, StyleType::Monospace),
        (18, 5, StyleType::Spoiler),
    ];

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, ALL_STYLES_880);
    let req = send_edit_req_880(&mut app);
    let (body, mentions, styles) = edit_wire_880(&req);
    assert_eq!(body, "bold it gone code spoil plain");
    assert!(mentions.is_empty());
    assert_eq!(styles, &expected_styles);
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, sent.body);
    assert_eq!(live.style_ranges, sent.style_ranges);
    assert!(live.is_edited);
    drop(app);

    // After a restart the row's persisted styles rebuild the same markup.
    let mut fresh = restart_852(&db_path);
    assert_eq!(msg_852(&fresh, "+1", ts).style_ranges, sent.style_ranges);
    start_edit_by_key(&mut fresh, ts);
    assert_eq!(fresh.input.buffer, ALL_STYLES_880);
    let req = send_edit_req_880(&mut fresh);
    assert_eq!(edit_wire_880(&req).2, &expected_styles);
    assert_eq!(msg_852(&fresh, "+1", ts).style_ranges, sent.style_ranges);
}

#[test]
fn edit_by_key_with_changes_keeps_the_untouched_styles() {
    let (mut app, db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "*bold* and _it_");

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, "*bold* and _it_");
    type_keys(&mut app, " now");
    let req = send_edit_req_880(&mut app);
    let (body, _, styles) = edit_wire_880(&req);
    assert_eq!(body, "bold and it now");
    assert_eq!(
        styles,
        &vec![(0, 4, StyleType::Bold), (9, 2, StyleType::Italic)]
    );
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "bold and it now");
    assert_eq!(
        styled_texts_867(live),
        vec![("bold", StyleType::Bold), ("it", StyleType::Italic)]
    );
    drop(app);

    let mut fresh = restart_852(&db_path);
    start_edit_by_key(&mut fresh, ts);
    assert_eq!(fresh.input.buffer, "*bold* and _it_ now");
    // Deleting the italic span's closer leaves only bold styled.
    backspace_keys(&mut fresh, " now".len() + 1);
    let req = send_edit_req_880(&mut fresh);
    let (body, _, styles) = edit_wire_880(&req);
    assert_eq!(body, "bold and _it");
    assert_eq!(styles, &vec![(0, 4, StyleType::Bold)]);
    let live = msg_852(&fresh, "+1", ts);
    assert_eq!(styled_texts_867(live), vec![("bold", StyleType::Bold)]);
}

#[test]
fn edit_by_key_round_trips_styles_and_mentions_together() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    app.store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "Bob".to_string());
    app.autocomplete.pending_mentions = vec![
        ("Alice".to_string(), Some(ALICE_UUID_867.to_string())),
        ("Bob".to_string(), Some(BOB_UUID_852.to_string())),
    ];
    let text = "*hi @Alice* and ~@Bob~ ok";
    let ts = compose_852(&mut app, text);
    let expect = |req: &SendRequest| {
        let (body, mentions, styles) = edit_wire_880(req);
        assert_eq!(body, "hi \u{FFFC} and \u{FFFC} ok");
        assert_eq!(
            mentions,
            &vec![
                (3, ALICE_UUID_867.to_string()),
                (9, BOB_UUID_852.to_string())
            ]
        );
        assert_eq!(
            styles,
            &vec![(0, 4, StyleType::Bold), (9, 1, StyleType::Strikethrough)]
        );
    };

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, text);
    expect(&send_edit_req_880(&mut app));
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "hi @Alice and @Bob ok");
    assert_eq!(mention_texts_867(live), vec!["@Alice", "@Bob"]);
    assert_eq!(
        styled_texts_867(live),
        vec![
            ("hi @Alice", StyleType::Bold),
            ("@Bob", StyleType::Strikethrough)
        ]
    );
    drop(app);

    let mut fresh = restart_852(&db_path);
    fresh
        .store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    fresh
        .store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "Bob".to_string());
    start_edit_by_key(&mut fresh, ts);
    assert_eq!(fresh.input.buffer, text);
    expect(&send_edit_req_880(&mut fresh));
}

#[test]
fn edit_by_key_of_styled_attachment_caption_keeps_prefix_and_styles() {
    let (mut app, db_path) = app_with_file_db();
    app.pending_attachment = Some(std::path::PathBuf::from("/tmp/photo.jpg"));
    let ts = compose_852(&mut app, "look *here*");
    assert_eq!(msg_852(&app, "+1", ts).body, "[image: photo.jpg] look here");

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, "look *here*");
    let req = send_edit_req_880(&mut app);
    assert_eq!(edit_wire_880(&req).2, &vec![(5, 4, StyleType::Bold)]);
    drop(app);

    let mut fresh = restart_852(&db_path);
    start_edit_by_key(&mut fresh, ts);
    assert_eq!(fresh.input.buffer, "look *here*");
    let req = send_edit_req_880(&mut fresh);
    assert_eq!(edit_wire_880(&req).2, &vec![(5, 4, StyleType::Bold)]);
    let live = msg_852(&fresh, "+1", ts);
    assert_eq!(live.body, "[image: photo.jpg] look here");
    assert_eq!(styled_texts_867(live), vec![("here", StyleType::Bold)]);
}

/// Styles markup can't write back losslessly: the edit loads the text
/// plain, says so, and an unchanged send carries no styles.
#[rstest]
#[case::overlapping("abcdefgh", vec![(0, 4, StyleType::Bold), (2, 6, StyleType::Italic)])]
#[case::nested_same_span("both", vec![(0, 4, StyleType::Bold), (0, 4, StyleType::Italic)])]
#[case::nested_inner("outer inner", vec![(0, 11, StyleType::Bold), (6, 11, StyleType::Italic)])]
#[case::marker_after_letter("foobar", vec![(3, 6, StyleType::Bold)])]
#[case::marker_before_letter("foobar", vec![(0, 3, StyleType::Bold)])]
#[case::inside_url("see https://ex.com/a ok", vec![(12, 18, StyleType::Italic)])]
#[case::ends_on_url("see https://ex.com/a", vec![(4, 20, StyleType::Bold)])]
#[case::across_newline("a\nb", vec![(0, 3, StyleType::Bold)])]
#[case::edge_whitespace("a b ", vec![(1, 4, StyleType::Bold)])]
#[case::empty_range("ab", vec![(1, 1, StyleType::Bold)])]
fn edit_by_key_of_unwritable_styles_loads_plain_text(
    #[case] body: &str,
    #[case] ranges: Vec<(usize, usize, StyleType)>,
) {
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "x");
    // As a message synced from another of our devices may arrive.
    let conv = app.store.conversations.get_mut("+1").unwrap();
    let idx = conv.find_msg_idx(ts).unwrap();
    conv.messages[idx].body = body.to_string();
    conv.messages[idx].style_ranges = ranges;

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, body);
    assert!(
        app.status_message.contains("styles"),
        "status explains the dropped styles: {:?}",
        app.status_message
    );
    let req = send_edit_req_880(&mut app);
    assert!(edit_wire_880(&req).2.is_empty());
    assert!(msg_852(&app, "+1", ts).style_ranges.is_empty());
}

/// Markup that would break a mention's binding: a marker inside its
/// `@Name` (bold on "Alice" but not its "@"), or monospace over it (as a
/// message from another device may carry), which keeps it text (#882).
#[rstest]
#[case::inside_the_name((4, 9, StyleType::Bold))]
#[case::monospace_over_the_name((3, 9, StyleType::Monospace))]
fn edit_by_key_with_a_marker_that_breaks_a_mention_loads_plain_text(
    #[case] range: (usize, usize, StyleType),
) {
    let (mut app, _db_path) = app_with_file_db();
    app.store
        .uuid_to_name
        .insert(ALICE_UUID_867.to_string(), "Alice".to_string());
    let ts = compose_mention_867(&mut app, "hi @Alice", "Alice", ALICE_UUID_867);
    let conv = app.store.conversations.get_mut("+1").unwrap();
    let idx = conv.find_msg_idx(ts).unwrap();
    conv.messages[idx].style_ranges = vec![range];

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, "hi @Alice");
    assert!(app.status_message.contains("styles"));
    let req = send_edit_req_880(&mut app);
    let (body, mentions, styles) = edit_wire_880(&req);
    assert_eq!(body, "hi \u{FFFC}");
    assert_eq!(mentions, &vec![(3, ALICE_UUID_867.to_string())]);
    assert!(styles.is_empty());
}

#[test]
fn edit_by_key_of_unstyled_text_with_literal_markers_warns() {
    // No styles, but the text reads as markup: sending it back would
    // style it, so the edit says so.
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "x");
    let conv = app.store.conversations.get_mut("+1").unwrap();
    let idx = conv.find_msg_idx(ts).unwrap();
    conv.messages[idx].body = "a *b* c".to_string();
    conv.messages[idx].style_ranges.clear();

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, "a *b* c");
    assert!(app.status_message.contains("styles"));
}

#[test]
fn edit_by_key_of_plain_message_sets_no_status() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "snake_case and 2 * 3");
    app.status_message.clear();
    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, "snake_case and 2 * 3");
    assert!(app.status_message.is_empty(), "{:?}", app.status_message);
}

/// An empty edit sends nothing, for a text message and for an attachment's
/// caption alike (removing a caption waits on a live check that other
/// clients keep the attachment), and says why on the status line.
#[rstest]
#[case::text(None, "hi")]
#[case::image_caption(Some("/tmp/photo.jpg"), "[image: photo.jpg] hi")]
#[case::file_caption(Some("/tmp/notes.pdf"), "[attachment: notes.pdf] hi")]
fn edit_by_key_to_empty_sends_nothing(#[case] attachment: Option<&str>, #[case] body: &str) {
    let (mut app, db_path) = app_with_file_db();
    app.pending_attachment = attachment.map(std::path::PathBuf::from);
    let ts = compose_852(&mut app, "*hi*");
    assert_eq!(msg_852(&app, "+1", ts).body, body);

    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, "*hi*");
    backspace_keys(&mut app, "*hi*".len());
    let req = route_key_edit(&mut app, KeyCode::Enter);
    assert!(
        !matches!(req, Some(SendRequest::Edit { .. })),
        "an empty edit is not sent"
    );
    assert!(
        app.status_message.contains("empty"),
        "{:?}",
        app.status_message
    );
    assert_eq!(app.editing_message, None);
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, body);
    assert!(!live.is_edited);
    assert_eq!(styled_texts_867(live), vec![("hi", StyleType::Bold)]);
    drop(app);

    let fresh = restart_852(&db_path);
    let reloaded = msg_852(&fresh, "+1", ts);
    assert_eq!(reloaded.body, body);
    assert!(!reloaded.is_edited);
    assert_eq!(styled_texts_867(reloaded), vec![("hi", StyleType::Bold)]);
}

// --- #881: an edit sends its text as the body, never as a command ---

/// Our own message with `body`, sent to "+1" from another device: sync
/// (or another client) can bring text that reads as a command.
fn synced_own_881(app: &mut App, ts: i64, body: &str) {
    let mut m = make_msg_with_ts(&app.account.clone(), Some(body), None, true, ts);
    m.destination = Some("+1".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));
    assert_eq!(msg_852(app, "+1", ts).body, body);
}

/// Once an edit is sent: no command ran and the composer left edit mode.
fn assert_sent_as_edit_881(app: &App, sidebar_visible: bool) {
    assert!(!app.should_quit, "a quit command ran");
    assert_eq!(app.active_overlay(), None);
    assert_eq!(app.active_conversation.as_deref(), Some("+1"));
    assert_eq!(app.sidebar_visible, sidebar_visible);
    assert!(app.editing_message.is_none(), "still in edit mode");
    assert!(app.input.buffer.is_empty());
}

#[rstest]
#[case::help("/help")]
#[case::quit_alias(":q")]
#[case::quit_long_alias(":quit")]
#[case::quit("/quit")]
#[case::part("/part")]
#[case::join("/join +2")]
#[case::sidebar("/sb")]
#[case::unknown("/bogus")]
fn edit_by_key_of_command_text_sends_it_as_the_body(#[case] body: &str) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    synced_own_881(&mut app, ts, body);
    let sidebar = app.sidebar_visible;

    // Unchanged: Enter sends the text back as the edit.
    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, body);
    let (wire, _) = send_edit_by_key(&mut app);
    assert_eq!(wire, body);
    assert_sent_as_edit_881(&app, sidebar);
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, body);
    assert!(live.is_edited);
    drop(app);

    // After a restart, a changed edit (which can open /join's contact
    // completion) is sent as text too.
    let mut fresh = restart_852(&db_path);
    assert_eq!(msg_852(&fresh, "+1", ts).body, body);
    assert!(msg_852(&fresh, "+1", ts).is_edited);
    let sidebar = fresh.sidebar_visible;
    start_edit_by_key(&mut fresh, ts);
    type_keys(&mut fresh, " again");
    let (wire, _) = send_edit_by_key(&mut fresh);
    let expected = format!("{body} again");
    assert_eq!(wire, expected);
    assert_sent_as_edit_881(&fresh, sidebar);
    assert_eq!(msg_852(&fresh, "+1", ts).body, expected);
    drop(fresh);
    assert_eq!(msg_852(&restart_852(&db_path), "+1", ts).body, expected);
}

#[test]
fn edit_by_key_typed_into_a_command_sends_it_as_the_body() {
    let (mut app, db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "hi");
    let sidebar = app.sidebar_visible;

    start_edit_by_key(&mut app, ts);
    backspace_keys(&mut app, 2);
    // No command completion in an edit: Enter on it would rewrite the
    // text and run the command.
    type_keys(&mut app, "/hel");
    assert_eq!(app.active_overlay(), None);
    type_keys(&mut app, "p");
    assert_eq!(app.active_overlay(), None);
    let (wire, _) = send_edit_by_key(&mut app);
    assert_eq!(wire, "/help");
    assert_sent_as_edit_881(&app, sidebar);
    assert_eq!(msg_852(&app, "+1", ts).body, "/help");
    drop(app);
    assert_eq!(msg_852(&restart_852(&db_path), "+1", ts).body, "/help");
}

#[test]
fn edit_by_key_still_completes_mentions() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "hi");
    start_edit_by_key(&mut app, ts);
    type_keys(&mut app, " @");
    assert_eq!(app.active_overlay(), Some(OverlayKind::Autocomplete));
}

/// An edit's text is trimmed exactly as a send's is: the ends lose their
/// whitespace, the inside keeps it.
#[test]
fn edit_by_key_trims_the_ends_like_a_send_and_keeps_inner_whitespace() {
    let (mut app, db_path) = app_with_file_db();
    let sent_ts = compose_852(&mut app, "  a \n\n  b  ");
    let sent = msg_852(&app, "+1", sent_ts).body.clone();
    assert_eq!(sent, "a \n\n  b");

    let ts = compose_852(&mut app, "x");
    start_edit_by_key(&mut app, ts);
    backspace_keys(&mut app, 1);
    type_keys(&mut app, "  a ");
    let newline = app.handle_insert_key(KeyModifiers::SHIFT, KeyCode::Enter);
    assert_composer_key(newline);
    let newline = app.handle_insert_key(KeyModifiers::SHIFT, KeyCode::Enter);
    assert_composer_key(newline);
    type_keys(&mut app, "  b  ");
    assert_eq!(app.input.buffer, "  a \n\n  b  ");
    let (wire, _) = send_edit_by_key(&mut app);
    assert_eq!(wire, sent);
    assert!(app.editing_message.is_none());
    assert_eq!(msg_852(&app, "+1", ts).body, sent);
    drop(app);
    assert_eq!(msg_852(&restart_852(&db_path), "+1", ts).body, sent);
}

#[test]
fn edit_by_key_of_untrimmed_synced_text_is_trimmed_like_a_send() {
    // Another client may send ends a send from here would trim; an edit
    // from here sends what a send from here would.
    let (mut app, _db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    synced_own_881(&mut app, ts, "  indented  ");
    start_edit_by_key(&mut app, ts);
    assert_eq!(app.input.buffer, "  indented  ");
    let (wire, _) = send_edit_by_key(&mut app);
    assert_eq!(wire, "indented");
    assert_eq!(msg_852(&app, "+1", ts).body, "indented");
}

#[test]
fn edit_by_key_to_whitespace_only_sends_nothing_and_leaves_edit_mode() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "hi");
    start_edit_by_key(&mut app, ts);
    backspace_keys(&mut app, 2);
    type_keys(&mut app, "   ");
    let req = route_key_edit(&mut app, KeyCode::Enter);
    assert!(!matches!(req, Some(SendRequest::Edit { .. })));
    assert!(app.status_message.contains("empty"));
    assert!(app.editing_message.is_none());
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "hi");
    assert!(!live.is_edited);
}

#[test]
fn edit_by_key_cancelled_with_esc_leaves_edit_mode_and_the_message() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    synced_own_881(&mut app, ts, "/help");
    start_edit_by_key(&mut app, ts);
    type_keys(&mut app, "!");
    assert!(route_key_edit(&mut app, KeyCode::Esc).is_none());
    assert!(app.editing_message.is_none());
    assert_eq!(app.active_overlay(), None);
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "/help");
    assert!(!live.is_edited);
}

// --- #883: an edit converts only the shortcodes typed during it ---

/// The emoji a shortcode converts to.
fn emoji_883(code: &str) -> String {
    let emoji = crate::input::replace_shortcodes(code);
    assert_ne!(emoji, code, "{code} is a shortcode");
    emoji
}

#[test]
fn edit_by_key_keeps_the_originals_literal_shortcodes() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    synced_own_881(&mut app, ts, "I :heart: it");

    start_edit_by_key(&mut app, ts);
    let (wire, _) = send_edit_by_key(&mut app);
    assert_eq!(wire, "I :heart: it");
    assert_eq!(msg_852(&app, "+1", ts).body, "I :heart: it");
    drop(app);

    // After a restart, the shortcodes an edit types convert, the same
    // code included, and the original's still don't.
    let mut fresh = restart_852(&db_path);
    assert_eq!(msg_852(&fresh, "+1", ts).body, "I :heart: it");
    start_edit_by_key(&mut fresh, ts);
    type_keys(&mut fresh, " :smile: :heart:");
    let (wire, _) = send_edit_by_key(&mut fresh);
    let expected = format!(
        "I :heart: it {} {}",
        emoji_883(":smile:"),
        emoji_883(":heart:")
    );
    assert_eq!(wire, expected);
    assert_eq!(msg_852(&fresh, "+1", ts).body, expected);
    drop(fresh);
    assert_eq!(msg_852(&restart_852(&db_path), "+1", ts).body, expected);
}

#[test]
fn edit_by_key_converts_a_shortcode_completed_by_typing() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    synced_own_881(&mut app, ts, "say :heart");
    start_edit_by_key(&mut app, ts);
    type_keys(&mut app, ":");
    let (wire, _) = send_edit_by_key(&mut app);
    assert_eq!(wire, format!("say {}", emoji_883(":heart:")));
}

#[test]
fn edit_by_key_converts_a_shortcode_formed_by_deleting() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    synced_own_881(&mut app, ts, "x :heartt:");
    start_edit_by_key(&mut app, ts);
    assert_composer_key(route_key_edit(&mut app, KeyCode::Left));
    backspace_keys(&mut app, 1);
    assert_eq!(app.input.buffer, "x :heart:");
    let (wire, _) = send_edit_by_key(&mut app);
    assert_eq!(wire, format!("x {}", emoji_883(":heart:")));
}

#[test]
fn edit_by_key_typed_between_and_around_literal_shortcodes_converts_only_its_own() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    synced_own_881(&mut app, ts, "a :heart: b :heart: c");
    start_edit_by_key(&mut app, ts);
    assert_composer_key(route_key_edit(&mut app, KeyCode::Home));
    type_keys(&mut app, ":wave: ");
    for _ in 0.."a :heart: b".chars().count() {
        assert_composer_key(route_key_edit(&mut app, KeyCode::Right));
    }
    type_keys(&mut app, " :smile:");
    assert_composer_key(route_key_edit(&mut app, KeyCode::End));
    type_keys(&mut app, " :heart:");
    let (wire, _) = send_edit_by_key(&mut app);
    let expected = format!(
        "{} a :heart: b {} :heart: c {}",
        emoji_883(":wave:"),
        emoji_883(":smile:"),
        emoji_883(":heart:")
    );
    assert_eq!(wire, expected);
    assert_eq!(msg_852(&app, "+1", ts).body, expected);
    drop(app);
    assert_eq!(msg_852(&restart_852(&db_path), "+1", ts).body, expected);
}

#[test]
fn a_new_message_still_converts_every_shortcode() {
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "I :heart: it");
    assert_eq!(
        msg_852(&app, "+1", ts).body,
        format!("I {} it", emoji_883(":heart:"))
    );
}

// --- #882: a picked mention wrapped in style markers ---

/// A message's wire (body, mentions, styles), owned.
type Wire882 = (String, Vec<(usize, String)>, Vec<(usize, usize, StyleType)>);

/// Send `text` in the 1:1 with "+1" with Bob picked; the request's wire and
/// the local echo's timestamp.
fn send_with_bob_882(app: &mut App, text: &str) -> (Wire882, i64) {
    app.store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "Bob".to_string());
    app.autocomplete.pending_mentions = vec![("Bob".to_string(), Some(BOB_UUID_852.to_string()))];
    if !app.store.conversations.contains_key("+1") {
        app.store
            .get_or_create_conversation("+1", "Alice", false, &app.db);
    }
    app.active_conversation = Some("+1".to_string());
    app.input.buffer = text.to_string();
    app.input.cursor = app.input.buffer.len();
    let Some(SendRequest::Message {
        body,
        mentions,
        text_styles,
        local_ts_ms,
        ..
    }) = app.handle_input()
    else {
        panic!("expected SendRequest::Message");
    };
    sent_as_is(app, "+1", local_ts_ms);
    ((body, mentions, text_styles), local_ts_ms)
}

/// Edit the message at `ts` by key and send it unchanged: the composer text
/// the edit loaded, and the edit's wire.
fn unchanged_edit_882(app: &mut App, ts: i64) -> (String, Wire882) {
    start_edit_by_key(app, ts);
    let loaded = app.input.buffer.clone();
    let req = send_edit_req_880(app);
    let (body, mentions, styles) = edit_wire_880(&req);
    (loaded, (body.to_string(), mentions.clone(), styles.clone()))
}

/// The shown (body, mention texts, styled texts) of `msg`.
fn shown_882(msg: &DisplayMessage) -> (String, Vec<String>, Vec<(String, StyleType)>) {
    (
        msg.body.clone(),
        mention_texts_867(msg)
            .into_iter()
            .map(String::from)
            .collect(),
        styled_texts_867(msg)
            .into_iter()
            .map(|(t, st)| (t.to_string(), st))
            .collect(),
    )
}

/// Each style marker around a picked mention binds it (the `_` closer
/// right after the name used not to), with the mention and the style over
/// the same placeholder on the wire. The same holds after a restart and
/// through an unchanged edit started by key.
#[rstest]
#[case::italic("hi _@Bob_ ok", StyleType::Italic, "hi \u{FFFC} ok", 3, (3, 1), "@Bob")]
#[case::italic_alone("_@Bob_", StyleType::Italic, "\u{FFFC}", 0, (0, 1), "@Bob")]
#[case::italic_span_ends_on_name("_hi @Bob_ ok", StyleType::Italic, "hi \u{FFFC} ok", 3, (0, 4), "hi @Bob")]
#[case::italic_span_starts_on_name("_@Bob hi_", StyleType::Italic, "\u{FFFC} hi", 0, (0, 4), "@Bob hi")]
#[case::bold("hi *@Bob* ok", StyleType::Bold, "hi \u{FFFC} ok", 3, (3, 1), "@Bob")]
#[case::strikethrough("hi ~@Bob~ ok", StyleType::Strikethrough, "hi \u{FFFC} ok", 3, (3, 1), "@Bob")]
#[case::spoiler("hi ||@Bob|| ok", StyleType::Spoiler, "hi \u{FFFC} ok", 3, (3, 1), "@Bob")]
#[case::spoiler_alone("||@Bob||", StyleType::Spoiler, "\u{FFFC}", 0, (0, 1), "@Bob")]
fn a_styled_mention_binds_on_send_reload_and_edit(
    #[case] text: &str,
    #[case] style: StyleType,
    #[case] wire_body: &str,
    #[case] mention_at: usize,
    #[case] wire_style: (usize, usize),
    #[case] styled_text: &str,
) {
    let (mut app, db_path) = app_with_file_db();
    let expected_wire: Wire882 = (
        wire_body.to_string(),
        vec![(mention_at, BOB_UUID_852.to_string())],
        vec![(wire_style.0, wire_style.1, style)],
    );
    let body = parse_markup_body_882(text);
    let expected_shown = (
        body.clone(),
        vec!["@Bob".to_string()],
        vec![(styled_text.to_string(), style)],
    );

    let (wire, ts) = send_with_bob_882(&mut app, text);
    assert_eq!(wire, expected_wire, "first send");
    assert_eq!(shown_882(msg_852(&app, "+1", ts)), expected_shown);

    let (loaded, wire) = unchanged_edit_882(&mut app, ts);
    assert_eq!(loaded, text, "edit loads the markup back");
    assert!(
        !app.status_message.contains("styles"),
        "{}",
        app.status_message
    );
    assert_eq!(wire, expected_wire, "edit");
    assert_eq!(shown_882(msg_852(&app, "+1", ts)), expected_shown);
    drop(app);

    let mut fresh = restart_852(&db_path);
    fresh
        .store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "Bob".to_string());
    assert_eq!(
        shown_882(msg_852(&fresh, "+1", ts)),
        expected_shown,
        "reload"
    );
    let (loaded, wire) = unchanged_edit_882(&mut fresh, ts);
    assert_eq!(loaded, text, "edit after reload loads the markup back");
    assert_eq!(wire, expected_wire, "edit after reload");
    assert_eq!(shown_882(msg_852(&fresh, "+1", ts)), expected_shown);
}

fn parse_markup_body_882(text: &str) -> String {
    crate::compose::parse_markup(text).body
}

/// Monospace is literal text, like a code span: a picked `@Name` inside
/// one stays text on the wire and on screen, so every client shows the
/// same monospace `@Bob` and nobody is notified. One outside it binds.
#[rstest]
#[case::alone("`@Bob`", "@Bob", vec![], vec![(0, 4)])]
#[case::in_a_span("hi `ping @Bob` ok", "hi ping @Bob ok", vec![], vec![(3, 9)])]
#[case::second_one_outside("`@Bob` and @Bob", "@Bob and \u{FFFC}", vec![9], vec![(0, 4)])]
fn a_mention_inside_monospace_stays_text(
    #[case] text: &str,
    #[case] wire_body: &str,
    #[case] mention_at: Vec<usize>,
    #[case] mono: Vec<(usize, usize)>,
) {
    let (mut app, db_path) = app_with_file_db();
    let expected_wire: Wire882 = (
        wire_body.to_string(),
        mention_at
            .iter()
            .map(|&at| (at, BOB_UUID_852.to_string()))
            .collect(),
        mono.iter()
            .map(|&(s, l)| (s, l, StyleType::Monospace))
            .collect(),
    );
    let (wire, ts) = send_with_bob_882(&mut app, text);
    assert_eq!(wire, expected_wire);
    let live = msg_852(&app, "+1", ts).clone();
    assert_eq!(live.body, parse_markup_body_882(text));
    // On screen, the mention highlight matches the wire: only an @Bob
    // outside the monospace span is one.
    let highlighted: Vec<(usize, usize)> = live.mention_ranges.clone();
    assert_eq!(highlighted.len(), mention_at.len());
    for &(s, _) in &highlighted {
        assert!(
            !live
                .style_ranges
                .iter()
                .any(|&(ms, me, st)| st == StyleType::Monospace && ms <= s && s < me),
            "mention highlighted inside monospace"
        );
    }
    drop(app);

    let mut fresh = restart_852(&db_path);
    fresh
        .store
        .uuid_to_name
        .insert(BOB_UUID_852.to_string(), "Bob".to_string());
    assert_eq!(msg_852(&fresh, "+1", ts).mention_ranges, highlighted);
    assert_eq!(msg_852(&fresh, "+1", ts).style_ranges, live.style_ranges);
    let (loaded, wire) = unchanged_edit_882(&mut fresh, ts);
    assert_eq!(loaded, text);
    assert_eq!(wire, expected_wire, "edit after reload");
}

/// A marker inside the `@Name` cuts the mention: it stays text on the wire
/// and is not highlighted on screen either.
#[rstest]
fn a_marker_inside_the_name_leaves_it_text_on_both_sides() {
    let (mut app, _db_path) = app_with_file_db();
    let (wire, ts) = send_with_bob_882(&mut app, "hi @*Bob*");
    assert_eq!(
        wire,
        ("hi @Bob".to_string(), vec![], vec![(4, 3, StyleType::Bold)])
    );
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "hi @Bob");
    assert!(live.mention_ranges.is_empty(), "highlighted but not sent");
}

/// Markers are read on the text as typed, then the mention is bound, so a
/// marker that is literal on screen stays literal on the wire: `@Bob*x*`
/// is not bold (a letter precedes the `*`), even though the placeholder
/// that replaces `@Bob` on the wire is not a letter.
#[rstest]
fn a_literal_marker_after_a_mention_stays_literal_on_the_wire() {
    let (mut app, _db_path) = app_with_file_db();
    let (wire, ts) = send_with_bob_882(&mut app, "@Bob*x*");
    assert_eq!(
        wire,
        (
            "\u{FFFC}*x*".to_string(),
            vec![(0, BOB_UUID_852.to_string())],
            vec![]
        )
    );
    let live = msg_852(&app, "+1", ts);
    assert_eq!(live.body, "@Bob*x*");
    assert!(live.style_ranges.is_empty());
    assert_eq!(mention_texts_867(live), vec!["@Bob"]);
}

/// A literal `_` (not a closing marker) right after the name still reads
/// as part of a longer word.
#[rstest]
#[case("hi @Bob_jr")]
#[case("_x @Bob_jr_")]
fn a_literal_underscore_after_the_name_still_blocks_the_mention(#[case] text: &str) {
    let (mut app, _db_path) = app_with_file_db();
    let (wire, ts) = send_with_bob_882(&mut app, text);
    assert!(wire.1.is_empty(), "{wire:?}");
    assert!(msg_852(&app, "+1", ts).mention_ranges.is_empty());
}
// --- U16 PR D (#643): profile names for non-contacts ---
//
// The native engine names group members and message-request senders who
// are not synced contacts from their Signal profile. A profile name is
// display-only: it must never make the sender a known contact, or a
// message request silently stops being one (#873's regression risk).

const STRANGER_D: &str = "0b0b0b0b-1111-2222-3333-444444444444";
const GROUP_D: &str = "Z3JvdXAtZA==";

fn profile_names_d(entries: &[(&str, &str)]) -> SignalEvent {
    SignalEvent::ProfileNames(
        entries
            .iter()
            .map(|(id, name)| crate::signal::types::ProfileNameEntry {
                id: id.to_string(),
                uuid: id.to_string(),
                name: name.to_string(),
            })
            .collect(),
    )
}

fn stranger_says_d(app: &mut App, ts_ms: i64) {
    let m = make_msg_with_ts(STRANGER_D, Some("hi"), None, false, ts_ms);
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

fn group_says_d(app: &mut App, sender: &str, ts_ms: i64) {
    let m = make_msg_with_ts(sender, Some("hey"), Some(GROUP_D), false, ts_ms);
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

#[rstest]
fn profile_name_names_a_message_request_without_accepting_it(mut app: App) {
    stranger_says_d(&mut app, 1_000);
    assert!(!app.store.conversations[STRANGER_D].accepted, "a request");
    assert_eq!(app.store.conversations[STRANGER_D].name, STRANGER_D);

    app.handle_signal_event(profile_names_d(&[(STRANGER_D, "Bob")]));

    let conv = &app.store.conversations[STRANGER_D];
    assert_eq!(conv.name, "Bob", "the request shows the profile name");
    assert_eq!(conv.messages[0].sender, "Bob", "and so does its row");
    assert!(!conv.accepted, "a profile name is not a contact");
    assert!(
        !app.store.contact_names.contains_key(STRANGER_D),
        "never a contact-name entry"
    );
    // A second message from the same stranger is still a request.
    stranger_says_d(&mut app, 2_000);
    assert!(!app.store.conversations[STRANGER_D].accepted);
    assert_eq!(
        app.store.conversations[STRANGER_D].messages[1].sender,
        "Bob"
    );
}

#[test]
fn a_profile_named_request_stays_a_request_across_a_restart() {
    let (mut app, db_path) = app_with_file_db();
    stranger_says_d(&mut app, 1_000);
    app.handle_signal_event(profile_names_d(&[(STRANGER_D, "Bob")]));
    drop(app);

    // Restart: the native directory sends synced contacts only (the
    // nameless first-sight row is filtered engine-side), then the cached
    // profile names.
    let mut fresh = restart_852(&db_path);
    fresh.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+15550001111".to_string()),
        name: Some("Ada".to_string()),
        uuid: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".to_string()),
        username: None,
        expiration_timer: None,
    }]));
    fresh.handle_signal_event(profile_names_d(&[(STRANGER_D, "Bob")]));

    let conv = &fresh.store.conversations[STRANGER_D];
    assert!(!conv.accepted, "the restart must not accept the request");
    assert_eq!(conv.name, "Bob");
    assert_eq!(conv.messages[0].sender, "Bob", "the label was persisted");
    assert!(!fresh.store.contact_names.contains_key(STRANGER_D));
}

#[test]
fn profile_names_backfill_fallback_sender_labels_in_groups() {
    let (mut app, db_path) = app_with_file_db();
    group_says_d(&mut app, STRANGER_D, 1_000);
    let mut named = make_msg_with_ts("+15550001111", Some("yo"), Some(GROUP_D), false, 2_000);
    named.source_name = Some("Ada".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(named));
    let fragment = crate::conversation_store::short_name(STRANGER_D);
    assert_eq!(
        msg_852(&app, GROUP_D, 1_000).sender,
        fragment,
        "uuid fragment"
    );

    app.handle_signal_event(profile_names_d(&[(STRANGER_D, "Bob")]));

    assert_eq!(msg_852(&app, GROUP_D, 1_000).sender, "Bob");
    assert_eq!(msg_852(&app, GROUP_D, 2_000).sender, "Ada", "untouched");
    assert_eq!(
        app.store.conversations[GROUP_D].name, GROUP_D,
        "a group is never renamed after a member"
    );
    let reloaded = reload_messages(&db_path, GROUP_D);
    let senders: Vec<&str> = reloaded.iter().map(|m| m.sender.as_str()).collect();
    assert_eq!(senders, vec!["Bob", "Ada"], "persisted");
    assert_eq!(
        app.store.uuid_to_name.get(STRANGER_D).map(String::as_str),
        Some("Bob"),
        "mentions of the member resolve too"
    );
}

#[rstest]
fn a_profile_name_labels_later_messages_from_a_non_contact(mut app: App) {
    app.handle_signal_event(profile_names_d(&[(STRANGER_D, "Bob")]));
    group_says_d(&mut app, STRANGER_D, 1_000);
    assert_eq!(msg_852(&app, GROUP_D, 1_000).sender, "Bob");

    stranger_says_d(&mut app, 2_000);
    let conv = &app.store.conversations[STRANGER_D];
    assert_eq!(conv.name, "Bob");
    assert!(!conv.accepted, "known by profile only: still a request");
}

#[rstest]
#[case::contact_list_first(true)]
#[case::profile_names_first(false)]
fn a_contact_name_beats_a_profile_name(mut app: App, #[case] contacts_first: bool) {
    stranger_says_d(&mut app, 1_000);
    let contacts = SignalEvent::ContactList(vec![Contact {
        number: None,
        name: Some("Robert".to_string()),
        uuid: Some(STRANGER_D.to_string()),
        username: None,
        expiration_timer: None,
    }]);
    if contacts_first {
        app.handle_signal_event(contacts);
        app.handle_signal_event(profile_names_d(&[(STRANGER_D, "Bob")]));
    } else {
        app.handle_signal_event(profile_names_d(&[(STRANGER_D, "Bob")]));
        app.handle_signal_event(contacts);
    }
    assert_eq!(app.store.conversations[STRANGER_D].name, "Robert");
    assert_eq!(
        app.store.uuid_to_name.get(STRANGER_D).map(String::as_str),
        Some("Robert")
    );
    // New rows take the contact name.
    group_says_d(&mut app, STRANGER_D, 3_000);
    assert_eq!(msg_852(&app, GROUP_D, 3_000).sender, "Robert");
}

#[rstest]
fn a_new_profile_name_relabels_rows_the_old_one_named(mut app: App) {
    group_says_d(&mut app, STRANGER_D, 1_000);
    app.handle_signal_event(profile_names_d(&[(STRANGER_D, "Bob")]));
    stranger_says_d(&mut app, 2_000);
    app.handle_signal_event(profile_names_d(&[(STRANGER_D, "Bobby")]));
    assert_eq!(msg_852(&app, GROUP_D, 1_000).sender, "Bobby");
    assert_eq!(app.store.conversations[STRANGER_D].name, "Bobby");
    assert_eq!(
        app.store.conversations[STRANGER_D].messages[0].sender,
        "Bobby"
    );
}

#[rstest]
fn a_blank_profile_name_changes_nothing(mut app: App) {
    stranger_says_d(&mut app, 1_000);
    app.handle_signal_event(profile_names_d(&[(STRANGER_D, "  ")]));
    assert_eq!(app.store.conversations[STRANGER_D].name, STRANGER_D);
    assert!(!app.store.uuid_to_name.contains_key(STRANGER_D));
}

// --- #861: reads sync to our own devices, whatever the receipt setting ---
//
// Official clients tell their other devices what was read (SyncMessage.read)
// even with read receipts off: the receipt goes to the contact, the sync to
// ourselves. signal-cli's sendReceipt sends both (ManagerImpl.java:816-819).

const ALICE_861: &str = "+15550008611";

/// An accepted 1:1 conversation with Alice.
fn accepted_861(app: &mut App) {
    app.store
        .get_or_create_conversation(ALICE_861, "Alice", false, &app.db);
    app.store
        .conversations
        .get_mut(ALICE_861)
        .expect("created")
        .accepted = true;
}

#[rstest]
fn reading_in_the_open_chat_queues_a_read_sync_with_receipts_off(mut app: App) {
    app.sync.active = false;
    app.send_read_receipts = false;
    accepted_861(&mut app);
    app.active_conversation = Some(ALICE_861.to_string());

    let msg = make_msg_with_ts(ALICE_861, Some("hi"), None, false, 1_700_000_000_001);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    assert!(app.pending.read_receipts.is_empty(), "receipts stay off");
    assert_eq!(
        app.pending.read_syncs,
        vec![(ALICE_861.to_string(), 1_700_000_000_001)]
    );
}

#[rstest]
fn reading_in_the_open_chat_queues_receipt_and_sync_with_receipts_on(mut app: App) {
    app.sync.active = false;
    app.send_read_receipts = true;
    accepted_861(&mut app);
    app.active_conversation = Some(ALICE_861.to_string());

    let msg = make_msg_with_ts(ALICE_861, Some("hi"), None, false, 1_700_000_000_002);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    assert_eq!(
        queued_receipts(&app),
        vec![(ALICE_861.to_string(), vec![1_700_000_000_002])]
    );
    assert_eq!(
        app.pending.read_syncs,
        vec![(ALICE_861.to_string(), 1_700_000_000_002)]
    );
}

/// Read receipts wait for the engine, and go by the settings when it is back
/// (#946).
#[rstest]
#[case::sent(true, false, 1)]
#[case::switched_off_meanwhile(false, false, 0)]
#[case::blocked_meanwhile(true, true, 0)]
fn read_receipts_wait_for_the_engine(
    mut app: App,
    #[case] send: bool,
    #[case] blocked: bool,
    #[case] expected: usize,
) {
    app.handle_signal_event(blocked_on_phone_895(&[], &[]));
    app.connected = false;
    app.queue_single_read_receipt(ALICE_861, ALICE_861, 1_700_000_000_001);
    assert!(app.take_read_receipts().is_empty());
    assert_eq!(app.pending.read_receipts.len(), 1, "still waiting");

    app.send_read_receipts = send;
    if blocked {
        app.blocked.conversations.insert(ALICE_861.to_string());
    }
    app.connected = true;
    assert_eq!(app.take_read_receipts().len(), expected);
    assert!(app.take_read_receipts().is_empty(), "only once");
}

#[rstest]
fn opening_a_chat_syncs_its_unread_messages(mut app: App) {
    app.send_read_receipts = false;
    accepted_861(&mut app);
    for ts in [1_700_000_000_010, 1_700_000_000_011] {
        let msg = make_msg_with_ts(ALICE_861, Some("hi"), None, false, ts);
        app.handle_signal_event(SignalEvent::MessageReceived(msg));
    }
    assert!(app.pending.read_syncs.is_empty(), "nothing read yet");

    app.join_conversation(ALICE_861);

    assert!(app.pending.read_receipts.is_empty());
    assert_eq!(
        app.pending.read_syncs,
        vec![
            (ALICE_861.to_string(), 1_700_000_000_010),
            (ALICE_861.to_string(), 1_700_000_000_011),
        ]
    );
}

/// A message request gets no read receipt (the stranger must not learn we
/// looked), but our own devices still learn it was read.
#[rstest]
fn an_unaccepted_chat_syncs_reads_but_sends_no_receipt(mut app: App) {
    app.send_read_receipts = true;
    let msg = make_msg_with_ts(ALICE_861, Some("hi"), None, false, 1_700_000_000_020);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(!app.store.conversations[ALICE_861].accepted);

    app.queue_read_receipts_for_conv(ALICE_861, 0);

    assert!(app.pending.read_receipts.is_empty());
    assert_eq!(
        app.pending.read_syncs,
        vec![(ALICE_861.to_string(), 1_700_000_000_020)]
    );
}

#[rstest]
fn own_and_system_rows_are_not_synced_as_read(mut app: App) {
    app.send_read_receipts = false;
    accepted_861(&mut app);
    let mut mine = make_msg_with_ts(
        &app.account.clone(),
        Some("me"),
        None,
        true,
        1_700_000_000_030,
    );
    mine.destination = Some(ALICE_861.to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(mine));
    app.handle_signal_event(SignalEvent::SystemMessage {
        conv_id: ALICE_861.to_string(),
        is_group: false,
        body: "system".to_string(),
        timestamp: chrono::DateTime::from_timestamp_millis(1_700_000_000_031).unwrap(),
        timestamp_ms: 1_700_000_000_031,
    });

    app.queue_read_receipts_for_conv(ALICE_861, 0);

    assert!(app.pending.read_syncs.is_empty());
}

/// During the initial sync burst nothing counts as read yet; end_sync
/// syncs what the open chat received, like it sends the receipts.
#[rstest]
fn reads_during_the_sync_burst_wait_for_end_sync(mut app: App) {
    app.send_read_receipts = false;
    accepted_861(&mut app);
    app.active_conversation = Some(ALICE_861.to_string());
    app.sync.active = true;

    let msg = make_msg_with_ts(ALICE_861, Some("hi"), None, false, 1_700_000_000_040);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    assert!(app.pending.read_syncs.is_empty(), "not read mid-burst");

    app.end_sync();
    assert_eq!(
        app.pending.read_syncs,
        vec![(ALICE_861.to_string(), 1_700_000_000_040)]
    );
}

/// A read that came FROM the phone is not echoed back to it.
#[rstest]
fn a_read_sync_from_the_phone_is_not_echoed(mut app: App) {
    app.send_read_receipts = true;
    accepted_861(&mut app);
    let msg = make_msg_with_ts(ALICE_861, Some("hi"), None, false, 1_700_000_000_050);
    app.handle_signal_event(SignalEvent::MessageReceived(msg));

    app.handle_signal_event(SignalEvent::ReadSyncReceived {
        read_messages: vec![(ALICE_861.to_string(), 1_700_000_000_050)],
    });
    app.join_conversation(ALICE_861);

    assert!(app.pending.read_syncs.is_empty());
    assert!(app.pending.read_receipts.is_empty());
}

#[rstest]
fn read_syncs_drain_in_batches(mut app: App) {
    assert!(app.pending.take_read_sync_batches().is_empty());

    let total = 2 * crate::domain::READ_SYNC_BATCH + 7;
    app.pending.read_syncs = (0..total as i64)
        .map(|i| (ALICE_861.to_string(), 1_700_000_000_000 + i))
        .collect();

    let batches = app.pending.take_read_sync_batches();
    let sizes: Vec<usize> = batches
        .iter()
        .map(|req| match req {
            SendRequest::ReadSync { messages } => messages.len(),
            _ => panic!("expected ReadSync"),
        })
        .collect();
    assert_eq!(
        sizes,
        vec![
            crate::domain::READ_SYNC_BATCH,
            crate::domain::READ_SYNC_BATCH,
            7
        ]
    );
    assert!(app.pending.read_syncs.is_empty(), "drained");
    let SendRequest::ReadSync { messages } = &batches[0] else {
        panic!("expected ReadSync");
    };
    assert_eq!(messages[0], (ALICE_861.to_string(), 1_700_000_000_000));
}

// --- #860: "Delete for me" on the phone deletes the same message here ---
//
// Exactly siggy's own local delete (tombstone every row of the message),
// and only on an exact (conversation, author, timestamp) match: a sync that
// matches nothing, or matches ambiguously, deletes nothing (KTD-2).

fn delete_for_me_860(app: &mut App, conv_id: &str, author: &str, ts: i64) {
    app.handle_signal_event(SignalEvent::DeleteForMeReceived {
        conv_id: conv_id.to_string(),
        target_author: author.to_string(),
        target_timestamp: ts,
    });
}

#[test]
fn delete_for_me_tombstones_the_text_and_attachment_rows_of_its_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    receive_866(
        &mut app,
        ALICE_866,
        None,
        ts,
        Some("original"),
        None,
        vec![image_866("pic.png")],
    );

    delete_for_me_860(&mut app, ALICE_866, ALICE_866, ts);

    let expected = vec![
        row_866(ALICE_866, "[deleted]", false, true),
        row_866(ALICE_866, "[deleted]", false, true),
    ];
    assert_eq!(live_rows_866(&app, ALICE_866, ts), expected);
    drop(app);
    assert_eq!(reloaded_rows_866(&db_path, ALICE_866, ts), expected);
}

#[test]
fn delete_for_me_of_an_own_message_tombstones_it() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_100;
    let account = app.account.clone();
    let mut mine = make_msg_with_ts(&account, Some("mine"), None, true, ts);
    mine.destination = Some(ALICE_866.to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(mine));
    assert!(msg_862(&app, ALICE_866, ts).is_outgoing());

    delete_for_me_860(&mut app, ALICE_866, &account, ts);

    assert!(msg_862(&app, ALICE_866, ts).is_deleted);
    drop(app);
    let reloaded = reload_messages(&db_path, ALICE_866);
    assert!(
        reloaded
            .iter()
            .any(|m| m.timestamp_ms == ts && m.is_deleted)
    );
}

#[test]
fn same_ms_group_delete_for_me_removes_only_that_authors_message() {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_200;
    same_ms_pair_866(&mut app, ts);

    delete_for_me_860(&mut app, GROUP_866, BOB_866, ts);

    let expected = vec![
        row_866(ALICE_866, "from alice", false, false),
        row_866(BOB_866, "[deleted]", false, true),
    ];
    assert_eq!(live_rows_866(&app, GROUP_866, ts), expected);
    drop(app);
    assert_eq!(reloaded_rows_866(&db_path, GROUP_866, ts), expected);
}

#[rstest]
fn delete_for_me_with_the_wrong_author_deletes_nothing(mut app: App) {
    let ts = 1_700_000_000_300;
    group_text_866(&mut app, ALICE_866, ts, "from alice");

    delete_for_me_860(&mut app, GROUP_866, BOB_866, ts);
    // Our own messages are not a wildcard either.
    let account = app.account.clone();
    delete_for_me_860(&mut app, GROUP_866, &account, ts);

    assert_eq!(
        live_rows_866(&app, GROUP_866, ts),
        vec![row_866(ALICE_866, "from alice", false, false)]
    );
}

#[rstest]
fn delete_for_me_in_the_wrong_conversation_deletes_nothing(mut app: App) {
    let ts = 1_700_000_000_400;
    receive_866(&mut app, ALICE_866, None, ts, Some("1:1"), None, vec![]);
    group_text_866(&mut app, ALICE_866, ts, "group");

    delete_for_me_860(&mut app, GROUP_866, ALICE_866, ts + 1);
    delete_for_me_860(&mut app, BOB_866, ALICE_866, ts);

    assert_eq!(
        live_rows_866(&app, ALICE_866, ts),
        vec![row_866(ALICE_866, "1:1", false, false)]
    );
    assert_eq!(
        live_rows_866(&app, GROUP_866, ts),
        vec![row_866(ALICE_866, "group", false, false)]
    );
    assert!(
        !app.store.conversations.contains_key(BOB_866),
        "a delete never creates a conversation"
    );
}

/// A row written before sender ids were stored (schema v6) matches every
/// author, so a delete at its timestamp could hit the wrong message: the
/// sync is ambiguous there and deletes nothing.
#[rstest]
fn delete_for_me_next_to_a_legacy_row_deletes_nothing(mut app: App) {
    let ts = 1_700_000_000_500;
    group_text_866(&mut app, ALICE_866, ts, "from alice");
    app.db
        .insert_message(GROUP_866, "Someone", "", "legacy", false, None, ts)
        .expect("legacy row");

    delete_for_me_860(&mut app, GROUP_866, ALICE_866, ts);

    let rows = app.db.load_messages_page(GROUP_866, 50, 0).unwrap();
    assert!(
        rows.iter().all(|m| !m.is_deleted),
        "nothing deleted: {:?}",
        rows_866(&rows, ts)
    );
    assert!(!msg_862(&app, GROUP_866, ts).is_deleted);
}

/// The phone names the author by ACI; rows are keyed by number when the
/// contact list pairs them. Same account, so the delete applies.
#[rstest]
fn delete_for_me_by_uuid_matches_rows_keyed_by_number(mut app: App) {
    let uuid = "aaaaaaaa-8600-4000-8000-000000000001";
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(ALICE_866.to_string()),
        name: Some("Alice".to_string()),
        uuid: Some(uuid.to_string()),
        username: None,
        expiration_timer: None,
    }]));
    let ts = 1_700_000_000_600;
    receive_866(&mut app, ALICE_866, None, ts, Some("hi"), None, vec![]);

    delete_for_me_860(&mut app, ALICE_866, uuid, ts);

    assert!(msg_862(&app, ALICE_866, ts).is_deleted);
}

/// Journal replay delivers the same delete again: still one tombstone,
/// nothing else touched.
#[rstest]
fn delete_for_me_replay_is_idempotent(mut app: App) {
    let ts = 1_700_000_000_700;
    receive_866(&mut app, ALICE_866, None, ts, Some("hi"), None, vec![]);
    receive_866(
        &mut app,
        ALICE_866,
        None,
        ts + 1,
        Some("next"),
        None,
        vec![],
    );

    delete_for_me_860(&mut app, ALICE_866, ALICE_866, ts);
    delete_for_me_860(&mut app, ALICE_866, ALICE_866, ts);

    assert!(msg_862(&app, ALICE_866, ts).is_deleted);
    assert!(!msg_862(&app, ALICE_866, ts + 1).is_deleted);
}

// --- #887: on signal-cli, a name in the envelope is not a contact ---
//
// signal-cli's `sourceName` is nickname, else contact name, else profile
// name (ManagerImpl.getContactOrProfileName), with nothing saying which.
// A stranger's first message carries their profile key, so their profile
// name shows up there. Only the contact list makes someone a contact; a
// name from an envelope (message, typing, reaction, edit, pin, vote) is
// display-only, like a native profile name (U16 PR D).

const STRANGER_887: &str = "+15550008870";
const GROUP_887: &str = "Z3JvdXAtODg3";

fn stranger_says_887(app: &mut App, ts_ms: i64) {
    let mut m = make_msg_with_ts(STRANGER_887, Some("hi"), None, false, ts_ms);
    m.source_name = Some("Mallory".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

fn in_group_887(app: &mut App, sender: &str, name: &str, ts_ms: i64) {
    let mut m = make_msg_with_ts(sender, Some("hey"), Some(GROUP_887), false, ts_ms);
    m.source_name = Some(name.to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

/// An event from the stranger that carries their name (or, for a
/// receipt, no name at all).
fn named_event_887(kind: &str) -> SignalEvent {
    let sender = STRANGER_887.to_string();
    let name = Some("Mallory".to_string());
    match kind {
        "typing" => SignalEvent::TypingIndicator {
            sender,
            sender_name: name,
            is_typing: true,
            group_id: None,
        },
        "receipt" => SignalEvent::ReceiptReceived {
            sender,
            receipt_type: ReceiptKind::Read,
            timestamps: vec![1_000],
        },
        "reaction" => SignalEvent::ReactionReceived {
            conv_id: sender.clone(),
            emoji: "👍".to_string(),
            sender,
            sender_name: name,
            target_author: "+10000000000".to_string(),
            target_timestamp: 1_000,
            is_remove: false,
        },
        "edit" => SignalEvent::EditReceived {
            conv_id: sender.clone(),
            sender,
            sender_name: name,
            target_timestamp: 1_000,
            new_body: "edited".to_string(),
            mentions: vec![],
            text_styles: vec![],
            new_timestamp: 1_001,
            is_outgoing: false,
        },
        "pin" => SignalEvent::PinReceived {
            conv_id: sender.clone(),
            sender: sender.clone(),
            sender_name: name,
            target_author: sender,
            target_timestamp: 1_000,
            duration_seconds: -1,
        },
        "vote" => SignalEvent::PollVoteReceived {
            conv_id: sender.clone(),
            target_timestamp: 1_000,
            voter: sender,
            voter_name: name,
            option_indexes: vec![0],
            vote_count: 1,
        },
        other => panic!("unknown kind {other}"),
    }
}

#[rstest]
#[case::typing("typing")]
#[case::receipt("receipt")]
#[case::reaction("reaction")]
#[case::edit("edit")]
#[case::pin("pin")]
#[case::vote("vote")]
fn a_strangers_named_events_do_not_accept_their_request(mut app: App, #[case] kind: &str) {
    app.handle_signal_event(named_event_887(kind));
    stranger_says_887(&mut app, 2_000);

    let conv = &app.store.conversations[STRANGER_887];
    assert!(
        !conv.accepted,
        "a {kind} must not make the sender a contact"
    );
    assert_eq!(conv.name, "Mallory");
    assert!(!app.store.contact_names.contains_key(STRANGER_887));
}

#[rstest]
fn a_stranger_named_in_a_group_is_still_a_request_in_a_1to1(mut app: App) {
    in_group_887(&mut app, STRANGER_887, "Mallory", 1_000);
    stranger_says_887(&mut app, 2_000);
    assert!(!app.store.conversations[STRANGER_887].accepted);
}

#[rstest]
fn a_strangers_second_message_is_still_a_request(mut app: App) {
    stranger_says_887(&mut app, 1_000);
    stranger_says_887(&mut app, 2_000);
    let conv = &app.store.conversations[STRANGER_887];
    assert!(!conv.accepted);
    assert_eq!(conv.messages.len(), 2);
}

/// Startup order on signal-cli: queued messages can land before the
/// listContacts reply. A contact's first message then reads as a request
/// until the contact list arrives and accepts it.
#[rstest]
fn a_contacts_first_message_is_accepted_once_the_contact_list_lands(mut app: App) {
    stranger_says_887(&mut app, 1_000);
    assert!(!app.store.conversations[STRANGER_887].accepted);

    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(STRANGER_887.to_string()),
        name: Some("Mal (work)".to_string()),
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));

    let conv = &app.store.conversations[STRANGER_887];
    assert!(conv.accepted);
    assert_eq!(
        conv.name, "Mal (work)",
        "the contact name beats the profile name"
    );
    assert_eq!(app.store.person_name(STRANGER_887), Some("Mal (work)"));
}

#[rstest]
fn a_known_contact_is_accepted_whatever_the_envelope_says(mut app: App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(STRANGER_887.to_string()),
        name: Some("Mal (work)".to_string()),
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));
    stranger_says_887(&mut app, 1_000);
    let conv = &app.store.conversations[STRANGER_887];
    assert!(conv.accepted);
    assert_eq!(
        conv.messages[0].sender, "Mallory",
        "rows keep the envelope name"
    );
}

/// Existing users: a 1:1 that the old gate accepted (or the user did) is
/// stored accepted. Nothing reclassifies it: the gate only runs when a
/// conversation is created, and the contact list only ever accepts.
#[test]
fn a_conversation_accepted_before_887_stays_accepted() {
    let (mut app, db_path) = app_with_file_db();
    app.store
        .get_or_create_conversation(STRANGER_887, "Mallory", false, &app.db);
    assert!(app.store.conversations[STRANGER_887].accepted);
    drop(app);

    let mut fresh = restart_852(&db_path);
    // A contact list without them, then more traffic from them.
    fresh.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some("+15550001111".to_string()),
        name: Some("Ada".to_string()),
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));
    fresh.handle_signal_event(named_event_887("typing"));
    stranger_says_887(&mut fresh, 1_000);

    assert!(fresh.store.conversations[STRANGER_887].accepted);
    drop(fresh);
    let again = restart_852(&db_path);
    assert!(
        again.store.conversations[STRANGER_887].accepted,
        "persisted"
    );
}

#[test]
fn a_request_from_a_named_stranger_stays_a_request_across_a_restart() {
    let (mut app, db_path) = app_with_file_db();
    stranger_says_887(&mut app, 1_000);
    drop(app);

    let mut fresh = restart_852(&db_path);
    fresh.handle_signal_event(SignalEvent::ContactList(vec![]));
    stranger_says_887(&mut fresh, 2_000);
    let conv = &fresh.store.conversations[STRANGER_887];
    assert!(!conv.accepted);
    assert_eq!(conv.name, "Mallory");
}

// Moving envelope names out of contact_names must not lose them from
// the places that show a person: reactions, pins, quotes (#887).

#[rstest]
fn a_non_contacts_reaction_shows_their_envelope_name(mut app: App) {
    in_group_887(&mut app, "+15550001111", "Ada", 1_000);
    in_group_887(&mut app, STRANGER_887, "Mallory", 2_000);
    app.handle_signal_event(SignalEvent::ReactionReceived {
        conv_id: GROUP_887.to_string(),
        emoji: "👍".to_string(),
        sender: STRANGER_887.to_string(),
        sender_name: Some("Mallory".to_string()),
        target_author: "+15550001111".to_string(),
        target_timestamp: 1_000,
        is_remove: false,
    });
    let reactions = &msg_852(&app, GROUP_887, 1_000).reactions;
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].sender, "Mallory");
}

#[rstest]
fn a_non_contacts_pin_names_them(mut app: App) {
    in_group_887(&mut app, STRANGER_887, "Mallory", 1_000);
    app.handle_signal_event(SignalEvent::PinReceived {
        conv_id: GROUP_887.to_string(),
        sender: STRANGER_887.to_string(),
        sender_name: Some("Mallory".to_string()),
        target_author: STRANGER_887.to_string(),
        target_timestamp: 1_000,
        duration_seconds: -1,
    });
    let last = app.store.conversations[GROUP_887].messages.last().unwrap();
    assert!(last.is_system);
    assert_eq!(last.body, "Mallory pinned a message");
}

#[rstest]
fn a_quote_of_a_non_contact_names_them(mut app: App) {
    in_group_887(&mut app, STRANGER_887, "Mallory", 1_000);
    let mut reply = make_msg_with_ts("+15550001111", Some("re"), Some(GROUP_887), false, 2_000);
    reply.source_name = Some("Ada".to_string());
    reply.quote = Some((1_000, STRANGER_887.to_string(), "hey".to_string()));
    app.handle_signal_event(SignalEvent::MessageReceived(reply));
    let quote = msg_852(&app, GROUP_887, 2_000).quote.as_ref().unwrap();
    assert_eq!(quote.author, "Mallory");
    assert_eq!(quote.author_id, STRANGER_887);
}

// A new request asks the backend to re-read the contact list, so a
// contact added since startup (or whose first message beat the startup
// list) is promoted by handle_contact_list's auto-accept (#887). The
// signal-cli adapter debounces it (backend/signal_cli.rs tests).

#[rstest]
fn a_new_request_wants_a_contact_refresh(mut app: App) {
    assert!(!app.pending.contacts_refresh);
    stranger_says_887(&mut app, 1_000);
    assert!(app.pending.contacts_refresh);
}

#[rstest]
#[case::known_contact("known")]
#[case::outgoing("outgoing")]
#[case::group("group")]
#[case::existing_request("existing")]
fn only_a_new_request_wants_a_contact_refresh(mut app: App, #[case] kind: &str) {
    match kind {
        "known" => {
            app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
                number: Some(STRANGER_887.to_string()),
                name: Some("Mal".to_string()),
                uuid: None,
                username: None,
                expiration_timer: None,
            }]));
            stranger_says_887(&mut app, 1_000);
        }
        "outgoing" => {
            let mut m = make_msg_with_ts("+10000000000", Some("yo"), None, true, 1_000);
            m.destination = Some(STRANGER_887.to_string());
            app.handle_signal_event(SignalEvent::MessageReceived(m));
        }
        "group" => in_group_887(&mut app, STRANGER_887, "Mallory", 1_000),
        "existing" => {
            stranger_says_887(&mut app, 1_000);
            app.pending.contacts_refresh = false;
            stranger_says_887(&mut app, 2_000);
        }
        other => panic!("unknown kind {other}"),
    }
    assert!(!app.pending.contacts_refresh, "{kind}");
}

/// The refresh's reply, through the real listContacts parser: a contact
/// added on the phone since startup is promoted, while a stranger whom
/// signal-cli also lists (they sent a timed message) stays a request.
#[rstest]
fn the_refreshed_contact_list_promotes_a_contact_but_not_a_stranger(mut app: App) {
    const ALICE: &str = "+15550001111";
    let mut alice = make_msg_with_ts(ALICE, Some("it's me"), None, false, 1_000);
    alice.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(alice));
    let mut mallory = make_msg_with_ts(STRANGER_887, Some("hi"), None, false, 2_000);
    mallory.source_name = Some("Mallory".to_string());
    mallory.expires_in_seconds = 604_800;
    app.handle_signal_event(SignalEvent::MessageReceived(mallory));
    assert!(!app.store.conversations[ALICE].accepted);
    assert!(!app.store.conversations[STRANGER_887].accepted);

    let reply = serde_json::json!([
        {"number": ALICE, "name": "Alice Cell", "profileSharing": false,
         "messageExpirationTime": 0, "profile": {"givenName": "Alice"}},
        {"number": STRANGER_887, "name": "", "profileSharing": false,
         "messageExpirationTime": 604800, "profile": {"givenName": "Mallory"}}
    ]);
    let event = crate::signal::parse::parse_rpc_result("listContacts", &reply, None)
        .expect("a ContactList");
    app.handle_signal_event(event);

    let alice = &app.store.conversations[ALICE];
    assert!(alice.accepted, "promoted by the refresh");
    assert_eq!(alice.name, "Alice Cell");
    let mallory = &app.store.conversations[STRANGER_887];
    assert!(!mallory.accepted, "a stranger stays a request");
    assert_eq!(mallory.name, "Mallory");
}

// A request the contact list promotes gets the side effects its messages
// were denied while it was a request (#887): one new-message notification
// (same rules as a regular incoming message, newest message as the
// content) and, if it is open, the read receipts that were withheld.

const ALICE_887: &str = "+15550001111";

fn alice_says_887(app: &mut App, body: &str, ts_ms: i64) {
    let mut m = make_msg_with_ts(ALICE_887, Some(body), None, false, ts_ms);
    m.source_name = Some("Alice".to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

fn alice_is_a_contact_887(app: &mut App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(ALICE_887.to_string()),
        name: Some("Alice Cell".to_string()),
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));
}

/// Desktop notifications shown so far on this test thread, drained.
fn shown_887() -> Vec<(String, String)> {
    crate::app::DESKTOP_NOTIFICATIONS_SHOWN.with(|n| std::mem::take(&mut *n.borrow_mut()))
}

fn live_app_887() -> App {
    let mut app = app();
    app.sync.active = false;
    app.notifications.desktop_notifications = true;
    app.notifications.notification_preview = crate::domain::NotificationPreview::Full;
    shown_887();
    app
}

#[test]
fn a_promoted_request_notifies_once_with_its_newest_message() {
    let mut app = live_app_887();
    alice_says_887(&mut app, "first", 1_000);
    alice_says_887(&mut app, "second", 2_000);
    assert!(!app.store.conversations[ALICE_887].accepted);
    assert!(!app.notifications.pending_bell, "a request rings nothing");
    assert!(shown_887().is_empty());

    alice_is_a_contact_887(&mut app);

    assert!(app.store.conversations[ALICE_887].accepted);
    assert!(app.notifications.pending_bell);
    assert_eq!(
        shown_887(),
        vec![("Alice".to_string(), "second".to_string())],
        "one notification, for the newest message"
    );
    assert_eq!(app.store.conversations[ALICE_887].unread, 2, "unchanged");

    // Already accepted: a later contact list promotes nothing.
    app.notifications.pending_bell = false;
    alice_is_a_contact_887(&mut app);
    assert!(!app.notifications.pending_bell);
    assert!(shown_887().is_empty());
}

/// What a regular incoming message from a contact produces under some
/// settings, and what promoting a request does under the same settings.
fn outcomes_887(setup: fn(&mut App)) -> [(bool, Vec<(String, String)>); 2] {
    let mut regular = live_app_887();
    setup(&mut regular);
    alice_is_a_contact_887(&mut regular);
    alice_says_887(&mut regular, "second", 2_000);
    let regular_out = (regular.notifications.pending_bell, shown_887());

    let mut promoted = live_app_887();
    setup(&mut promoted);
    alice_says_887(&mut promoted, "first", 1_000);
    alice_says_887(&mut promoted, "second", 2_000);
    alice_is_a_contact_887(&mut promoted);
    let promoted_out = (promoted.notifications.pending_bell, shown_887());
    [regular_out, promoted_out]
}

#[rstest]
#[case::defaults(|_: &mut App| {})]
#[case::muted(|a: &mut App| {
    a.muted_conversations.insert(ALICE_887.to_string(), MuteState::Permanent);
})]
#[case::blocked(|a: &mut App| { a.blocked.conversations.insert(ALICE_887.to_string()); })]
#[case::direct_off(|a: &mut App| a.notifications.notify_direct = false)]
#[case::desktop_off(|a: &mut App| a.notifications.desktop_notifications = false)]
#[case::sender_only(|a: &mut App| {
    a.notifications.notification_preview = crate::domain::NotificationPreview::Sender;
})]
fn a_promoted_request_notifies_like_a_regular_message(#[case] setup: fn(&mut App)) {
    let [regular, promoted] = outcomes_887(setup);
    assert_eq!(promoted, regular);
}

#[test]
fn promoting_the_open_request_notifies_nothing_and_sends_withheld_receipts() {
    let mut app = live_app_887();
    app.send_read_receipts = true;
    app.active_conversation = Some(ALICE_887.to_string());
    alice_says_887(&mut app, "first", 1_000);
    alice_says_887(&mut app, "second", 2_000);
    assert!(
        app.pending.read_receipts.is_empty(),
        "withheld from a request"
    );
    let syncs = app.pending.read_syncs.len();
    assert_eq!(syncs, 2, "our devices learn of the reads regardless");

    alice_is_a_contact_887(&mut app);

    assert!(!app.notifications.pending_bell, "the open chat was seen");
    assert!(shown_887().is_empty());
    assert_eq!(
        queued_receipts(&app),
        vec![(ALICE_887.to_string(), vec![1_000, 2_000])]
    );
    assert_eq!(app.pending.read_syncs.len(), syncs, "no second read sync");
}

#[rstest]
#[case::receipts_off(false, true)]
#[case::not_open(true, false)]
fn promoting_a_request_queues_no_receipts_unless_open_and_enabled(
    #[case] receipts_on: bool,
    #[case] open: bool,
) {
    let mut app = live_app_887();
    app.send_read_receipts = receipts_on;
    if open {
        app.active_conversation = Some(ALICE_887.to_string());
    }
    alice_says_887(&mut app, "first", 1_000);
    alice_is_a_contact_887(&mut app);
    assert!(app.pending.read_receipts.is_empty());
}

#[test]
fn a_stranger_the_contact_list_does_not_promote_stays_silent() {
    let mut app = live_app_887();
    stranger_says_887(&mut app, 1_000);
    alice_is_a_contact_887(&mut app);
    assert!(!app.store.conversations[STRANGER_887].accepted);
    assert!(!app.notifications.pending_bell);
    assert!(shown_887().is_empty());
}

/// Promoted by the startup listing while the backlog is still draining:
/// its messages count toward the post-sync digest, exactly as a contact's
/// backlog messages do, instead of notifying on their own.
#[test]
fn a_request_promoted_during_the_sync_burst_joins_the_digest() {
    let mut app = live_app_887();
    app.sync.active = true;
    alice_says_887(&mut app, "first", 1_000);
    alice_says_887(&mut app, "second", 2_000);
    assert!(app.sync.suppressed_notifications.is_empty(), "a request");

    alice_is_a_contact_887(&mut app);

    assert_eq!(
        app.sync.suppressed_notifications.get(ALICE_887),
        Some(&2),
        "same count a contact's two backlog messages leave"
    );
    assert!(!app.notifications.pending_bell, "nothing until the digest");
    assert!(shown_887().is_empty());

    app.end_sync();
    assert!(app.notifications.pending_bell);
    assert_eq!(
        shown_887(),
        vec![(
            "siggy".to_string(),
            "2 new messages in 1 conversation".to_string()
        )]
    );
}

/// Open during the burst: backlog messages are not marked read until
/// `end_sync`, which then sends their receipts as for any open chat.
#[test]
fn an_open_request_promoted_during_the_sync_burst_gets_receipts_at_sync_end() {
    let mut app = live_app_887();
    app.sync.active = true;
    app.send_read_receipts = true;
    app.active_conversation = Some(ALICE_887.to_string());
    alice_says_887(&mut app, "first", 1_000);
    alice_says_887(&mut app, "second", 2_000);

    alice_is_a_contact_887(&mut app);
    assert!(app.pending.read_receipts.is_empty(), "not read yet");

    app.end_sync();
    assert_eq!(
        queued_receipts(&app),
        vec![(ALICE_887.to_string(), vec![1_000, 2_000])],
        "once, at sync end"
    );
    assert!(shown_887().is_empty(), "an open chat is not notified");
}

#[test]
fn a_muted_request_promoted_during_the_sync_burst_stays_out_of_the_digest() {
    let mut app = live_app_887();
    app.sync.active = true;
    app.muted_conversations
        .insert(ALICE_887.to_string(), MuteState::Permanent);
    alice_says_887(&mut app, "first", 1_000);
    alice_is_a_contact_887(&mut app);
    assert!(app.sync.suppressed_notifications.is_empty());
}

// --- #892: a stranger's timer update or system message is a request ---
//
// #887's rule for a conversation an event creates: a missing 1:1 is a
// request unless the peer is in the contact list or the event is our
// own (sync transcript). Timer updates and system rows (missed call,
// safety number) used to create it accepted, skipping the gate. An
// existing conversation keeps its `accepted` whatever arrives.

const STRANGER_892: &str = "+15550008920";
const GROUP_892: &str = "Z3JvdXAtODky";

fn timer_892(
    conv_id: &str,
    is_group: bool,
    is_outgoing: bool,
    seconds: i64,
    ts_ms: i64,
) -> SignalEvent {
    SignalEvent::ExpirationTimerChanged {
        conv_id: conv_id.to_string(),
        is_group,
        is_outgoing,
        seconds,
        body: crate::signal::parse::helpers::format_expiration(seconds),
        timestamp: chrono::DateTime::from_timestamp_millis(ts_ms).unwrap(),
        timestamp_ms: ts_ms,
    }
}

fn system_892(conv_id: &str, is_group: bool, body: &str, ts_ms: i64) -> SignalEvent {
    SignalEvent::SystemMessage {
        conv_id: conv_id.to_string(),
        is_group,
        body: body.to_string(),
        timestamp: chrono::DateTime::from_timestamp_millis(ts_ms).unwrap(),
        timestamp_ms: ts_ms,
    }
}

fn system_rows_892(app: &App, conv_id: &str) -> Vec<String> {
    app.store.conversations[conv_id]
        .messages
        .iter()
        .filter(|m| m.is_system)
        .map(|m| m.body.clone())
        .collect()
}

/// (accepted, is_group, timer) as the DB has them.
fn db_conv_892(app: &App, conv_id: &str) -> Option<(bool, bool, i64)> {
    app.db
        .load_conversations(0)
        .unwrap()
        .into_iter()
        .find(|c| c.id == conv_id)
        .map(|c| (c.accepted, c.is_group, c.expiration_timer))
}

fn stranger_is_a_contact_892(app: &mut App) {
    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(STRANGER_892.to_string()),
        name: Some("Mal (work)".to_string()),
        uuid: None,
        username: None,
        expiration_timer: None,
    }]));
}

/// The issue's repro: the first envelope from an unknown number is a
/// pure timer update with no body.
#[rstest]
fn a_nameless_strangers_timer_update_opens_a_request(mut app: App) {
    app.handle_signal_event(timer_892(STRANGER_892, false, false, 3600, 1_000));

    let conv = &app.store.conversations[STRANGER_892];
    assert!(!conv.accepted, "a request, not an accepted chat");
    assert!(!conv.is_group);
    assert_eq!(conv.name, STRANGER_892);
    assert_eq!(conv.expiration_timer, 3600, "a request honours the timer");
    assert_eq!(
        system_rows_892(&app, STRANGER_892),
        vec!["Disappearing messages set to 1 hour"]
    );
    assert_eq!(db_conv_892(&app, STRANGER_892), Some((false, false, 3600)));
    assert!(
        app.pending.contacts_refresh,
        "the contact list may be stale: re-read it (#887)"
    );
}

/// Their later messages land in the request, not in an accepted chat.
#[rstest]
fn a_named_strangers_timer_update_opens_a_request_their_messages_join(mut app: App) {
    // Their profile name is known from a group they share with us.
    in_group_887(&mut app, STRANGER_892, "Mallory", 500);
    app.handle_signal_event(timer_892(STRANGER_892, false, false, 604_800, 1_000));

    let conv = &app.store.conversations[STRANGER_892];
    assert!(!conv.accepted);
    assert_eq!(conv.name, "Mallory");
    assert_eq!(conv.expiration_timer, 604_800);

    let mut m = make_msg_with_ts(STRANGER_892, Some("hi"), None, false, 2_000);
    m.source_name = Some("Mallory".to_string());
    m.expires_in_seconds = 604_800;
    app.handle_signal_event(SignalEvent::MessageReceived(m));
    let conv = &app.store.conversations[STRANGER_892];
    assert!(!conv.accepted, "still a request");
    assert_eq!(conv.messages.len(), 2);
}

/// Our own timer change (a sync transcript from another device) to a
/// chat siggy has not seen yet: ours, so accepted, as before.
#[rstest]
fn our_own_timer_sync_to_a_new_chat_is_accepted(mut app: App) {
    app.handle_signal_event(timer_892(STRANGER_892, false, true, 3600, 1_000));

    let conv = &app.store.conversations[STRANGER_892];
    assert!(conv.accepted);
    assert_eq!(conv.expiration_timer, 3600);
    assert_eq!(db_conv_892(&app, STRANGER_892), Some((true, false, 3600)));
    assert!(!app.pending.contacts_refresh);
}

#[rstest]
fn a_contacts_timer_update_opens_an_accepted_chat(mut app: App) {
    stranger_is_a_contact_892(&mut app);
    app.handle_signal_event(timer_892(STRANGER_892, false, false, 3600, 1_000));

    let conv = &app.store.conversations[STRANGER_892];
    assert!(conv.accepted);
    assert_eq!(conv.name, "Mal (work)");
    assert_eq!(conv.expiration_timer, 3600);
}

/// signal-cli's other 1:1 system rows: a missed call, a safety-number
/// change. Both come from the peer.
#[rstest]
#[case::missed_call("Missed voice call")]
#[case::safety_number("\u{26A0} Safety number changed")]
fn a_strangers_system_message_opens_a_request(mut app: App, #[case] body: &str) {
    app.handle_signal_event(system_892(STRANGER_892, false, body, 1_000));

    let conv = &app.store.conversations[STRANGER_892];
    assert!(!conv.accepted);
    assert_eq!(system_rows_892(&app, STRANGER_892), vec![body]);
    assert_eq!(db_conv_892(&app, STRANGER_892), Some((false, false, 0)));
    assert!(app.pending.contacts_refresh);
}

#[rstest]
fn a_contacts_system_message_opens_an_accepted_chat(mut app: App) {
    stranger_is_a_contact_892(&mut app);
    app.handle_signal_event(system_892(STRANGER_892, false, "Missed voice call", 1_000));
    assert!(app.store.conversations[STRANGER_892].accepted);
}

/// Groups are outside the gate: a group event for a group siggy has not
/// listed yet creates it accepted, and as a group.
#[rstest]
#[case::timer(timer_892(GROUP_892, true, false, 3600, 1_000))]
#[case::update(system_892(GROUP_892, true, "Group updated", 1_000))]
fn a_group_system_event_for_an_unlisted_group_is_an_accepted_group(
    mut app: App,
    #[case] event: SignalEvent,
) {
    app.handle_signal_event(event);
    let conv = &app.store.conversations[GROUP_892];
    assert!(conv.accepted);
    assert!(conv.is_group);
    assert_eq!(
        db_conv_892(&app, GROUP_892).map(|(a, g, _)| (a, g)),
        Some((true, true))
    );
}

/// Nothing flips an existing conversation: an accepted 1:1 with a
/// non-contact stays accepted through their timer update and system rows.
#[rstest]
fn a_strangers_timer_update_leaves_an_accepted_chat_accepted(mut app: App) {
    app.store
        .get_or_create_conversation(STRANGER_892, "Mallory", false, &app.db);
    app.handle_signal_event(timer_892(STRANGER_892, false, false, 3600, 1_000));
    app.handle_signal_event(system_892(STRANGER_892, false, "Missed voice call", 2_000));

    let conv = &app.store.conversations[STRANGER_892];
    assert!(conv.accepted);
    assert_eq!(conv.expiration_timer, 3600);
    assert_eq!(system_rows_892(&app, STRANGER_892).len(), 2);
    assert_eq!(db_conv_892(&app, STRANGER_892), Some((true, false, 3600)));
    assert!(
        !app.pending.contacts_refresh,
        "no new conversation, no refresh"
    );
}

/// ... and a request stays a request, even through our own timer change
/// (setting a timer is not accepting the request).
#[rstest]
fn our_own_timer_sync_leaves_a_request_a_request(mut app: App) {
    stranger_says_887(&mut app, 1_000);
    assert!(!app.store.conversations[STRANGER_887].accepted);

    app.handle_signal_event(timer_892(STRANGER_887, false, true, 3600, 2_000));
    app.handle_signal_event(system_892(STRANGER_887, false, "Missed voice call", 3_000));

    let conv = &app.store.conversations[STRANGER_887];
    assert!(!conv.accepted);
    assert_eq!(conv.expiration_timer, 3600);
    assert_eq!(db_conv_892(&app, STRANGER_887), Some((false, false, 3600)));
}

// --- #913: 1:1 sync transcripts whose peer has no known number ---
//
// signal-cli writes `destinationNumber: null` for such a peer, never leaves
// the key out. Each test takes the frames through the parser, the handler
// and the DB, for a uuid-only peer, a peer with a number (the control) and
// Note to Self.

/// A person as signal-cli addresses them: number (if known) and uuid.
#[derive(Clone, Copy)]
struct Peer913 {
    number: Option<&'static str>,
    uuid: &'static str,
}

impl Peer913 {
    /// signal-cli's `getLegacyIdentifier`, and also the conversation key.
    fn key(self) -> &'static str {
        self.number.unwrap_or(self.uuid)
    }
}

const ME_913: Peer913 = Peer913 {
    number: Some("+10000000000"),
    uuid: "99999999-8888-7777-6666-555555555555",
};
const UUID_ONLY_913: Peer913 = Peer913 {
    number: None,
    uuid: "c0c0c0c0-1111-2222-3333-444444444444",
};
const NUMBERED_913: Peer913 = Peer913 {
    number: Some("+15551234567"),
    uuid: "abcdef12-3456-7890-abcd-ef1234567890",
};

/// The keys `JsonDataMessage` always writes, plus `extra`'s.
fn data_913(ts: i64, extra: serde_json::Value) -> serde_json::Value {
    let mut data = serde_json::json!({
        "timestamp": ts, "message": null, "expiresInSeconds": 0,
        "isExpirationUpdate": false, "viewOnce": false, "isEndSession": false,
        "isProfileKeyUpdate": false, "hasProfileKey": true
    });
    for (k, v) in extra.as_object().unwrap() {
        data[k] = v.clone();
    }
    data
}

/// Feed one `receive` frame from `from` through the parser and the handler.
fn receive_frame_913(app: &mut App, from: Peer913, ts: i64, key: &str, payload: serde_json::Value) {
    let dir = crate::test_support::test_tempdir();
    receive_frame_into(app, &dir, from, ts, key, payload);
}

/// [`receive_frame_913`] with `dir` as the download directory.
fn receive_frame_into(
    app: &mut App,
    dir: &Path,
    from: Peer913,
    ts: i64,
    key: &str,
    payload: serde_json::Value,
) {
    let mut envelope = serde_json::json!({
        "source": from.key(), "sourceNumber": from.number, "sourceUuid": from.uuid,
        "sourceName": null, "sourceDevice": 1, "timestamp": ts,
        "serverReceivedTimestamp": ts, "serverDeliveredTimestamp": ts
    });
    envelope[key] = payload;
    let frame = serde_json::json!({
        "jsonrpc": "2.0", "method": "receive",
        "params": { "envelope": envelope, "account": ME_913.number }
    });
    let resp: crate::signal::types::JsonRpcResponse = serde_json::from_value(frame).unwrap();
    if let Some(event) = crate::signal::parse::parse_signal_event(&resp, dir) {
        app.handle_signal_event(event);
    }
}

/// `peer` sends us `text`.
fn incoming_913(app: &mut App, peer: Peer913, ts: i64, text: &str) {
    let data = data_913(ts, serde_json::json!({ "message": text }));
    receive_frame_913(app, peer, ts, "dataMessage", data);
}

/// Our phone's transcript of something sent to `peer`: `JsonSyncDataMessage`
/// with its three destination keys always present, plus `fields`.
fn sent_913(app: &mut App, peer: Peer913, ts: i64, fields: serde_json::Value) {
    let mut sent = fields;
    sent["destination"] = peer.key().into();
    sent["destinationNumber"] = peer.number.into();
    sent["destinationUuid"] = peer.uuid.into();
    let sync = serde_json::json!({ "sentMessage": sent });
    receive_frame_913(app, ME_913, ts, "syncMessage", sync);
}

fn sent_data_913(app: &mut App, peer: Peer913, ts: i64, extra: serde_json::Value) {
    sent_913(app, peer, ts, data_913(ts, extra));
}

fn sent_text_913(app: &mut App, peer: Peer913, ts: i64, text: &str) {
    sent_data_913(app, peer, ts, serde_json::json!({ "message": text }));
}

/// `check` holds live and after a restart, and `peer`'s chat is the only
/// one: nothing was filed under our own number or a second key.
fn live_and_reloaded_913(
    app: App,
    db_path: &std::path::Path,
    peer: Peer913,
    check: impl Fn(&App, &str),
) {
    let only_chat = |app: &App, when: &str| {
        let ids: Vec<&String> = app.store.conversations.keys().collect();
        assert_eq!(ids, [peer.key()], "{when}: only the peer's chat");
        check(app, when);
    };
    only_chat(&app, "live");
    drop(app);
    only_chat(&restart_852(db_path), "after restart");
}

const T0_913: i64 = 1_700_000_000_000;

#[rstest]
#[case::uuid_only(UUID_ONLY_913)]
#[case::numbered(NUMBERED_913)]
#[case::note_to_self(ME_913)]
fn phone_sent_message_lands_in_the_peers_chat(#[case] peer: Peer913) {
    let (mut app, db_path) = app_with_file_db();
    if peer.key() != ME_913.key() {
        incoming_913(&mut app, peer, T0_913, "from the peer");
    }
    sent_text_913(&mut app, peer, T0_913 + 1, "from the phone");

    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        let m = msg_852(app, peer.key(), T0_913 + 1);
        assert_eq!(m.body, "from the phone", "{when}");
        assert!(m.is_outgoing(), "{when}");
        assert_eq!(m.sender_id, "+10000000000", "{when}");
    });
}

#[rstest]
#[case::uuid_only(UUID_ONLY_913)]
#[case::numbered(NUMBERED_913)]
#[case::note_to_self(ME_913)]
fn phone_edit_applies_in_the_peers_chat(#[case] peer: Peer913) {
    let (mut app, db_path) = app_with_file_db();
    sent_text_913(&mut app, peer, T0_913, "typo");
    // An edit transcript has no unwrapped dataMessage keys of its own.
    let edit = serde_json::json!({ "editMessage": {
        "targetSentTimestamp": T0_913,
        "dataMessage": data_913(T0_913 + 1, serde_json::json!({ "message": "fixed" }))
    }});
    sent_913(&mut app, peer, T0_913 + 1, edit);

    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        let m = msg_852(app, peer.key(), T0_913);
        assert_eq!(m.body, "fixed", "{when}");
        assert!(m.is_edited, "{when}");
    });
}

#[rstest]
#[case::uuid_only(UUID_ONLY_913)]
#[case::numbered(NUMBERED_913)]
#[case::note_to_self(ME_913)]
fn phone_delete_applies_in_the_peers_chat(#[case] peer: Peer913) {
    let (mut app, db_path) = app_with_file_db();
    sent_text_913(&mut app, peer, T0_913, "oops");
    let delete = serde_json::json!({
        "remoteDelete": { "targetTimestamp": T0_913, "timestamp": T0_913 }
    });
    sent_data_913(&mut app, peer, T0_913 + 1, delete);

    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        assert!(msg_852(app, peer.key(), T0_913).is_deleted, "{when}");
    });
}

/// A message to act on: the peer's own, or ours in Note to Self.
fn target_message_913(app: &mut App, peer: Peer913) {
    if peer.key() == ME_913.key() {
        sent_text_913(app, peer, T0_913, "target");
    } else {
        incoming_913(app, peer, T0_913, "target");
    }
}

#[rstest]
#[case::uuid_only(UUID_ONLY_913)]
#[case::numbered(NUMBERED_913)]
#[case::note_to_self(ME_913)]
fn phone_reaction_lands_in_the_peers_chat(#[case] peer: Peer913) {
    let (mut app, db_path) = app_with_file_db();
    target_message_913(&mut app, peer);
    let reaction = serde_json::json!({ "reaction": {
        "emoji": "👍", "targetAuthor": peer.key(), "targetAuthorNumber": peer.number,
        "targetAuthorUuid": peer.uuid, "targetSentTimestamp": T0_913, "isRemove": false
    }});
    sent_data_913(&mut app, peer, T0_913 + 1, reaction);

    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        let got: Vec<(&str, &str)> = msg_852(app, peer.key(), T0_913)
            .reactions
            .iter()
            .map(|r| (r.sender.as_str(), r.emoji.as_str()))
            .collect();
        assert_eq!(got, [("you", "👍")], "{when}");
        let own = app.db.load_reactions(ME_913.key()).unwrap();
        assert_eq!(own.is_empty(), peer.key() != ME_913.key(), "{when}");
    });
}

#[rstest]
#[case::uuid_only(UUID_ONLY_913)]
#[case::numbered(NUMBERED_913)]
#[case::note_to_self(ME_913)]
fn phone_pin_and_unpin_apply_in_the_peers_chat(#[case] peer: Peer913) {
    let (mut app, db_path) = app_with_file_db();
    target_message_913(&mut app, peer);
    let pin = serde_json::json!({ "pinMessage": {
        "targetAuthor": peer.key(), "targetAuthorNumber": peer.number,
        "targetAuthorUuid": peer.uuid, "targetSentTimestamp": T0_913, "pinDurationSeconds": -1
    }});
    sent_data_913(&mut app, peer, T0_913 + 1, pin);
    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        assert!(msg_852(app, peer.key(), T0_913).is_pinned, "{when}");
    });

    let mut app = restart_852(&db_path);
    let unpin = serde_json::json!({ "unpinMessage": {
        "targetAuthor": peer.key(), "targetAuthorNumber": peer.number,
        "targetAuthorUuid": peer.uuid, "targetSentTimestamp": T0_913
    }});
    sent_data_913(&mut app, peer, T0_913 + 2, unpin);
    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        assert!(!msg_852(app, peer.key(), T0_913).is_pinned, "{when}");
    });
}

/// Create, vote and end, all from the phone.
#[rstest]
#[case::uuid_only(UUID_ONLY_913)]
#[case::numbered(NUMBERED_913)]
#[case::note_to_self(ME_913)]
fn phone_poll_lands_in_the_peers_chat(#[case] peer: Peer913) {
    let (mut app, db_path) = app_with_file_db();
    let create = serde_json::json!({ "pollCreate": {
        "question": "Lunch?", "allowMultiple": false, "options": ["yes", "no"]
    }});
    sent_data_913(&mut app, peer, T0_913, create);
    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        let poll = msg_852(app, peer.key(), T0_913).poll_data.as_ref();
        assert_eq!(poll.expect("poll").question, "Lunch?", "{when}");
        assert!(!poll.unwrap().closed, "{when}");
    });

    let mut app = restart_852(&db_path);
    let vote = serde_json::json!({ "pollVote": {
        "author": ME_913.key(), "authorNumber": ME_913.number, "authorUuid": ME_913.uuid,
        "targetSentTimestamp": T0_913, "optionIndexes": [1], "voteCount": 1
    }});
    sent_data_913(&mut app, peer, T0_913 + 1, vote);
    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        let votes = &msg_852(app, peer.key(), T0_913).poll_votes;
        assert_eq!(votes.len(), 1, "{when}");
        assert_eq!(votes[0].voter, "+10000000000", "{when}");
        assert_eq!(votes[0].option_indexes, [1], "{when}");
    });

    let mut app = restart_852(&db_path);
    let end = serde_json::json!({ "pollTerminate": { "targetSentTimestamp": T0_913 } });
    sent_data_913(&mut app, peer, T0_913 + 2, end);
    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        let poll = msg_852(app, peer.key(), T0_913).poll_data.as_ref();
        assert!(poll.expect("poll").closed, "{when}");
    });
}

#[rstest]
#[case::uuid_only(UUID_ONLY_913)]
#[case::numbered(NUMBERED_913)]
#[case::note_to_self(ME_913)]
fn phone_timer_change_applies_to_the_peers_chat(#[case] peer: Peer913) {
    let (mut app, db_path) = app_with_file_db();
    let timer = serde_json::json!({ "isExpirationUpdate": true, "expiresInSeconds": 3600 });
    sent_data_913(&mut app, peer, T0_913, timer);

    live_and_reloaded_913(app, &db_path, peer, |app, when| {
        let conv = &app.store.conversations[peer.key()];
        assert_eq!(conv.expiration_timer, 3600, "{when}");
    });
}

/// Before the fix a timer set on the phone for a uuid-only contact was
/// filed under our own number. That is not migrated: `/disappearing off`
/// in Note to Self clears it, there and on signal-cli's side.
#[test]
fn a_timer_misfiled_on_note_to_self_can_be_reset() {
    let (mut app, db_path) = app_with_file_db();
    app.handle_signal_event(timer_892(ME_913.key(), false, true, 3600, T0_913));
    app.active_conversation = Some(ME_913.key().to_string());
    app.input.buffer = "/disappearing off".to_string();
    let req = app.handle_input().expect("a request");
    assert!(matches!(
        req,
        SendRequest::UpdateExpiration { ref conv_id, is_group: false, seconds: 0 }
            if conv_id == ME_913.key()
    ));
    let worked = crate::handlers::undo::of(&app, &req).unwrap();
    crate::handlers::undo::succeed(&mut app, worked);
    live_and_reloaded_913(app, &db_path, ME_913, |app, when| {
        let conv = &app.store.conversations[ME_913.key()];
        assert_eq!(conv.expiration_timer, 0, "{when}");
    });
}

// --- #914: a read sync marks the chat that holds the message ---
//
// A read sync names only (sender, timestamp), so the same person writing in
// a 1:1 and in a group must not be mixed up.

const ALICE_914: &str = "+15551234567";
const ALICE_UUID_914: &str = "abcdef12-3456-7890-abcd-ef1234567890";
const BOB_914: &str = "+15559876543";
const G1_914: &str = "g1";
const G2_914: &str = "g2";

/// A connected app past its sync burst, over a DB file.
fn app_914() -> (App, std::path::PathBuf) {
    let (mut app, db_path) = app_with_file_db();
    app.sync.active = false;
    app.send_read_receipts = true;
    app.notifications.desktop_notifications = true;
    shown_887();
    (app, db_path)
}

fn says_914(app: &mut App, source: &str, group: Option<&str>, ts: i64) {
    let m = make_msg_with_ts(source, Some("hello"), group, false, ts);
    app.handle_signal_event(SignalEvent::MessageReceived(m));
}

fn phone_read_914(app: &mut App, reads: &[(&str, i64)]) {
    app.handle_signal_event(SignalEvent::ReadSyncReceived {
        read_messages: reads.iter().map(|(s, ts)| (s.to_string(), *ts)).collect(),
    });
}

/// An incoming row stored before the `sender_id` column (schema v6).
fn legacy_row_914(app: &App, conv_id: &str, sender: &str, ts: i64) {
    app.db
        .insert_message(
            conv_id,
            sender,
            "2023-01-01T00:00:00Z",
            "old",
            false,
            None,
            ts,
        )
        .unwrap();
}

/// The unread badges are `expected` live and after a restart, and nothing
/// was queued for anyone: a read sync is not our reading.
fn assert_unread_914(app: &App, db_path: &std::path::Path, expected: &[(&str, usize)]) {
    let restarted = restart_852(db_path);
    for (conv, unread) in expected {
        assert_eq!(
            app.store.conversations[*conv].unread, *unread,
            "live {conv}"
        );
        assert_eq!(
            restarted.store.conversations[*conv].unread, *unread,
            "after restart {conv}"
        );
    }
    assert!(app.pending.read_receipts.is_empty(), "no receipts");
    assert!(app.pending.read_syncs.is_empty(), "no echo");
}

#[rstest]
#[case::group_read(2_000, 1, 0)]
#[case::one_to_one_read(1_000, 0, 1)]
fn a_read_sync_marks_only_the_chat_that_was_read(
    #[case] read_ts: i64,
    #[case] dm_unread: usize,
    #[case] group_unread: usize,
    #[values(ALICE_914, ALICE_UUID_914)] sender: &str,
) {
    let (mut app, db_path) = app_914();
    says_914(&mut app, sender, None, 1_000);
    says_914(&mut app, sender, Some(G1_914), 2_000);
    phone_read_914(&mut app, &[(sender, read_ts)]);
    assert_unread_914(
        &app,
        &db_path,
        &[(sender, dm_unread), (G1_914, group_unread)],
    );
}

#[test]
fn a_read_sync_picks_the_right_one_of_two_groups() {
    let (mut app, db_path) = app_914();
    says_914(&mut app, ALICE_914, Some(G1_914), 1_000);
    says_914(&mut app, ALICE_914, Some(G2_914), 2_000);
    // Someone else's message in the same millisecond is no candidate.
    says_914(&mut app, BOB_914, Some(G1_914), 2_000);
    phone_read_914(&mut app, &[(ALICE_914, 2_000)]);
    assert_unread_914(&app, &db_path, &[(G1_914, 2), (G2_914, 0)]);
}

/// The message is only in the DB: older than the page a start loads.
#[rstest]
#[case::one_to_one(None, ALICE_914)]
#[case::group(Some(G1_914), G1_914)]
fn a_read_sync_reaches_a_message_older_than_the_loaded_page(
    #[case] group: Option<&str>,
    #[case] conv: &str,
) {
    let (mut app, db_path) = app_914();
    let total = App::PAGE_SIZE + 20;
    for i in 1..=total as i64 {
        says_914(&mut app, ALICE_914, group, i * 1_000);
    }
    // The same person's other chat must stay unread.
    let (other_group, other) = match group {
        Some(_) => (None, ALICE_914),
        None => (Some(G1_914), G1_914),
    };
    says_914(&mut app, ALICE_914, other_group, 500);
    drop(app);

    let mut app = restart_852(&db_path);
    assert_eq!(
        app.store.conversations[conv].messages.len(),
        App::PAGE_SIZE,
        "the target is not loaded"
    );
    phone_read_914(&mut app, &[(ALICE_914, 5_000)]);
    assert_unread_914(&app, &db_path, &[(conv, total - 5), (other, 1)]);
}

/// A person is known by number and uuid; the stored row may carry either.
#[rstest]
#[case::stored_by_uuid(ALICE_UUID_914, ALICE_914)]
#[case::stored_by_number(ALICE_914, ALICE_UUID_914)]
fn a_read_sync_matches_either_id_of_the_sender(#[case] stored: &str, #[case] synced: &str) {
    let (mut app, db_path) = app_914();
    app.store
        .number_to_uuid
        .insert(ALICE_914.into(), ALICE_UUID_914.into());
    says_914(&mut app, stored, None, 1_000);
    says_914(&mut app, stored, Some(G1_914), 2_000);
    phone_read_914(&mut app, &[(synced, 2_000)]);
    assert_unread_914(&app, &db_path, &[(stored, 1), (G1_914, 0)]);
}

/// The pairing of the two ids may come with the contact list, after the
/// read sync (both are in a startup backlog).
#[test]
fn a_read_sync_applies_once_the_contact_list_pairs_the_ids() {
    let (mut app, db_path) = app_914();
    says_914(&mut app, ALICE_UUID_914, Some(G1_914), 2_000);
    phone_read_914(&mut app, &[(ALICE_914, 2_000)]);
    assert_unread_914(&app, &db_path, &[(G1_914, 1)]);

    app.handle_signal_event(SignalEvent::ContactList(vec![Contact {
        number: Some(ALICE_914.to_string()),
        name: Some("Alice".to_string()),
        uuid: Some(ALICE_UUID_914.to_string()),
        username: None,
        expiration_timer: None,
    }]));
    assert_unread_914(&app, &db_path, &[(G1_914, 0)]);
}

/// Out of order: the read sync is kept until its message arrives, which
/// then is read and announces nothing. Nothing else is touched.
#[rstest]
#[case::one_to_one(None, ALICE_914, 0)]
#[case::group(Some(G1_914), G1_914, 1)]
fn a_read_sync_before_its_message_applies_when_it_arrives(
    #[case] group: Option<&str>,
    #[case] conv: &str,
    #[case] dm_unread: usize,
) {
    let (mut app, db_path) = app_914();
    app.store
        .contact_names
        .insert(ALICE_914.into(), "Alice".into());
    says_914(&mut app, ALICE_914, None, 1_000);
    phone_read_914(&mut app, &[(ALICE_914, 2_000)]);
    assert_unread_914(&app, &db_path, &[(ALICE_914, 1)]);

    app.notifications.pending_bell = false;
    shown_887();
    says_914(&mut app, ALICE_914, group, 2_000);
    assert_unread_914(&app, &db_path, &[(conv, 0), (ALICE_914, dm_unread)]);
    assert!(!app.notifications.pending_bell, "read on the phone");
    assert!(shown_887().is_empty(), "read on the phone");

    // Used up: the next message is a normal one.
    says_914(&mut app, ALICE_914, group, 3_000);
    assert_eq!(app.store.conversations[conv].unread, 1);
    assert!(app.notifications.pending_bell);
}

/// A sync for a message siggy never stored says nothing about the 1:1.
#[test]
fn an_unknown_timestamp_leaves_the_unread_dm_alone() {
    let (mut app, db_path) = app_914();
    says_914(&mut app, ALICE_914, None, 1_000);
    phone_read_914(&mut app, &[(ALICE_914, 9_000)]);
    // Same millisecond, other sender: not the message the sync names.
    says_914(&mut app, BOB_914, None, 9_000);
    assert_unread_914(&app, &db_path, &[(ALICE_914, 1), (BOB_914, 1)]);
}

#[rstest]
#[case::one_to_one(&[(ALICE_914, false)], &[0])]
#[case::only_group(&[(G1_914, true)], &[0])]
#[case::two_groups(&[(G1_914, true), (G2_914, true)], &[1, 1])]
#[case::one_to_one_and_group(&[(ALICE_914, false), (G1_914, true)], &[0, 1])]
#[case::someone_elses_one_to_one(&[(BOB_914, false)], &[1])]
fn a_read_sync_on_rows_without_a_sender_id(
    #[case] chats: &[(&str, bool)],
    #[case] unread: &[usize],
) {
    let (app, db_path) = app_914();
    for (conv, is_group) in chats {
        app.db.upsert_conversation(conv, conv, *is_group).unwrap();
        legacy_row_914(&app, conv, "Alice", 1_000);
    }
    drop(app);
    let mut app = restart_852(&db_path);
    phone_read_914(&mut app, &[(ALICE_914, 1_000)]);
    let expected: Vec<(&str, usize)> = chats
        .iter()
        .zip(unread)
        .map(|((conv, _), n)| (*conv, *n))
        .collect();
    assert_unread_914(&app, &db_path, &expected);
}

/// A legacy group row at the same time is no rival to a named one.
#[test]
fn a_named_row_wins_over_a_legacy_group_row() {
    let (mut app, db_path) = app_914();
    app.db.upsert_conversation(G1_914, G1_914, true).unwrap();
    legacy_row_914(&app, G1_914, "Alice", 1_000);
    app.load_from_db().unwrap();
    says_914(&mut app, ALICE_914, Some(G2_914), 1_000);
    phone_read_914(&mut app, &[(ALICE_914, 1_000)]);
    assert_unread_914(&app, &db_path, &[(G1_914, 1), (G2_914, 0)]);
}

/// Two chats hold the sender's message at that time: neither is marked,
/// unless only one is stored under the very id the sync names.
#[rstest]
#[case::tied(ALICE_914, 1)]
#[case::one_exact(ALICE_UUID_914, 0)]
fn an_ambiguous_read_sync_marks_neither_chat(#[case] group_sender: &str, #[case] dm_unread: usize) {
    let (mut app, db_path) = app_914();
    app.store
        .number_to_uuid
        .insert(ALICE_914.into(), ALICE_UUID_914.into());
    says_914(&mut app, ALICE_914, None, 1_000);
    says_914(&mut app, group_sender, Some(G1_914), 1_000);
    phone_read_914(&mut app, &[(ALICE_914, 1_000)]);
    assert_unread_914(&app, &db_path, &[(ALICE_914, dm_unread), (G1_914, 1)]);
}

#[test]
fn a_stale_read_sync_never_moves_a_marker_back() {
    let (mut app, db_path) = app_914();
    for ts in [1_000, 2_000, 3_000] {
        says_914(&mut app, ALICE_914, None, ts);
    }
    phone_read_914(&mut app, &[(ALICE_914, 2_000)]);
    assert_unread_914(&app, &db_path, &[(ALICE_914, 1)]);
    phone_read_914(&mut app, &[(ALICE_914, 1_000)]);
    assert_unread_914(&app, &db_path, &[(ALICE_914, 1)]);
    assert_eq!(app.store.last_read_index[ALICE_914], 2);
}

/// The stored marker is a row id, in arrival order. A newer message that
/// arrived before the one read must not come back as read after a restart.
#[test]
fn a_read_sync_keeps_a_newer_message_stored_earlier_unread() {
    let (mut app, db_path) = app_914();
    says_914(&mut app, ALICE_914, None, 1_000);
    says_914(&mut app, ALICE_914, None, 3_000);
    says_914(&mut app, ALICE_914, None, 2_000);
    phone_read_914(&mut app, &[(ALICE_914, 2_000)]);
    let live = app.store.conversations[ALICE_914].unread;
    assert!(live >= 1, "the message at 3000 is unread");
    assert_unread_914(&app, &db_path, &[(ALICE_914, live)]);
    phone_read_914(&mut app, &[(ALICE_914, 3_000)]);
    assert_unread_914(&app, &db_path, &[(ALICE_914, 0)]);
}

/// The open chat never grows a badge, even mid-burst when its messages are
/// not marked read yet.
#[test]
fn a_read_sync_gives_the_open_chat_no_badge() {
    let (mut app, _db_path) = app_914();
    says_914(&mut app, ALICE_914, None, 1_000);
    app.join_conversation(ALICE_914);
    app.sync.active = true;
    says_914(&mut app, ALICE_914, None, 2_000);
    says_914(&mut app, ALICE_914, None, 3_000);
    phone_read_914(&mut app, &[(ALICE_914, 2_000)]);
    assert_eq!(app.store.conversations[ALICE_914].unread, 0);
}

/// Read syncs that never find a message can't pile up: the oldest go.
#[test]
fn unmatched_read_syncs_are_bounded() {
    let (mut app, _db_path) = app_914();
    let max = crate::domain::PendingState::MAX_UNMATCHED_READS as i64;
    let reads: Vec<(&str, i64)> = (1..=max + 10).map(|ts| (ALICE_914, ts)).collect();
    phone_read_914(&mut app, &reads);
    phone_read_914(&mut app, &reads[reads.len() - 5..]);
    assert_eq!(app.pending.unmatched_reads.len(), max as usize);
    assert_eq!(app.pending.unmatched_reads[0].1, 11, "oldest dropped");
}

/// Our phone also says that it has seen our own messages, when someone reacts
/// to one. Ours are never unread, so there is nothing to keep or to mark.
#[rstest]
fn a_read_sync_for_our_own_message_is_not_kept(#[values(false, true)] by_uuid: bool) {
    const OUR_UUID: &str = "99999999-8888-7777-6666-555555555555";
    let (mut app, db_path) = app_914();
    let number = app.account.clone();
    let uuids = &mut app.store.number_to_uuid;
    uuids.insert(number.clone(), OUR_UUID.into());
    let me = if by_uuid { OUR_UUID } else { &number };
    says_914(&mut app, ALICE_914, None, 1_000);
    let mut ours = make_msg_with_ts(&number, Some("hi"), None, true, 2_000);
    ours.destination = Some(ALICE_914.to_string());
    app.handle_signal_event(SignalEvent::MessageReceived(ours));
    says_914(&mut app, ALICE_914, None, 3_000);
    let unread = app.store.conversations[ALICE_914].unread;
    assert!(unread > 0);

    phone_read_914(&mut app, &[(me, 2_000), (me, 9_000)]);
    assert!(app.pending.unmatched_reads.is_empty());
    assert_unread_914(&app, &db_path, &[(ALICE_914, unread)]);
}

#[test]
fn a_read_sync_for_our_own_message_hides_no_other_in_its_batch() {
    let (mut app, db_path) = app_914();
    let me = app.account.clone();
    says_914(&mut app, ALICE_914, None, 1_000);
    says_914(&mut app, BOB_914, None, 2_000);
    phone_read_914(&mut app, &[(&me, 500), (ALICE_914, 1_000), (&me, 1_500)]);
    assert_unread_914(&app, &db_path, &[(ALICE_914, 0), (BOB_914, 1)]);
    assert!(app.pending.unmatched_reads.is_empty());
}

/// A read whose message is still on its way waits for it, however many of
/// our own come in between.
#[test]
fn reads_of_our_own_messages_push_out_no_waiting_one() {
    let (mut app, db_path) = app_914();
    let me = app.account.clone();
    phone_read_914(&mut app, &[(ALICE_914, 9_000)]);
    let max = crate::domain::PendingState::MAX_UNMATCHED_READS as i64;
    let ours: Vec<(&str, i64)> = (1..=max).map(|ts| (me.as_str(), ts)).collect();
    phone_read_914(&mut app, &ours);
    says_914(&mut app, ALICE_914, None, 9_000);
    assert_unread_914(&app, &db_path, &[(ALICE_914, 0)]);
    assert!(app.pending.unmatched_reads.is_empty());
}

// --- #910: a received poll is a message ---
//
// signal-cli 0.14.10 writes a poll as one envelope with `"message": null`
// and a `pollCreate`; no second message carries it.

const POLL_BODY_910: &str = "\u{1F4CA} Lunch?";

fn poll_910() -> serde_json::Value {
    serde_json::json!({ "pollCreate": {
        "question": "Lunch?", "allowMultiple": false, "options": ["Pizza", "Sushi"]
    }})
}

fn poll_vote_910(options: &[i64], count: i64) -> serde_json::Value {
    serde_json::json!({ "pollVote": {
        "author": NUMBERED_913.key(), "authorNumber": NUMBERED_913.number,
        "authorUuid": NUMBERED_913.uuid, "targetSentTimestamp": T0_913,
        "optionIndexes": options, "voteCount": count
    }})
}

fn poll_end_910() -> serde_json::Value {
    serde_json::json!({ "pollTerminate": { "targetSentTimestamp": T0_913 } })
}

/// `fields` as a data message from `from`, in the test group or 1:1.
fn receive_910(app: &mut App, from: Peer913, group: bool, ts: i64, fields: serde_json::Value) {
    let mut data = data_913(ts, fields);
    if group {
        data["groupInfo"] = serde_json::json!({
            "groupId": G1_914, "groupName": "Test Group", "revision": 7, "type": "DELIVER"
        });
    }
    receive_frame_913(app, from, ts, "dataMessage", data);
}

/// `check` the message at [`T0_913`] in `conv_id`, live and after a restart.
fn check_poll_910(
    app: &App,
    db_path: &std::path::Path,
    conv_id: &str,
    check: impl Fn(&App, &DisplayMessage, &str),
) {
    for (when, app) in [("live", app), ("after restart", &restart_852(db_path))] {
        let conv = app.store.conversations.get(conv_id);
        let conv = conv.unwrap_or_else(|| panic!("{when}: no chat {conv_id}"));
        assert_eq!(conv.messages.len(), 1, "{when}: one row");
        check(app, msg_852(app, conv_id, T0_913), when);
    }
}

#[rstest]
fn a_received_poll_is_an_incoming_message(
    #[values(NUMBERED_913, UUID_ONLY_913)] from: Peer913,
    #[values(false, true)] group: bool,
) {
    let (mut app, db_path) = app_914();
    app.notifications.notification_preview = crate::domain::NotificationPreview::Full;
    app.store
        .contact_names
        .insert(from.key().into(), "Alice".into());
    let conv_id = if group { G1_914 } else { from.key() };
    receive_910(&mut app, from, group, T0_913, poll_910());

    check_poll_910(&app, &db_path, conv_id, |app, m, when| {
        let poll = m.poll_data.as_ref().expect("poll");
        assert_eq!(poll.question, "Lunch?", "{when}");
        let options: Vec<&str> = poll.options.iter().map(|o| o.text.as_str()).collect();
        assert_eq!(options, ["Pizza", "Sushi"], "{when}");
        assert!(!poll.allow_multiple && !poll.closed, "{when}");
        assert_eq!(m.body, POLL_BODY_910, "{when}");
        assert_eq!(m.sender_id, from.key(), "{when}");
        assert!(!m.is_outgoing(), "{when}");
        let conv = &app.store.conversations[conv_id];
        assert_eq!((conv.unread, conv.is_group), (1, group), "{when}");
        assert!(conv.accepted, "{when}");
    });
    assert!(app.notifications.pending_bell);
    let shown = shown_887();
    assert_eq!(shown.len(), 1, "one notification");
    assert!(shown[0].1.contains(POLL_BODY_910), "got {shown:?}");
}

#[test]
fn a_strangers_poll_opens_a_request() {
    let (mut app, db_path) = app_914();
    receive_910(&mut app, NUMBERED_913, false, T0_913, poll_910());

    check_poll_910(&app, &db_path, NUMBERED_913.key(), |app, m, when| {
        assert!(m.poll_data.is_some(), "{when}");
        assert!(
            !app.store.conversations[NUMBERED_913.key()].accepted,
            "{when}"
        );
    });
    assert!(!app.notifications.pending_bell, "a request rings nothing");
    assert!(shown_887().is_empty());
}

/// A group poll whose envelope names nobody keeps an unknown sender.
#[test]
fn a_group_poll_from_nobody_is_kept() {
    let (mut app, db_path) = app_914();
    let mut data = data_913(T0_913, poll_910());
    data["groupInfo"] = serde_json::json!({
        "groupId": G1_914, "groupName": "Test Group", "revision": 7, "type": "DELIVER"
    });
    let frame = serde_json::json!({ "jsonrpc": "2.0", "method": "receive", "params": { "envelope": {
        "source": null, "sourceNumber": null, "sourceUuid": null, "sourceName": null,
        "sourceDevice": null, "timestamp": T0_913, "dataMessage": data
    }}});
    let resp: crate::signal::types::JsonRpcResponse = serde_json::from_value(frame).unwrap();
    let event = crate::signal::parse::parse_signal_event(&resp, std::path::Path::new(".")).unwrap();
    app.handle_signal_event(event);
    check_poll_910(&app, &db_path, G1_914, |_, m, when| {
        assert!(m.poll_data.is_some(), "{when}");
        assert!(m.has_unknown_sender(), "{when}");
    });
}

#[rstest]
#[case::one_to_one(false)]
#[case::group(true)]
fn a_poll_made_on_the_phone_is_ours(#[case] group: bool) {
    let (mut app, db_path) = app_914();
    let conv_id = if group { G1_914 } else { NUMBERED_913.key() };
    let mut data = data_913(T0_913, poll_910());
    if group {
        data["groupInfo"] = serde_json::json!({
            "groupId": G1_914, "groupName": "Test Group", "revision": 7, "type": "DELIVER"
        });
        for key in ["destination", "destinationNumber", "destinationUuid"] {
            data[key] = serde_json::Value::Null;
        }
        let sync = serde_json::json!({ "sentMessage": data });
        receive_frame_913(&mut app, ME_913, T0_913, "syncMessage", sync);
    } else {
        sent_913(&mut app, NUMBERED_913, T0_913, data);
    }

    check_poll_910(&app, &db_path, conv_id, |app, m, when| {
        assert!(m.poll_data.is_some(), "{when}");
        assert!(m.is_outgoing(), "{when}");
        assert_eq!(m.sender_id, ME_913.key(), "{when}");
        assert_eq!(m.status, Some(MessageStatus::Sent), "{when}");
        let conv = &app.store.conversations[conv_id];
        assert_eq!((conv.unread, conv.accepted), (0, true), "{when}");
    });
    assert!(!app.notifications.pending_bell);
    assert!(shown_887().is_empty());
}

#[test]
fn a_replayed_poll_changes_nothing() {
    let (mut app, db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    receive_910(&mut app, NUMBERED_913, false, T0_913, poll_910());
    receive_910(&mut app, NUMBERED_913, false, T0_913 + 1, poll_end_910());
    app.notifications.pending_bell = false;
    shown_887();
    receive_910(&mut app, NUMBERED_913, false, T0_913, poll_910());

    check_poll_910(&app, &db_path, NUMBERED_913.key(), |app, m, when| {
        assert!(m.poll_data.as_ref().unwrap().closed, "{when}: still closed");
        let conv = &app.store.conversations[NUMBERED_913.key()];
        assert_eq!(conv.unread, 1, "{when}");
    });
    assert!(!app.notifications.pending_bell);
    assert!(shown_887().is_empty());
}

fn alice_is_a_contact_910(app: &mut App) {
    app.store
        .contact_names
        .insert(NUMBERED_913.key().into(), "Alice".into());
}

#[test]
fn a_poll_follows_the_chats_timer() {
    let (mut app, db_path) = app_914();
    let mut poll = poll_910();
    poll["expiresInSeconds"] = 3600.into();
    receive_910(&mut app, NUMBERED_913, false, T0_913, poll);
    check_poll_910(&app, &db_path, NUMBERED_913.key(), |app, m, when| {
        assert_eq!(m.expires_in_seconds, 3600, "{when}");
        assert!(m.expiration_start_ms > 0, "{when}");
        let conv = &app.store.conversations[NUMBERED_913.key()];
        assert_eq!(conv.expiration_timer, 3600, "{when}");
    });
}

#[test]
fn a_poll_fires_triggers() {
    let (mut app, _db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    app.triggers = crate::trigger::TriggerEngine::from_toml_str(
        "[[trigger]]\nmatch = \"Lunch?\"\nreply = \"yes\"\n",
        0,
    );
    assert_eq!(app.triggers.rule_count(), 1, "{:?}", app.triggers.warnings);
    receive_910(&mut app, NUMBERED_913, false, T0_913, poll_910());
    assert_eq!(app.pending.trigger_sends.len(), 1);
}

/// Our phone read the poll before it arrived here (#914).
#[rstest]
fn a_read_that_beat_its_poll_applies(#[values(false, true)] group: bool) {
    let (mut app, db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    phone_read_914(&mut app, &[(NUMBERED_913.key(), T0_913)]);
    receive_910(&mut app, NUMBERED_913, group, T0_913, poll_910());
    let conv_id = if group { G1_914 } else { NUMBERED_913.key() };
    assert_unread_914(&app, &db_path, &[(conv_id, 0)]);
    assert!(!app.notifications.pending_bell);
}

/// Votes and the end may arrive in any order around the poll.
#[rstest]
fn votes_and_ends_attach_in_any_order(
    #[values(false, true)] group: bool,
    #[values("poll first", "poll last", "restart before poll")] order: &str,
) {
    let (mut app, db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    let conv_id = if group { G1_914 } else { NUMBERED_913.key() };
    let poll = |app: &mut App| receive_910(app, NUMBERED_913, group, T0_913, poll_910());
    if order == "poll first" {
        poll(&mut app);
    }
    // Alice votes on her own poll and changes it; the old one comes last.
    receive_910(
        &mut app,
        NUMBERED_913,
        group,
        T0_913 + 2,
        poll_vote_910(&[1], 2),
    );
    receive_910(
        &mut app,
        NUMBERED_913,
        group,
        T0_913 + 1,
        poll_vote_910(&[0], 1),
    );
    if order == "restart before poll" {
        app = restart_852(&db_path);
    }
    receive_910(&mut app, NUMBERED_913, group, T0_913 + 3, poll_end_910());
    if order != "poll first" {
        poll(&mut app);
    }

    check_poll_910(&app, &db_path, conv_id, |_, m, when| {
        let votes: Vec<(&str, &[i64])> = m
            .poll_votes
            .iter()
            .map(|v| (v.voter.as_str(), v.option_indexes.as_slice()))
            .collect();
        assert_eq!(votes, [(NUMBERED_913.key(), [1].as_slice())], "{when}");
        assert!(m.poll_data.as_ref().unwrap().closed, "{when}");
    });
}

/// Ends of polls siggy never gets can't pile up: the oldest go.
#[test]
fn unmatched_poll_ends_are_bounded() {
    let (mut app, _db_path) = app_914();
    let max = crate::domain::PendingState::MAX_UNMATCHED_POLL_ENDS as i64;
    for ts in (1..=max + 5).chain([max]) {
        app.handle_signal_event(SignalEvent::PollTerminated {
            conv_id: G1_914.to_string(),
            sender: NUMBERED_913.key().to_string(),
            target_timestamp: ts,
        });
    }
    let kept = &app.pending.unmatched_poll_ends;
    assert_eq!(kept.len(), max as usize);
    assert_eq!(kept[0].2, 6, "oldest dropped");
}

/// A vote taken back is an empty choice.
#[test]
fn a_cleared_vote_counts_for_nothing() {
    let (mut app, db_path) = app_914();
    receive_910(&mut app, NUMBERED_913, false, T0_913, poll_910());
    for (count, options) in [(1, &[0][..]), (2, &[][..])] {
        let vote = poll_vote_910(options, count);
        receive_910(&mut app, NUMBERED_913, false, T0_913 + count, vote);
    }
    check_poll_910(&app, &db_path, NUMBERED_913.key(), |_, m, when| {
        let chosen = m.poll_votes.iter().flat_map(|v| &v.option_indexes);
        assert_eq!(chosen.count(), 0, "{when}");
    });
}

/// Someone can vote on a poll made here before signal-cli's answer gives
/// it its real timestamp.
#[test]
fn a_vote_that_beats_our_polls_confirmation_attaches() {
    let (mut app, db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    app.join_conversation(NUMBERED_913.key());
    app.input.buffer = "/poll \"Lunch?\" \"Pizza\" \"Sushi\"".to_string();
    let Some(SendRequest::PollCreate { local_ts_ms, .. }) = app.handle_input() else {
        panic!("expected a poll");
    };
    let token = crate::signal::types::SendToken::new("poll");
    app.pending
        .sends
        .insert(token.clone(), (NUMBERED_913.key().into(), local_ts_ms));
    receive_910(
        &mut app,
        NUMBERED_913,
        false,
        T0_913 + 1,
        poll_vote_910(&[1], 1),
    );
    app.handle_signal_event(SignalEvent::SendTimestamp {
        token,
        server_ts: T0_913,
    });
    check_poll_910(&app, &db_path, NUMBERED_913.key(), |_, m, when| {
        assert_eq!(m.poll_votes.len(), 1, "{when}");
    });
}

/// Two people write in the same millisecond: only the poll's row is one.
#[test]
fn a_poll_leaves_a_same_millisecond_message_alone() {
    let (mut app, db_path) = app_914();
    says_914(&mut app, BOB_914, Some(G1_914), T0_913);
    receive_910(&mut app, NUMBERED_913, true, T0_913, poll_910());
    says_914(&mut app, "+15550000009", Some(G1_914), T0_913);
    let vote = poll_vote_910(&[0], 1);
    receive_910(&mut app, NUMBERED_913, true, T0_913 + 1, vote);
    receive_910(&mut app, NUMBERED_913, true, T0_913 + 2, poll_end_910());
    for (when, app) in [("live", &app), ("after restart", &restart_852(&db_path))] {
        for m in &app.store.conversations[G1_914].messages {
            let is_poll = m.sender_id == NUMBERED_913.key();
            let poll = m.poll_data.as_ref();
            assert_eq!(poll.is_some_and(|p| p.closed), is_poll, "{when}");
            assert_eq!(m.poll_votes.len(), usize::from(is_poll), "{when}");
        }
    }
}

// --- #915: any revision's timestamp names the message ---
//
// Every edit is a message with a timestamp of its own, and the next edit,
// a delete, a receipt, a reaction or a quote usually names the newest one.
// The message is sent at T0, its edits at T1, T2 and T3.

const T1_915: i64 = T0_913 + 10;
const T2_915: i64 = T0_913 + 20;
const T3_915: i64 = T0_913 + 30;

/// The chat a message is in, and whether we wrote it on our phone.
#[derive(Clone, Copy)]
struct Chat915 {
    peer: Peer913,
    group: bool,
    ours: bool,
}

const THEIRS_915: Chat915 = Chat915 {
    peer: NUMBERED_913,
    group: false,
    ours: false,
};
const THEIRS_UUID_915: Chat915 = Chat915 {
    peer: UUID_ONLY_913,
    ..THEIRS_915
};
const THEIRS_GROUP_915: Chat915 = Chat915 {
    group: true,
    ..THEIRS_915
};
const THEIRS_UUID_GROUP_915: Chat915 = Chat915 {
    group: true,
    ..THEIRS_UUID_915
};
const OURS_915: Chat915 = Chat915 {
    ours: true,
    ..THEIRS_915
};
const OURS_UUID_915: Chat915 = Chat915 {
    ours: true,
    ..THEIRS_UUID_915
};
const OURS_GROUP_915: Chat915 = Chat915 {
    ours: true,
    ..THEIRS_GROUP_915
};

impl Chat915 {
    fn conv(self) -> &'static str {
        if self.group { G1_914 } else { self.peer.key() }
    }

    fn author(self) -> Peer913 {
        if self.ours { ME_913 } else { self.peer }
    }

    /// A data message to this chat, whoever sends it.
    fn data(self, ts: i64, fields: serde_json::Value) -> serde_json::Value {
        let mut data = data_913(ts, fields);
        if self.group {
            data["groupInfo"] = serde_json::json!({
                "groupId": G1_914, "groupName": "Test Group", "revision": 7, "type": "DELIVER"
            });
        }
        data
    }

    /// `key` with `payload` from the author's device; ours arrives as a
    /// sync transcript.
    fn deliver(self, app: &mut App, ts: i64, key: &str, payload: serde_json::Value) {
        if !self.ours {
            return receive_frame_913(app, self.peer, ts, key, payload);
        }
        let mut sent = match key {
            "dataMessage" => payload,
            _ => serde_json::json!({ key: payload }),
        };
        let to = (!self.group).then_some(self.peer);
        sent["destination"] = to.map(Peer913::key).into();
        sent["destinationNumber"] = to.and_then(|p| p.number).into();
        sent["destinationUuid"] = to.map(|p| p.uuid).into();
        let sync = serde_json::json!({ "sentMessage": sent });
        receive_frame_913(app, ME_913, ts, "syncMessage", sync);
    }

    fn data_message(self, app: &mut App, ts: i64, fields: serde_json::Value) {
        self.deliver(app, ts, "dataMessage", self.data(ts, fields));
    }

    /// The message itself.
    fn message(self, app: &mut App) {
        self.data_message(app, T0_913, serde_json::json!({ "message": "v0" }));
    }

    /// The edit sent at `ts` that names `target`. Its text says which it is.
    fn edit(self, app: &mut App, target: i64, ts: i64) {
        let text = format!("v{}", (ts - T0_913) / 10);
        let edit = serde_json::json!({
            "targetSentTimestamp": target,
            "dataMessage": self.data(ts, serde_json::json!({ "message": text }))
        });
        self.deliver(app, ts, "editMessage", edit);
    }

    fn delete(self, app: &mut App, target: i64) {
        let delete = serde_json::json!({
            "remoteDelete": { "targetTimestamp": target, "timestamp": target }
        });
        self.data_message(app, T3_915 + 1, delete);
    }

    /// The message with its three edits, each naming the one before.
    fn edited_three_times(self, app: &mut App) {
        self.message(app);
        self.edit(app, T0_913, T1_915);
        self.edit(app, T1_915, T2_915);
        self.edit(app, T2_915, T3_915);
    }
}

/// The message is the only row, with this text, live and after a restart.
fn assert_text_915(app: &App, db_path: &std::path::Path, chat: Chat915, text: &str) {
    check_poll_910(app, db_path, chat.conv(), |_, m, when| {
        assert_eq!(m.body, text, "{when}");
        assert_eq!(m.is_edited, text != "v0", "{when}");
        assert!(!m.is_deleted, "{when}");
    });
}

fn assert_deleted_915(app: &App, db_path: &std::path::Path, chat: Chat915) {
    check_poll_910(app, db_path, chat.conv(), |_, m, when| {
        assert!(m.is_deleted, "{when}");
        assert_eq!(m.body, "[deleted]", "{when}");
    });
}

/// The third edit names the newest revision, the original, or the one
/// between them.
#[rstest]
fn a_chain_of_edits_applies(
    #[values(
        THEIRS_915,
        THEIRS_UUID_915,
        THEIRS_GROUP_915,
        THEIRS_UUID_GROUP_915,
        OURS_915,
        OURS_UUID_915,
        OURS_GROUP_915
    )]
    chat: Chat915,
    #[values([T1_915, T2_915], [T0_913, T0_913], [T1_915, T1_915])] targets: [i64; 2],
) {
    let (mut app, db_path) = app_914();
    chat.message(&mut app);
    chat.edit(&mut app, T0_913, T1_915);
    assert_text_915(&app, &db_path, chat, "v1");
    chat.edit(&mut app, targets[0], T2_915);
    assert_text_915(&app, &db_path, chat, "v2");
    chat.edit(&mut app, targets[1], T3_915);
    assert_text_915(&app, &db_path, chat, "v3");
}

#[rstest]
fn a_chain_of_edits_survives_a_restart_in_between(#[values(THEIRS_915, OURS_915)] chat: Chat915) {
    let (mut app, db_path) = app_914();
    chat.message(&mut app);
    chat.edit(&mut app, T0_913, T1_915);
    let mut app = restart_852(&db_path);
    chat.edit(&mut app, T1_915, T2_915);
    let mut app = restart_852(&db_path);
    chat.edit(&mut app, T2_915, T3_915);
    assert_text_915(&app, &db_path, chat, "v3");
}

/// The message and its edits, each naming the one before, in every order.
#[rstest]
fn edits_apply_in_any_order(#[values(THEIRS_GROUP_915, OURS_UUID_915)] chat: Chat915) {
    for order in 0..24 {
        let (mut app, db_path) = app_914();
        let mut left = vec![0, 1, 2, 3];
        let picks = [order / 6, order / 2 % 3, order % 2, 0];
        for pick in picks {
            match left.remove(pick) {
                0 => chat.message(&mut app),
                n => chat.edit(&mut app, T0_913 + 10 * (n - 1), T0_913 + 10 * n),
            }
        }
        assert_text_915(&app, &db_path, chat, "v3");
    }
}

#[rstest]
fn an_older_or_repeated_edit_changes_nothing(#[values(THEIRS_915, OURS_GROUP_915)] chat: Chat915) {
    let (mut app, db_path) = app_914();
    chat.message(&mut app);
    chat.edit(&mut app, T0_913, T2_915);
    chat.edit(&mut app, T0_913, T1_915);
    assert_text_915(&app, &db_path, chat, "v2");
    chat.edit(&mut app, T0_913, T2_915);
    chat.edit(&mut app, T0_913, T1_915);
    assert_text_915(&app, &db_path, chat, "v2");
    // The late one is a revision like any other.
    chat.edit(&mut app, T1_915, T3_915);
    assert_text_915(&app, &db_path, chat, "v3");
}

#[rstest]
fn a_delete_may_name_any_revision(
    #[values(THEIRS_915, THEIRS_UUID_GROUP_915, OURS_915, OURS_GROUP_915)] chat: Chat915,
    #[values(T0_913, T1_915, T2_915, T3_915)] target: i64,
) {
    let (mut app, db_path) = app_914();
    chat.edited_three_times(&mut app);
    chat.delete(&mut app, target);
    assert_deleted_915(&app, &db_path, chat);
    // An edit that comes after it brings no text back.
    chat.edit(&mut app, T3_915, T3_915 + 10);
    assert_deleted_915(&app, &db_path, chat);
}

/// "Delete for me" on another of our devices, native backend only.
#[rstest]
fn a_delete_for_me_may_name_any_revision(
    #[values(THEIRS_GROUP_915, OURS_915)] chat: Chat915,
    #[values(T0_913, T1_915, T3_915)] target: i64,
) {
    let (mut app, db_path) = app_914();
    chat.edited_three_times(&mut app);
    let mut delete = |author: Peer913| {
        app.handle_signal_event(SignalEvent::DeleteForMeReceived {
            conv_id: chat.conv().to_string(),
            target_author: author.key().to_string(),
            target_timestamp: target,
        });
    };
    delete(UUID_ONLY_913);
    assert_text_915(&restart_852(&db_path), &db_path, chat, "v3");
    delete(chat.author());
    assert_deleted_915(&app, &db_path, chat);
}

/// A delete that comes before the message, or before the edit it names.
#[rstest]
#[case::before_the_message(T0_913, false)]
#[case::before_message_and_edit(T1_915, false)]
#[case::before_the_edit(T1_915, true)]
fn a_delete_that_arrives_first_applies_later(
    #[values(THEIRS_915, OURS_GROUP_915)] chat: Chat915,
    #[case] target: i64,
    #[case] message_first: bool,
) {
    let (mut app, db_path) = app_914();
    if message_first {
        chat.message(&mut app);
        chat.delete(&mut app, target);
    } else {
        chat.delete(&mut app, target);
        chat.message(&mut app);
    }
    chat.edit(&mut app, T0_913, T1_915);
    assert_deleted_915(&app, &db_path, chat);
}

/// Naming a revision gives nobody a right to change someone's message.
#[rstest]
fn only_the_author_may_name_a_revision(
    #[values(T0_913, T1_915, T2_915)] target: i64,
    #[values(false, true)] ours: bool,
) {
    let author = Chat915 {
        ours,
        ..THEIRS_GROUP_915
    };
    let other = Chat915 {
        ours: !ours,
        ..THEIRS_GROUP_915
    };
    let (mut app, db_path) = app_914();
    author.message(&mut app);
    author.edit(&mut app, T0_913, T1_915);
    author.edit(&mut app, T1_915, T2_915);
    for intruder in [other, THEIRS_UUID_GROUP_915] {
        intruder.edit(&mut app, target, T3_915);
        intruder.delete(&mut app, target);
    }
    assert_text_915(&app, &db_path, author, "v2");
    // Nor do their attempts wait for a message to apply to.
    author.edit(&mut app, T2_915, T2_915 + 5);
    assert_text_915(&app, &db_path, author, "v2");
}

/// An edit kept for later is still its sender's: it can't apply to another
/// person's message.
#[test]
fn an_early_edit_or_delete_stays_with_its_sender() {
    let (mut app, db_path) = app_914();
    THEIRS_UUID_GROUP_915.edit(&mut app, T0_913, T1_915);
    THEIRS_UUID_GROUP_915.delete(&mut app, T0_913);
    THEIRS_GROUP_915.message(&mut app);
    assert_text_915(&app, &db_path, THEIRS_GROUP_915, "v0");
}

/// Two members' messages and edits share their milliseconds.
#[test]
fn a_shared_revision_timestamp_names_each_authors_own_message() {
    let (mut app, db_path) = app_914();
    for chat in [THEIRS_GROUP_915, THEIRS_UUID_GROUP_915] {
        chat.message(&mut app);
        chat.edit(&mut app, T0_913, T1_915);
    }
    THEIRS_GROUP_915.edit(&mut app, T1_915, T2_915);
    THEIRS_UUID_GROUP_915.delete(&mut app, T1_915);
    for (when, app) in [("live", &app), ("after restart", &restart_852(&db_path))] {
        for m in &app.store.conversations[G1_914].messages {
            let deleted = m.sender_id == UUID_ONLY_913.key();
            let text = if deleted { "[deleted]" } else { "v2" };
            assert_eq!((m.body.as_str(), m.is_deleted), (text, deleted), "{when}");
        }
    }
}

#[rstest]
fn a_reaction_may_name_any_revision(
    #[values(THEIRS_915, THEIRS_UUID_GROUP_915, OURS_915, OURS_GROUP_915)] chat: Chat915,
    #[values(T0_913, T1_915, T3_915)] target: i64,
) {
    let (mut app, db_path) = app_914();
    chat.edited_three_times(&mut app);
    let author = chat.author();
    let react = |app: &mut App, ts: i64, remove: bool| {
        let from = Chat915 {
            ours: false,
            ..chat
        };
        let reaction = serde_json::json!({ "reaction": {
            "emoji": "👍", "targetAuthor": author.key(), "targetAuthorNumber": author.number,
            "targetAuthorUuid": author.uuid, "targetSentTimestamp": target, "isRemove": remove
        }});
        from.data_message(app, ts, reaction);
    };
    react(&mut app, T3_915 + 1, false);
    check_poll_910(&app, &db_path, chat.conv(), |_, m, when| {
        let emoji: Vec<&str> = m.reactions.iter().map(|r| r.emoji.as_str()).collect();
        assert_eq!(emoji, ["👍"], "{when}");
    });
    react(&mut app, T3_915 + 2, true);
    check_poll_910(&app, &db_path, chat.conv(), |_, m, when| {
        assert!(m.reactions.is_empty(), "{when}");
    });
}

fn receipt_915(app: &mut App, kind: ReceiptKind, ts: i64) {
    app.handle_signal_event(SignalEvent::ReceiptReceived {
        sender: NUMBERED_913.key().to_string(),
        receipt_type: kind,
        timestamps: vec![ts],
    });
}

fn assert_status_915(app: &App, db_path: &std::path::Path, chat: Chat915, status: MessageStatus) {
    check_poll_910(app, db_path, chat.conv(), |_, m, when| {
        assert_eq!(m.status, Some(status), "{when}");
    });
}

#[rstest]
fn a_receipt_may_name_any_revision(
    #[values(OURS_915, OURS_GROUP_915)] chat: Chat915,
    #[values(T0_913, T1_915, T3_915)] target: i64,
) {
    let (mut app, db_path) = app_914();
    chat.edited_three_times(&mut app);
    receipt_915(&mut app, ReceiptKind::Delivery, target);
    assert_status_915(&app, &db_path, chat, MessageStatus::Delivered);
    receipt_915(&mut app, ReceiptKind::Read, target);
    assert_status_915(&app, &db_path, chat, MessageStatus::Read);
}

/// The receipt for an edit made on the phone can beat the edit's transcript.
#[test]
fn a_receipt_that_arrives_before_its_edit_applies() {
    let (mut app, db_path) = app_914();
    OURS_915.message(&mut app);
    receipt_915(&mut app, ReceiptKind::Read, T1_915);
    OURS_915.edit(&mut app, T0_913, T1_915);
    assert_status_915(&app, &db_path, OURS_915, MessageStatus::Read);
    assert!(app.pending.receipts.is_empty());
}

/// Enough newer messages that the edited one is not on the loaded page.
fn push_off_the_page_915(app: &mut App, db_path: &std::path::Path) -> App {
    for i in 0..120 {
        let newer = serde_json::json!({ "message": "newer" });
        THEIRS_915.data_message(app, T3_915 + 100 + i, newer);
    }
    let app = restart_852(db_path);
    let conv = &app.store.conversations[THEIRS_915.conv()];
    assert_eq!(conv.find_msg_idx(T0_913), None, "not loaded");
    app
}

fn stored_915(db_path: &std::path::Path) -> DisplayMessage {
    let db = Database::open(db_path).unwrap();
    let rows = db.load_messages_page(THEIRS_915.conv(), 500, 0).unwrap();
    rows.into_iter().find(|m| m.timestamp_ms == T0_913).unwrap()
}

#[rstest]
fn a_revision_of_a_message_that_is_not_loaded_is_found(#[values(false, true)] ours: bool) {
    let chat = Chat915 { ours, ..THEIRS_915 };
    let (mut app, db_path) = app_914();
    chat.message(&mut app);
    chat.edit(&mut app, T0_913, T1_915);
    let mut app = push_off_the_page_915(&mut app, &db_path);

    chat.edit(&mut app, T1_915, T2_915);
    assert_eq!(stored_915(&db_path).body, "v2");
    if ours {
        receipt_915(&mut app, ReceiptKind::Read, T2_915);
        // Resolved against the DB at the latest when it gives up waiting.
        for i in 0..70 {
            receipt_915(&mut app, ReceiptKind::Delivery, 1_000 + i);
        }
        assert_eq!(stored_915(&db_path).status, Some(MessageStatus::Read));
    }
    chat.delete(&mut app, T2_915);
    assert!(stored_915(&db_path).is_deleted);
}

/// The jump to a quoted message, for a quote that names a revision.
#[rstest]
fn a_quote_may_name_any_revision(
    #[values(THEIRS_915, OURS_GROUP_915)] chat: Chat915,
    #[values(T0_913, T1_915, T3_915)] target: i64,
) {
    let (mut app, db_path) = app_914();
    chat.edited_three_times(&mut app);
    let author = chat.author();
    let quoting = serde_json::json!({ "message": "that one", "quote": {
        "id": target, "author": author.key(), "authorNumber": author.number,
        "authorUuid": author.uuid, "text": "v3", "attachments": []
    }});
    let from = Chat915 {
        ours: false,
        ..chat
    };
    from.data_message(&mut app, T3_915 + 1, quoting);
    let mut restarted = restart_852(&db_path);
    for (when, app) in [("live", &mut app), ("after restart", &mut restarted)] {
        app.active_conversation = Some(chat.conv().to_string());
        app.scroll.focused_index = Some(1);
        app.jump_to_quote();
        assert_eq!(app.scroll.focused_index, Some(0), "{when}");
    }
}

#[rstest]
fn a_pin_may_name_any_revision(
    #[values(THEIRS_915, OURS_GROUP_915)] chat: Chat915,
    #[values(T0_913, T1_915, T3_915)] target: i64,
) {
    let (mut app, db_path) = app_914();
    chat.edited_three_times(&mut app);
    let author = chat.author();
    for (key, pinned) in [("pinMessage", true), ("unpinMessage", false)] {
        let pin = serde_json::json!({ key: {
            "targetAuthor": author.key(), "targetAuthorNumber": author.number,
            "targetAuthorUuid": author.uuid, "targetSentTimestamp": target,
            "pinDurationSeconds": -1
        }});
        let from = Chat915 {
            ours: false,
            ..chat
        };
        from.data_message(&mut app, T3_915 + 1, pin);
        for (when, app) in [("live", &app), ("after restart", &restart_852(&db_path))] {
            let m = msg_852(app, chat.conv(), T0_913);
            assert_eq!(m.is_pinned, pinned, "{when}");
        }
    }
}

#[rstest]
#[case::known_revision(false)]
#[case::read_before_the_edit(true)]
fn a_read_sync_may_name_a_revision(
    #[values(THEIRS_915, THEIRS_UUID_GROUP_915)] chat: Chat915,
    #[case] read_first: bool,
) {
    let (mut app, db_path) = app_914();
    chat.message(&mut app);
    assert_unread_914(&app, &db_path, &[(chat.conv(), 1)]);
    let read = [(chat.peer.key(), T1_915)];
    if read_first {
        phone_read_914(&mut app, &read);
    }
    chat.edit(&mut app, T0_913, T1_915);
    if !read_first {
        phone_read_914(&mut app, &read);
    }
    assert_unread_914(&app, &db_path, &[(chat.conv(), 0)]);
}

/// Signal clients don't edit polls, but a revision's timestamp is one
/// anyway.
#[test]
fn a_vote_and_a_poll_end_may_name_a_revision() {
    let (mut app, db_path) = app_914();
    receive_910(&mut app, NUMBERED_913, false, T0_913, poll_910());
    THEIRS_915.edit(&mut app, T0_913, T1_915);
    let mut vote = poll_vote_910(&[1], 1);
    vote["pollVote"]["targetSentTimestamp"] = T1_915.into();
    receive_910(&mut app, NUMBERED_913, false, T1_915 + 1, vote);
    let end = serde_json::json!({ "pollTerminate": { "targetSentTimestamp": T1_915 } });
    receive_910(&mut app, NUMBERED_913, false, T1_915 + 2, end);
    check_poll_910(&app, &db_path, NUMBERED_913.key(), |_, m, when| {
        assert_eq!(m.poll_votes.len(), 1, "{when}");
        assert!(m.poll_data.as_ref().unwrap().closed, "{when}");
    });
}

/// An end that names an edit of the poll waits for that edit. It still
/// ends the poll only if the poll's author sent it.
#[rstest]
fn an_early_poll_end_may_name_a_revision(
    #[values(NUMBERED_913, UUID_ONLY_913)] ender: Peer913,
    #[values(false, true)] poll_first: bool,
) {
    let (mut app, db_path) = app_914();
    let poll = |app: &mut App| receive_910(app, NUMBERED_913, true, T0_913, poll_910());
    if poll_first {
        poll(&mut app);
    }
    let end = serde_json::json!({ "pollTerminate": { "targetSentTimestamp": T1_915 } });
    receive_910(&mut app, ender, true, T1_915 + 1, end);
    if !poll_first {
        poll(&mut app);
    }
    check_poll_910(&app, &db_path, G1_914, |_, m, when| {
        assert!(!m.poll_data.as_ref().unwrap().closed, "{when}");
    });
    THEIRS_GROUP_915.edit(&mut app, T0_913, T1_915);
    let by_author = ender.key() == NUMBERED_913.key();
    check_poll_910(&app, &db_path, G1_914, |_, m, when| {
        let closed = m.poll_data.as_ref().unwrap().closed;
        assert_eq!(closed, by_author, "{when}");
    });
}

/// Select the message in its open chat.
fn select_915(app: &mut App, chat: Chat915) {
    app.active_conversation = Some(chat.conv().to_string());
    let conv = &app.store.conversations[chat.conv()];
    app.scroll.focused_index = conv.find_msg_idx(T0_913);
    assert!(app.scroll.focused_index.is_some());
    app.mode = InputMode::Normal;
}

/// Edit the message in the composer. Returns the revision the request
/// names, with the request on its way under the token `token`.
fn edit_here_915(app: &mut App, chat: Chat915, text: &str, token: &str) -> i64 {
    select_915(app, chat);
    assert!(route_key_edit(app, KeyCode::Char('e')).is_none());
    app.input.buffer = text.to_string();
    let Some(SendRequest::Edit {
        recipient,
        edit_timestamp,
        local_ts_ms,
        ..
    }) = app.handle_input()
    else {
        panic!("expected an edit");
    };
    app.pending
        .sends
        .insert(SendToken::new(token), (recipient, local_ts_ms));
    edit_timestamp
}

fn confirm_915(app: &mut App, token: &str, server_ts: i64) {
    app.handle_signal_event(SignalEvent::SendTimestamp {
        token: SendToken::new(token),
        server_ts,
    });
}

#[rstest]
fn our_edits_name_the_latest_revision(
    #[values(OURS_915, OURS_UUID_915, OURS_GROUP_915)] chat: Chat915,
) {
    let (mut app, db_path) = app_914();
    chat.message(&mut app);
    assert_eq!(edit_here_915(&mut app, chat, "here", "a"), T0_913);
    confirm_915(&mut app, "a", T1_915);
    assert_eq!(edit_here_915(&mut app, chat, "again", "b"), T1_915);
    confirm_915(&mut app, "b", T2_915);
    assert_text_915(&app, &db_path, chat, "again");

    // One made on the phone is the latest, then one here after a restart.
    chat.edit(&mut app, T2_915, T3_915);
    assert_text_915(&app, &db_path, chat, "v3");
    let mut app = restart_852(&db_path);
    assert_eq!(edit_here_915(&mut app, chat, "last", "c"), T3_915);
}

/// A receipt for our edit may come before signal-cli's answer to it.
#[rstest]
fn receipts_for_our_edit_update_the_message(#[values(false, true)] receipt_first: bool) {
    let (mut app, db_path) = app_914();
    OURS_915.message(&mut app);
    edit_here_915(&mut app, OURS_915, "here", "a");
    if receipt_first {
        receipt_915(&mut app, ReceiptKind::Delivery, T1_915);
    }
    confirm_915(&mut app, "a", T1_915);
    if !receipt_first {
        receipt_915(&mut app, ReceiptKind::Delivery, T1_915);
    }
    assert_status_915(&app, &db_path, OURS_915, MessageStatus::Delivered);
}

/// An edit made on the phone before ours arrives after ours was sent.
#[rstest]
fn an_older_phone_edit_leaves_our_edit_alone(#[values(false, true)] confirmed: bool) {
    let (mut app, db_path) = app_914();
    OURS_915.message(&mut app);
    edit_here_915(&mut app, OURS_915, "here", "a");
    if confirmed {
        confirm_915(&mut app, "a", T2_915);
    }
    OURS_915.edit(&mut app, T0_913, T1_915);
    assert_text_915(&app, &db_path, OURS_915, "here");
}

/// An edit that never went out doesn't count as the newest.
#[test]
fn a_failed_edit_gives_way_to_a_phone_edit() {
    let (mut app, db_path) = app_914();
    OURS_915.message(&mut app);
    edit_here_915(&mut app, OURS_915, "here", "a");
    app.handle_signal_event(SignalEvent::SendFailed {
        token: SendToken::new("a"),
        why: Default::default(),
    });
    OURS_915.edit(&mut app, T0_913, T1_915);
    assert_text_915(&app, &db_path, OURS_915, "v1");
    assert_eq!(edit_here_915(&mut app, OURS_915, "again", "b"), T1_915);
}

/// The phone edits or deletes a message sent here before signal-cli's
/// answer says what its timestamp is.
#[rstest]
fn a_phone_change_that_beats_the_sends_answer_applies(#[values(false, true)] delete: bool) {
    let (mut app, db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    app.join_conversation(NUMBERED_913.key());
    app.input.buffer = "v0".to_string();
    let Some(SendRequest::Message { local_ts_ms, .. }) = app.handle_input() else {
        panic!("expected a message");
    };
    let conv = NUMBERED_913.key().to_string();
    app.pending
        .sends
        .insert(SendToken::new("m"), (conv, local_ts_ms));
    if delete {
        OURS_915.delete(&mut app, T0_913);
    } else {
        OURS_915.edit(&mut app, T0_913, T1_915);
    }
    confirm_915(&mut app, "m", T0_913);
    if delete {
        assert_deleted_915(&app, &db_path, OURS_915);
    } else {
        assert_text_915(&app, &db_path, OURS_915, "v1");
    }
}

/// What we send about an edited message names its latest revision, while
/// the change here lands on the message.
#[rstest]
fn our_requests_name_the_latest_revision(
    #[values(THEIRS_915, THEIRS_UUID_GROUP_915, OURS_915, OURS_GROUP_915)] chat: Chat915,
) {
    use crate::handlers::keys;
    let (mut app, db_path) = app_914();
    chat.edited_three_times(&mut app);

    select_915(&mut app, chat);
    match app.prepare_reaction_send_emoji("👍") {
        Some(SendRequest::Reaction {
            target_timestamp, ..
        }) => assert_eq!(target_timestamp, T3_915),
        _ => panic!("expected a reaction"),
    }

    assert!(keys::execute_pin_toggle(&mut app).is_none());
    match keys::handle_pin_duration_key(&mut app, KeyCode::Enter) {
        Some(SendRequest::Pin {
            target_timestamp, ..
        }) => assert_eq!(target_timestamp, T3_915),
        _ => panic!("expected a pin"),
    }
    for (when, app) in [("live", &app), ("after restart", &restart_852(&db_path))] {
        let m = msg_852(app, chat.conv(), T0_913);
        assert_eq!((m.reactions.len(), m.is_pinned), (1, true), "{when}");
    }
    select_915(&mut app, chat);
    match keys::execute_pin_toggle(&mut app) {
        Some(SendRequest::Unpin {
            target_timestamp, ..
        }) => assert_eq!(target_timestamp, T3_915),
        _ => panic!("expected an unpin"),
    }
    assert!(!msg_852(&app, chat.conv(), T0_913).is_pinned);

    select_915(&mut app, chat);
    keys::execute_reply(&mut app);
    app.input.buffer = "a reply".to_string();
    match app.handle_input() {
        Some(SendRequest::Message {
            quote_timestamp, ..
        }) => assert_eq!(quote_timestamp, Some(T3_915)),
        _ => panic!("expected a message"),
    }
    // Our own quote leads back to the message too.
    app.scroll.focused_index = Some(app.store.conversations[chat.conv()].messages.len() - 1);
    app.jump_to_quote();
    assert_eq!(app.scroll.focused_index, Some(0));

    select_915(&mut app, chat);
    app.open_overlay(OverlayKind::DeleteConfirm);
    let request = keys::handle_delete_confirm_key(&mut app, KeyCode::Char('y'));
    match &request {
        Some(SendRequest::RemoteDelete {
            target_timestamp, ..
        }) => assert_eq!(*target_timestamp, T3_915),
        None => assert!(!chat.ours),
        _ => panic!("expected a delete"),
    }
    // Ours goes once the request has worked (#916).
    if let Some(request) = request {
        assert!(!msg_852(&app, chat.conv(), T0_913).is_deleted);
        let worked = crate::handlers::undo::of(&app, &request).unwrap();
        crate::handlers::undo::succeed(&mut app, worked);
    }
    assert!(msg_852(&app, chat.conv(), T0_913).is_deleted);
}

/// Reading an edited message says so of the revision that was read.
#[test]
fn a_read_receipt_names_the_latest_revision() {
    let (mut app, _db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    THEIRS_915.message(&mut app);
    THEIRS_915.edit(&mut app, T0_913, T1_915);
    app.join_conversation(THEIRS_915.conv());
    let alice = THEIRS_915.conv().to_string();
    assert_eq!(
        queued_receipts(&app),
        [(alice.clone(), vec![T1_915])],
        "to the sender"
    );
    assert_eq!(app.pending.read_syncs, [(alice, T1_915)], "to our devices");
}

/// A message edited before siggy kept revisions: only its original
/// timestamp is known, until the next edit that names it.
#[test]
fn an_edit_from_before_the_upgrade_has_no_known_revision() {
    let (mut app, db_path) = app_914();
    THEIRS_915.message(&mut app);
    let alice = RowAuthor::Ids(vec![THEIRS_915.conv().to_string()]);
    app.db
        .update_message_body(THEIRS_915.conv(), T0_913, &alice, "v1", &[], None)
        .unwrap();
    let mut app = restart_852(&db_path);
    THEIRS_915.edit(&mut app, T1_915, T2_915);
    assert_text_915(&app, &db_path, THEIRS_915, "v1");
    THEIRS_915.edit(&mut app, T0_913, T3_915);
    assert_text_915(&app, &db_path, THEIRS_915, "v3");
    THEIRS_915.edit(&mut app, T3_915, T3_915 + 10);
    assert_text_915(&app, &db_path, THEIRS_915, "v4");
}

/// What waits for its message is bounded, and the oldest goes first.
#[test]
fn early_edits_are_bounded() {
    let (mut app, db_path) = app_914();
    THEIRS_915.edit(&mut app, T0_913, T1_915);
    for i in 0..200 {
        THEIRS_915.edit(&mut app, 1_000 + i, 2_000 + i);
    }
    THEIRS_915.message(&mut app);
    assert_text_915(&app, &db_path, THEIRS_915, "v0");
}

// --- #944: what opens on a message acts on that message ---

/// Someone in our contacts whose number we haven't been told yet.
const NO_NUMBER_YET_944: Peer913 = Peer913 {
    number: None,
    uuid: NUMBERED_913.uuid,
};
/// Our messages in the chat with them.
const OURS_944: Chat915 = Chat915 {
    peer: NO_NUMBER_YET_944,
    group: false,
    ours: true,
};
const THEIRS_944: Chat915 = Chat915 {
    ours: false,
    ..OURS_944
};

/// The keys that open something on a message, and those that then act on it.
/// Between the two lots, something happens.
const OPENERS_944: &[(&str, &str)] = &[
    // Delete box, also between the two keys of `dd`
    ("dd", "y"),
    ("dd", "l"),
    ("d", "dy"),
    ("d", "dl"),
    // Quick reactions and the full emoji picker, there and back
    ("r", "1"),
    ("r", "l\n"),
    ("r", "e\n"),
    ("re", "\n"),
    ("re", "\x1b1"),
    // Action menu, and what opens from it
    ("\n", "dy"),
    ("\n", "dl"),
    ("\nd", "y"),
    ("\n", "r1"),
    ("\n", "re\n"),
    ("\n", "p\n"),
    ("\n", "f\n"),
    ("\n", "qhi\n"),
    ("\n", "e!\n"),
    ("\n", "v \n"),
    ("\nv", " \n"),
    ("\n", "x"),
    // The rest
    ("p", "\n"),
    ("f", "\n"),
    ("q", "hi\n"),
    ("e", "!\n"),
];

/// Our message (a poll, so that every action is offered) between one of
/// theirs and nothing, in the open chat. Signal has it at `T0_913`, once
/// `answer_944` says so.
fn app_944() -> App {
    let (mut app, _db_path) = app_914();
    app.store
        .contact_names
        .insert(NO_NUMBER_YET_944.key().into(), "Alice".into());
    app.store
        .get_or_create_conversation("+2", "Bob", false, &app.db);
    app.store.conversations.get_mut("+2").unwrap().accepted = true;
    let theirs = serde_json::json!({ "message": "theirs" });
    THEIRS_944.data_message(&mut app, T0_913 - 1_000, theirs);
    let chat = OURS_944.conv();
    app.store.conversations.get_mut(chat).unwrap().accepted = true;
    app.join_conversation(chat);
    app.input.buffer = "v0".to_string();
    let Some(SendRequest::Message { local_ts_ms, .. }) = app.handle_input() else {
        panic!("expected a message");
    };
    app.pending
        .sends
        .insert(SendToken::new("944"), (chat.to_string(), local_ts_ms));
    let conv = app.store.conversations.get_mut(chat).unwrap();
    conv.messages.last_mut().unwrap().poll_data = Some(PollData {
        question: "Lunch?".to_string(),
        options: vec![poll_opt(0, "yes"), poll_opt(1, "no")],
        allow_multiple: false,
        closed: false,
    });
    app.mode = InputMode::Normal;
    app
}

fn answer_944(app: &mut App) {
    confirm_915(app, "944", T0_913);
}

fn phone_sends_944(app: &mut App) {
    let important = serde_json::json!({ "message": "important" });
    OURS_944.data_message(app, T0_913 + 1_000, important);
}

fn older_arrives_944(app: &mut App) {
    let late = serde_json::json!({ "message": "late" });
    THEIRS_944.data_message(app, T0_913 - 500, late);
}

fn focus_944(app: &mut App) {
    let index = app.store.conversations[OURS_944.conv()].find_msg_idx(T0_913);
    assert!(index.is_some());
    app.scroll.focused_index = index;
}

/// Press the keys (`\n` Enter, `\x1b` Escape). Returns the last request that
/// isn't a typing indicator. Stops where siggy says the message is gone.
fn press_944(app: &mut App, keys: &str) -> Option<SendRequest> {
    let mut request = None;
    for key in keys.chars() {
        let code = match key {
            '\n' => KeyCode::Enter,
            '\x1b' => KeyCode::Esc,
            c => KeyCode::Char(c),
        };
        match route_key_edit(app, code) {
            None | Some(SendRequest::Typing { .. }) => {}
            sent => request = sent,
        }
        if says_gone_944(app) {
            break;
        }
    }
    request
}

fn says_gone_944(app: &App) -> bool {
    app.status_message.contains("gone") || app.status_message.contains("was deleted")
}

/// What a request does to which message.
fn describe_944(request: Option<SendRequest>) -> String {
    match request {
        None => "nothing sent".to_string(),
        Some(SendRequest::Reaction {
            target_timestamp, ..
        }) => format!("react to {target_timestamp}"),
        Some(SendRequest::RemoteDelete {
            target_timestamp, ..
        }) => format!("delete {target_timestamp}"),
        Some(SendRequest::Pin {
            target_timestamp, ..
        }) => format!("pin {target_timestamp}"),
        Some(SendRequest::PollVote { poll_timestamp, .. }) => format!("vote on {poll_timestamp}"),
        Some(SendRequest::PollTerminate { poll_timestamp, .. }) => format!("end {poll_timestamp}"),
        Some(SendRequest::Edit { edit_timestamp, .. }) => format!("edit {edit_timestamp}"),
        Some(SendRequest::Message {
            recipient,
            body,
            quote_timestamp,
            ..
        }) => format!("send {body:?} to {recipient}, quoting {quote_timestamp:?}"),
        Some(_) => panic!("unexpected request"),
    }
}

/// Every message Signal has, and what was done to it: the opened one, and
/// the others.
fn rows_944(app: &App) -> (Vec<String>, Vec<String>) {
    let mut chats: Vec<_> = app.store.conversations.iter().collect();
    chats.sort_by_key(|(id, _)| *id);
    chats
        .into_iter()
        .flat_map(|(_, conv)| &conv.messages)
        .filter(|m| m.status != Some(MessageStatus::Sending))
        .map(|m| {
            format!(
                "{}: deleted {}, edited {}, pinned {}, reactions {}, votes {}, closed {:?}",
                m.timestamp_ms,
                m.is_deleted,
                m.is_edited,
                m.is_pinned,
                m.reactions.len(),
                m.poll_votes.len(),
                m.poll_data.as_ref().map(|p| p.closed),
            )
        })
        .partition(|row| row.starts_with(&T0_913.to_string()))
}

/// The same keys do the same to the same message, whether something happens
/// before it is opened or while it is open.
#[rstest]
#[case::a_message_arrives(phone_sends_944, true)]
#[case::an_older_message_arrives(older_arrives_944, true)]
#[case::it_is_edited(|app: &mut App| OURS_944.edit(app, T0_913, T1_915), true)]
#[case::it_is_sent(answer_944, false)]
fn the_opened_message_is_acted_on(
    #[case] event: fn(&mut App),
    #[case] sent: bool,
    #[values(false, true)] focused: bool,
) {
    for &(open, act) in OPENERS_944 {
        // The vote overlay doesn't open on a poll that is being sent.
        if !sent && open.contains('v') {
            continue;
        }
        let keys = format!("{open:?} then {act:?}");
        let mut before = app_944();
        let mut during = app_944();
        if sent {
            answer_944(&mut before);
            answer_944(&mut during);
        }
        event(&mut before);
        focus_944(&mut before);
        let untouched = rows_944(&before);
        assert_eq!(
            describe_944(press_944(&mut before, open)),
            "nothing sent",
            "{keys}"
        );
        let expected = describe_944(press_944(&mut before, act));

        if focused {
            let newest = during.store.conversations[OURS_944.conv()].messages.len() - 1;
            during.scroll.focused_index = Some(newest);
        }
        press_944(&mut during, open);
        event(&mut during);
        let got = describe_944(press_944(&mut during, act));

        assert_eq!(got, expected, "{keys}");
        assert_eq!(rows_944(&during), rows_944(&before), "{keys}");
        assert_eq!(rows_944(&during).1, untouched.1, "{keys}: the others");
        assert!(
            expected != "nothing sent" || rows_944(&before) != untouched,
            "{keys} does something"
        );
    }
}

/// The message is gone by the time the key comes: nothing happens to any
/// other, and siggy says so.
#[rstest]
#[case::expired(|app: &mut App| {
    let conv = app.store.conversations.get_mut(OURS_944.conv()).unwrap();
    let index = conv.find_msg_idx(T0_913).unwrap();
    conv.messages[index].expires_in_seconds = 1;
    conv.messages[index].expiration_start_ms = 1;
    app.expiring_msg_count = 1;
    assert!(app.sweep_expired_messages());
})]
#[case::deleted(|app: &mut App| OURS_944.delete(app, T0_913))]
#[case::chat_merged(|app: &mut App| {
    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact_944()]));
    assert!(!app.store.conversations.contains_key(OURS_944.conv()));
})]
#[case::chat_switched(|app: &mut App| app.join_conversation("+2"))]
#[case::chat_deleted(|app: &mut App| {
    app.delete_active_conversation();
    app.active_conversation = Some("+2".to_string());
})]
fn nothing_happens_when_the_opened_message_is_gone(
    #[case] event: fn(&mut App),
    #[values(false, true)] newest: bool,
) {
    for &(open, act) in OPENERS_944 {
        let keys = format!("{open:?} then {act:?}");
        let mut app = app_944();
        answer_944(&mut app);
        if !newest {
            phone_sends_944(&mut app);
        }
        focus_944(&mut app);
        press_944(&mut app, open);
        let composing = app.reply_target.is_some() || app.editing_message.is_some();
        event(&mut app);
        // Leaving the chat drops the reply or edit with the draft (#481).
        if composing && app.reply_target.is_none() && app.editing_message.is_none() {
            continue;
        }
        app.status_message.clear();
        let untouched = rows_944(&app);

        let got = describe_944(press_944(&mut app, act));

        assert_eq!(got, "nothing sent", "{keys}");
        assert_eq!(rows_944(&app), untouched, "{keys}");
        assert!(says_gone_944(&app), "{keys}: {:?}", app.status_message);
        assert!(!app.has_overlay(), "{keys}");
        if composing {
            assert!(!app.input.buffer.is_empty(), "{keys}: the text is kept");
        }
    }
}

fn race_contact_944() -> Contact {
    Contact {
        number: NUMBERED_913.number.map(str::to_string),
        name: Some("Alice".to_string()),
        uuid: Some(NUMBERED_913.uuid.to_string()),
        username: None,
        expiration_timer: None,
    }
}

/// The issue's first repro, by its keys: theirs is newest, the box opens on
/// it, and our phone sends one.
#[test]
fn y_never_deletes_a_message_that_came_after_the_box() {
    let (mut app, _db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    THEIRS_915.message(&mut app);
    app.active_conversation = Some(THEIRS_915.conv().to_string());
    app.mode = InputMode::Normal;
    press_944(&mut app, "dd");
    let important = serde_json::json!({ "message": "important" });
    OURS_915.data_message(&mut app, T1_915, important);

    let request = press_944(&mut app, "y");

    assert_eq!(describe_944(request), "nothing sent");
    assert!(msg_852(&app, THEIRS_915.conv(), T0_913).is_deleted);
    assert!(!msg_852(&app, THEIRS_915.conv(), T1_915).is_deleted);
}

/// The menu (its entries, Copy and the Open ones with them) stays on its
/// message.
#[test]
fn the_action_menu_stays_on_its_message() {
    let (mut app, _db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    let link = serde_json::json!({ "message": "see https://example.com" });
    THEIRS_915.data_message(&mut app, T0_913, link);
    app.active_conversation = Some(THEIRS_915.conv().to_string());
    app.mode = InputMode::Normal;
    press_944(&mut app, "\n");
    let labels =
        |app: &App| -> Vec<&str> { app.action_menu_items().iter().map(|i| i.label).collect() };
    let opened = labels(&app);
    assert!(opened.contains(&"Open link"));

    let important = serde_json::json!({ "message": "important" });
    OURS_915.data_message(&mut app, T1_915, important);

    assert_eq!(labels(&app), opened);
    let body = app.selected_message().map(|m| m.body.as_str());
    assert_eq!(body, Some("see https://example.com"));
    // Closed, it is about the newest again.
    press_944(&mut app, "\x1b");
    let body = app.selected_message().map(|m| m.body.as_str());
    assert_eq!(body, Some("important"));
}

/// A message's text and attachments are rows of one timestamp, maybe one
/// that someone else's message has too. The menu stays on its row.
#[rstest]
fn the_action_menu_stays_on_its_row(mut app: App, #[values(0, 1, 2)] row: usize) {
    let mut msg = make_msg_with_ts(ALICE_866, Some("text"), Some(GROUP_866), false, T0_913);
    msg.attachments = vec![image_866("a.png"), image_866("b.png")];
    app.handle_signal_event(SignalEvent::MessageReceived(msg));
    app.active_conversation = Some(GROUP_866.to_string());
    app.scroll.focused_index = Some(row);
    app.open_overlay(OverlayKind::ActionMenu);
    let body = |app: &App| app.selected_message().map(|m| m.body.clone());
    let opened = body(&app);
    assert!(opened.is_some());

    group_text_866(&mut app, BOB_866, T0_913, "from bob");
    group_text_866(&mut app, BOB_866, T0_913 - 1, "earlier");

    assert_eq!(body(&app), opened);
}

/// The box says which message it is about, whatever arrives.
#[test]
fn the_delete_box_names_its_message() {
    let mut app = app_944();
    answer_944(&mut app);
    press_944(&mut app, "dd");
    phone_sends_944(&mut app);
    let backend = ratatui::backend::TestBackend::new(100, 24);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let screen = terminal.backend().to_string();
    assert!(screen.contains("\u{201c}v0\u{201d}"), "{screen}");
}

/// The focus is on a message, not on a place in the list: it (and where a
/// quote jump goes back to) follows that message when the list changes.
#[rstest]
#[case::an_older_message_arrives(older_arrives_944)]
#[case::a_newer_message_arrives(phone_sends_944)]
#[case::ours_moves_past_it(|app: &mut App| {
    app.input.buffer = "quick".to_string();
    let Some(SendRequest::Message { local_ts_ms, .. }) = app.handle_input() else {
        panic!("expected a message");
    };
    focus_944(app);
    let chat = OURS_944.conv().to_string();
    app.pending.sends.insert(SendToken::new("quick"), (chat, local_ts_ms));
    confirm_915(app, "quick", T0_913 - 10);
})]
#[case::chat_merged(|app: &mut App| {
    let earlier = serde_json::json!({ "message": "earlier" });
    NUMBERED_CHAT_944.data_message(app, T0_913 - 5_000, earlier);
    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact_944()]));
    assert_eq!(app.active_conversation.as_deref(), Some(NUMBERED_CHAT_944.conv()));
})]
fn the_focus_follows_its_message(#[case] event: fn(&mut App)) {
    let mut app = app_944();
    answer_944(&mut app);
    focus_944(&mut app);
    event(&mut app);
    let focused = app.scroll.focused_index.expect("still focused");
    let chat = app.active_conversation.clone().unwrap();
    let message = &app.store.conversations[&chat].messages[focused];
    assert_eq!(message.timestamp_ms, T0_913);
}

/// The same person's chat, by number.
const NUMBERED_CHAT_944: Chat915 = Chat915 {
    peer: NUMBERED_913,
    group: false,
    ours: true,
};

/// The place a chat was left at, and where a quote jump goes back to,
/// follow their messages too.
#[test]
fn saved_places_follow_their_messages() {
    let mut app = app_944();
    answer_944(&mut app);
    focus_944(&mut app);
    let index = app.scroll.focused_index;
    app.scroll.jump_stack.push((0, index));
    older_arrives_944(&mut app);
    assert_eq!(app.scroll.jump_stack, [(0, index.map(|i| i + 1))]);

    app.join_conversation("+2");
    let older = serde_json::json!({ "message": "even later" });
    THEIRS_944.data_message(&mut app, T0_913 - 400, older);
    app.join_conversation(OURS_944.conv());
    assert_eq!(app.scroll.focused_index, index.map(|i| i + 2));
}

// --- A poll ends when its author ends it ---

/// `fields` from `from`: a data message, or our phone's transcript.
fn receive_or_sync_910(
    app: &mut App,
    from: Peer913,
    group: bool,
    ts: i64,
    fields: serde_json::Value,
) {
    if from.key() != ME_913.key() {
        return receive_910(app, from, group, ts, fields);
    }
    let mut data = data_913(ts, fields);
    if !group {
        return sent_913(app, NUMBERED_913, ts, data);
    }
    data["groupInfo"] = serde_json::json!({
        "groupId": G1_914, "groupName": "Test Group", "revision": 7, "type": "DELIVER"
    });
    for key in ["destination", "destinationNumber", "destinationUuid"] {
        data[key] = serde_json::Value::Null;
    }
    let sync = serde_json::json!({ "sentMessage": data });
    receive_frame_913(app, ME_913, ts, "syncMessage", sync);
}

#[rstest]
fn a_group_poll_ends_with_its_authors_end(
    #[values(NUMBERED_913, UUID_ONLY_913, ME_913)] author: Peer913,
    #[values(NUMBERED_913, UUID_ONLY_913, ME_913)] ender: Peer913,
    #[values(false, true)] end_first: bool,
) {
    let (mut app, db_path) = app_914();
    let end = |app: &mut App| receive_or_sync_910(app, ender, true, T0_913 + 1, poll_end_910());
    if end_first {
        end(&mut app);
    }
    receive_or_sync_910(&mut app, author, true, T0_913, poll_910());
    if !end_first {
        end(&mut app);
    }
    check_poll_910(&app, &db_path, G1_914, |_, m, when| {
        let closed = m.poll_data.as_ref().unwrap().closed;
        assert_eq!(closed, author.key() == ender.key(), "{when}");
    });
}

#[rstest]
fn a_one_to_one_poll_ends_with_its_authors_end(
    #[values(NUMBERED_913, ME_913)] author: Peer913,
    #[values(NUMBERED_913, ME_913)] ender: Peer913,
) {
    let (mut app, db_path) = app_914();
    receive_or_sync_910(&mut app, author, false, T0_913, poll_910());
    receive_or_sync_910(&mut app, ender, false, T0_913 + 1, poll_end_910());
    check_poll_910(&app, &db_path, NUMBERED_913.key(), |_, m, when| {
        let closed = m.poll_data.as_ref().unwrap().closed;
        assert_eq!(closed, author.key() == ender.key(), "{when}");
    });
}

/// Two ends wait for the same poll: the author's counts, in any order.
#[rstest]
fn the_authors_early_end_counts_among_others(#[values(false, true)] author_last: bool) {
    let (mut app, db_path) = app_914();
    let mut senders = [NUMBERED_913, UUID_ONLY_913];
    if author_last {
        senders.reverse();
    }
    for (i, from) in (1..).zip(senders) {
        receive_910(&mut app, from, true, T0_913 + i, poll_end_910());
    }
    receive_910(&mut app, NUMBERED_913, true, T0_913, poll_910());
    check_poll_910(&app, &db_path, G1_914, |_, m, when| {
        assert!(m.poll_data.as_ref().unwrap().closed, "{when}");
    });
    assert!(app.pending.unmatched_poll_ends.is_empty());
}

/// Someone who wrote in the poll's millisecond is not its author.
#[test]
fn a_same_millisecond_message_does_not_make_a_poll_author() {
    let (mut app, db_path) = app_914();
    receive_910(&mut app, NUMBERED_913, true, T0_913, poll_910());
    says_914(&mut app, UUID_ONLY_913.key(), Some(G1_914), T0_913);
    receive_910(&mut app, UUID_ONLY_913, true, T0_913 + 1, poll_end_910());
    for (when, app) in [("live", &app), ("after restart", &restart_852(&db_path))] {
        let messages = &app.store.conversations[G1_914].messages;
        assert_eq!(messages.len(), 2, "{when}");
        let mut polls = messages.iter().filter_map(|m| m.poll_data.as_ref());
        assert!(!polls.next().unwrap().closed, "{when}");
    }
}

/// Two polls of the same millisecond end on their own.
#[test]
fn an_end_leaves_the_other_poll_of_the_millisecond_open() {
    let (mut app, db_path) = app_914();
    for author in [NUMBERED_913, UUID_ONLY_913] {
        receive_910(&mut app, author, true, T0_913, poll_910());
    }
    receive_910(&mut app, UUID_ONLY_913, true, T0_913 + 1, poll_end_910());
    for (when, app) in [("live", &app), ("after restart", &restart_852(&db_path))] {
        let messages = &app.store.conversations[G1_914].messages;
        assert_eq!(messages.len(), 2, "{when}");
        for m in messages {
            let closed = m.poll_data.as_ref().unwrap().closed;
            assert_eq!(closed, m.sender_id == UUID_ONLY_913.key(), "{when}");
        }
    }
}

/// The poll may be stored under its author's other id.
#[test]
fn a_poll_end_matches_either_id_of_the_author() {
    let (mut app, db_path) = app_914();
    let by_uuid = Peer913 {
        number: None,
        ..NUMBERED_913
    };
    receive_910(&mut app, by_uuid, true, T0_913, poll_910());
    app.store
        .number_to_uuid
        .insert(NUMBERED_913.key().into(), NUMBERED_913.uuid.into());
    receive_910(&mut app, NUMBERED_913, true, T0_913 + 1, poll_end_910());
    check_poll_910(&app, &db_path, G1_914, |_, m, when| {
        assert!(m.poll_data.as_ref().unwrap().closed, "{when}");
    });
}

/// A poll stored without a sender id ends by its author's name, the way
/// such a message is edited.
#[rstest]
#[case::author("Alice", true)]
#[case::someone_else("Bob", false)]
fn a_poll_without_sender_id_ends_by_name(#[case] name: &str, #[case] ends: bool) {
    let (mut app, db_path) = app_914();
    app.db
        .upsert_conversation(G1_914, "Test Group", true)
        .unwrap();
    legacy_row_914(&app, G1_914, "Alice", T0_913);
    let poll = PollData {
        question: "Lunch?".to_string(),
        options: vec![],
        allow_multiple: false,
        closed: false,
    };
    let any = crate::db::RowAuthor::Ids(vec![]);
    app.db
        .upsert_poll_data(G1_914, T0_913, &any, &poll)
        .unwrap();
    app.load_from_db().unwrap();
    app.store
        .contact_names
        .insert(NUMBERED_913.key().into(), name.into());
    receive_910(&mut app, NUMBERED_913, true, T0_913 + 1, poll_end_910());
    check_poll_910(&app, &db_path, G1_914, |_, m, when| {
        assert_eq!(m.poll_data.as_ref().unwrap().closed, ends, "{when}");
    });
}

// --- Files come from attachment rows ---
//
// A row names a local file only if siggy wrote it as an attachment row. A
// message's text is text, whatever it looks like, live and after a restart.

mod attachment_rows {
    use super::attachment_cleanup_787::{image_body, path_str, put_file};
    use super::*;
    use crate::test_support::test_tempdir;

    const CHAT: &str = "+15551234567";

    /// Where the message under test is in the history when it is loaded.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Page {
        First,
        Older,
    }

    /// An app that saves files in the returned directory.
    fn app_with_downloads() -> (App, PathBuf, PathBuf) {
        let (mut app, db_path) = app_914();
        let downloads = test_tempdir();
        app.media.download_dir = downloads.clone();
        app.image.image_mode = crate::domain::ImageMode::Halfblock;
        (app, db_path, downloads)
    }

    fn png(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        image::RgbImage::from_pixel(8, 8, image::Rgb([200, 30, 30]))
            .save(&path)
            .unwrap();
        path
    }

    fn restart(db_path: &Path, downloads: &Path) -> App {
        let config_path = db_path.parent().unwrap().join("config.toml");
        let db = Database::open(db_path).unwrap();
        let mut app = App::new("+10000000000".to_string(), db, &config_path);
        app.media.download_dir = downloads.to_path_buf();
        app.image.image_mode = crate::domain::ImageMode::Halfblock;
        app.load_from_db().unwrap();
        app
    }

    /// Fill the chat so that everything before is on the second page.
    fn push_to_older_page(app: &App) {
        app.db.begin_batch();
        for i in 1..=App::PAGE_SIZE as i64 {
            legacy_row_914(app, CHAT, "Alice", T0_913 + 1_000 + i);
        }
        app.db.commit_batch();
    }

    /// `check` the rows at [`T0_913`] after a restart, on either page.
    fn check_reloaded(
        app: App,
        db_path: &Path,
        downloads: &Path,
        page: Page,
        check: impl Fn(&App, &[&DisplayMessage]),
    ) {
        if page == Page::Older {
            push_to_older_page(&app);
        }
        drop(app);
        let mut app = restart(db_path, downloads);
        app.active_conversation = Some(CHAT.to_string());
        if page == Page::Older {
            assert!(rows(&app).is_empty(), "not on the first page");
            app.load_more_messages();
        }
        check(&app, &rows(&app));
    }

    fn rows(app: &App) -> Vec<&DisplayMessage> {
        app.store.conversations[CHAT]
            .messages
            .iter()
            .filter(|m| m.timestamp_ms == T0_913)
            .collect()
    }

    /// The labels of the action menu with the message at [`T0_913`] selected.
    fn menu(app: &mut App) -> Vec<&'static str> {
        app.active_conversation = Some(CHAT.to_string());
        let conv = &app.store.conversations[CHAT];
        app.scroll.focused_index = conv.find_msg_idx(T0_913);
        app.action_menu_items().iter().map(|i| i.label).collect()
    }

    /// Draw the chat; the screen's text and the links on it.
    fn drawn(app: &mut App) -> (String, Vec<String>) {
        app.active_conversation = Some(CHAT.to_string());
        app.scroll.focused_index = None;
        app.scroll.offset = 0;
        let backend = ratatui::backend::TestBackend::new(200, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::draw(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        let text = buf.content().iter().map(|c| c.symbol()).collect();
        let links = app.image.link_regions.iter();
        (text, links.map(|l| l.url.clone()).collect())
    }

    fn data_with_text(from: Peer913, text: &str) -> (&'static str, serde_json::Value) {
        let mut data = data_913(T0_913, serde_json::json!({ "message": text }));
        if from.key() != ME_913.key() {
            return ("dataMessage", data);
        }
        data["destination"] = NUMBERED_913.key().into();
        data["destinationNumber"] = NUMBERED_913.number.into();
        data["destinationUuid"] = NUMBERED_913.uuid.into();
        ("syncMessage", serde_json::json!({ "sentMessage": data }))
    }

    #[rstest]
    fn text_is_text_whatever_it_looks_like(
        #[values(NUMBERED_913, ME_913)] from: Peer913,
        #[values(false, true)] in_downloads: bool,
        #[values(Page::First, Page::Older)] page: Page,
        #[values("(", " -> ", "] ", "voice")] form: &str,
    ) {
        let (mut app, db_path, downloads) = app_with_downloads();
        let elsewhere = test_tempdir();
        let dir = if in_downloads { &downloads } else { &elsewhere };
        let file = png(dir, "look.png");
        let as_row = image_body(&file);
        let body = match form {
            "(" => as_row,
            " -> " => format!("[image: look.png -> {}]", path_str(&file)),
            "] " => as_row.replace("](", "] ").replace(')', ""),
            _ => as_row.replace("[image: ", "[voice \u{25b6} "),
        };
        let (key, data) = data_with_text(from, &body);
        receive_frame_into(&mut app, &downloads, from, T0_913, key, data);

        let check = |app: &App, rows: &[&DisplayMessage], when: &str| {
            assert_eq!(rows.len(), 1, "{when}");
            assert_eq!(rows[0].body, body, "{when}");
            assert_eq!(rows[0].image_path, None, "{when}");
            assert!(app.media.download_dir.is_dir(), "{when}");
        };
        check(&app, &rows(&app), "live");
        assert!(!menu(&mut app).contains(&"Open attachment"));
        let (screen, links) = drawn(&mut app);
        assert!(screen.contains("look.png"), "{screen}");
        assert!(links.is_empty(), "{links:?}");
        check_reloaded(app, &db_path, &downloads, page, |app, rows| {
            check(app, rows, "after a restart");
        });
    }

    /// An edit replaces text with text.
    #[test]
    fn edited_text_is_text() {
        let (mut app, db_path, downloads) = app_with_downloads();
        let body = image_body(&png(&downloads, "look.png"));
        incoming_913(&mut app, NUMBERED_913, T0_913, "look at this");
        let edit = serde_json::json!({
            "targetSentTimestamp": T0_913,
            "dataMessage": data_913(T0_913 + 1, serde_json::json!({ "message": body }))
        });
        receive_frame_913(&mut app, NUMBERED_913, T0_913 + 1, "editMessage", edit);
        check_reloaded(app, &db_path, &downloads, Page::First, |_, rows| {
            assert_eq!(rows[0].body, body);
            assert!(rows[0].is_edited);
            assert_eq!(rows[0].image_path, None);
        });
    }

    /// A file a person sends, or that we send from the phone, is saved in
    /// the download directory and stays the message's file.
    #[rstest]
    fn a_saved_file_is_found_again(
        #[values(NUMBERED_913, ME_913)] from: Peer913,
        // Windows allows no `>` in a file name.
        #[values("my look.png", if cfg!(windows) { "a](b) - c.png" } else { "a](b) -> c.png" }, "plan (1).pdf")]
        name: &str,
        #[values(Page::First, Page::Older)] page: Page,
    ) {
        let (mut app, db_path, downloads) = app_with_downloads();
        let source = png(&test_tempdir(), "source.png");
        let is_image = name.ends_with(".png");
        let kind = if is_image {
            "image/png"
        } else {
            "application/pdf"
        };
        let (key, mut data) = data_with_text(from, "look");
        let message = if key == "syncMessage" {
            &mut data["sentMessage"]
        } else {
            &mut data
        };
        message["attachments"] = serde_json::json!([{
            "contentType": kind, "filename": name, "id": "fictional-id.png", "size": 100,
            "width": null, "height": null, "caption": null, "uploadTimestamp": T0_913,
            "isVoiceNote": false, "file": path_str(&source)
        }]);
        receive_frame_into(&mut app, &downloads, from, T0_913, key, data);
        let saved = path_str(&downloads.join(name));

        let (_, links) = drawn(&mut app);
        assert!(links.iter().all(|l| l.starts_with("file:///")), "{links:?}");
        assert_eq!(links.len(), 1, "{links:?}");
        let check = |rows: &[&DisplayMessage], when: &str| {
            assert_eq!(rows.len(), 2, "{when}");
            assert_eq!(rows[0].image_path, None, "{when}: the text row");
            let shown = is_image.then(|| saved.replace('\\', "/"));
            let path = rows[1].image_path.as_ref().map(|p| p.replace('\\', "/"));
            assert_eq!(path, shown, "{when}");
        };
        check(&rows(&app), "live");
        check_reloaded(app, &db_path, &downloads, page, |_, rows| {
            check(rows, "after a restart");
        });
    }

    /// Store an attachment row as an earlier version left it.
    fn store_row(app: &App, sender: (&str, &str), status: Option<MessageStatus>, body: &str) {
        app.db.upsert_conversation(CHAT, "Alice", false).unwrap();
        app.db
            .insert_message_full(
                CHAT,
                sender.0,
                "2023-11-14T22:13:20Z",
                body,
                false,
                status,
                T0_913,
                sender.1,
                None,
                None,
                None,
                0,
                0,
                0,
                &[],
                body.starts_with('['),
            )
            .unwrap();
    }

    /// A stored row's file is used from the download directory, and ours
    /// from anywhere. Our messages carry our id or, before ids were stored,
    /// a delivery status; a name says nothing.
    #[rstest]
    #[case::theirs(("Alice", CHAT), None, false)]
    #[case::theirs_without_id(("Alice", ""), None, false)]
    #[case::someone_called_you(("you", CHAT), None, false)]
    #[case::someone_called_you_with_status(("you", CHAT), Some(MessageStatus::Read), false)]
    #[case::ours(("you", "+10000000000"), Some(MessageStatus::Sent), true)]
    #[case::ours_without_id(("you", ""), Some(MessageStatus::Sent), true)]
    fn where_a_stored_rows_file_may_be(
        #[case] sender: (&str, &str),
        #[case] status: Option<MessageStatus>,
        #[case] anywhere: bool,
        #[values(false, true)] in_downloads: bool,
        #[values(false, true)] arrow: bool,
        #[values(Page::First, Page::Older)] page: Page,
    ) {
        let (app, db_path, downloads) = app_with_downloads();
        let elsewhere = test_tempdir();
        let dir = if in_downloads { &downloads } else { &elsewhere };
        let file = png(dir, "look.png");
        let body = if arrow {
            format!("[image: look.png -> {}]", path_str(&file))
        } else {
            image_body(&file)
        };
        store_row(&app, sender, status, &body);
        check_reloaded(app, &db_path, &downloads, page, |_, rows| {
            let used = rows[0].image_path.is_some();
            assert_eq!(used, in_downloads || anywhere);
        });
    }

    #[rstest]
    fn a_stored_previews_image_is_in_the_download_directory(
        #[values(false, true)] in_downloads: bool,
        #[values(false, true)] ours: bool,
    ) {
        let (app, db_path, downloads) = app_with_downloads();
        let elsewhere = test_tempdir();
        let dir = if in_downloads { &downloads } else { &elsewhere };
        let file = path_str(&png(dir, "preview.png"));
        let (sender, status) = if ours {
            (("you", "+10000000000"), Some(MessageStatus::Sent))
        } else {
            (("Alice", CHAT), None)
        };
        store_row(&app, sender, status, "https://example.com");
        let preview = crate::signal::types::LinkPreview {
            url: "https://example.com".to_string(),
            title: Some("Example".to_string()),
            description: None,
            image_path: Some(file.clone()),
            image_created_by_siggy: false,
        };
        let author = if ours {
            RowAuthor::Me
        } else {
            RowAuthor::Ids(vec![CHAT.to_string()])
        };
        app.db
            .upsert_link_preview(CHAT, T0_913, &author, &preview)
            .unwrap();
        check_reloaded(app, &db_path, &downloads, Page::First, |_, rows| {
            let preview = rows[0].preview.as_ref().unwrap();
            assert_eq!(preview.title.as_deref(), Some("Example"));
            let expected = (in_downloads || ours).then_some(file.clone());
            assert_eq!(preview.image_path, expected);
        });
    }

    /// A row that names a file elsewhere shows its label, without a link,
    /// and does not open it.
    #[test]
    fn a_file_elsewhere_is_neither_linked_nor_opened() {
        let (app, db_path, downloads) = app_with_downloads();
        let elsewhere = test_tempdir();
        store_row(
            &app,
            ("Alice", CHAT),
            None,
            &image_body(&elsewhere.join("gone.png")),
        );
        drop(app);
        let mut app = restart(&db_path, &downloads);
        let (screen, links) = drawn(&mut app);
        assert!(screen.contains("[image: gone.png]"), "{screen}");
        assert!(!screen.contains("file://"), "{screen}");
        assert!(links.is_empty(), "{links:?}");
        assert!(menu(&mut app).contains(&"Open attachment"));
        app.execute_action_by_hint(ActionMenuHint::OpenAttachment);
        assert_eq!(
            app.status_message,
            "Refusing to open a file outside the download directory"
        );
    }

    /// A path is judged before the file system is asked about it.
    #[test]
    fn a_path_elsewhere_is_refused_whether_or_not_it_exists() {
        let downloads = test_tempdir();
        let elsewhere = test_tempdir();
        let there = path_str(&put_file(&elsewhere, "there.png"));
        let dotted = path_str(&downloads.join("..").join("missing.png"));
        for path in [
            there.as_str(),
            &path_str(&elsewhere.join("missing.png")),
            &dotted,
            "missing.png",
        ] {
            assert_eq!(
                classify_file_open(path, &downloads),
                OpenFileDecision::OutsideDownloadDir,
                "{path}"
            );
        }
    }

    /// Only web addresses in a text are links.
    #[rstest]
    #[case("see file:///tmp/notes.txt", &[])]
    #[case("https://example.com/?next=file:///tmp/a", &["https://example.com/?next=file:///tmp/a"])]
    fn links_in_a_text(#[case] body: &str, #[case] expected: &[&str]) {
        let (mut app, _db_path, _downloads) = app_with_downloads();
        incoming_913(&mut app, NUMBERED_913, T0_913, body);
        let (screen, links) = drawn(&mut app);
        assert!(screen.contains(body), "{screen}");
        assert_eq!(links, expected);
    }

    /// A preview's address is a link only on the web.
    #[test]
    fn a_previews_address_is_a_web_link() {
        let (mut app, _db_path, _downloads) = app_with_downloads();
        app.image.show_link_previews = true;
        let fields = serde_json::json!({ "message": "look", "previews": [{
            "url": "file:///tmp/notes.txt", "title": "Notes", "description": "",
            "image": null
        }]});
        let data = data_913(T0_913, fields);
        receive_frame_913(&mut app, NUMBERED_913, T0_913, "dataMessage", data);
        let (screen, links) = drawn(&mut app);
        assert!(screen.contains("Notes"), "{screen}");
        assert!(links.is_empty(), "{links:?}");
    }
}

// --- The vote menu shows our current vote ---

#[rstest]
#[case::no_vote_yet(None, [false, false])]
#[case::ours(Some((ME_913, 1)), [false, true])]
#[case::only_someone_elses(Some((NUMBERED_913, 1)), [false, false])]
fn the_vote_menu_opens_with_our_vote_ticked(
    #[case] vote: Option<(Peer913, i64)>,
    #[case] ticked: [bool; 2],
) {
    let (mut app, _db_path) = app_914();
    alice_is_a_contact_910(&mut app);
    receive_910(&mut app, NUMBERED_913, true, T0_913, poll_910());
    if let Some((voter, option)) = vote {
        app.handle_signal_event(SignalEvent::PollVoteReceived {
            conv_id: G1_914.to_string(),
            target_timestamp: T0_913,
            voter: voter.key().to_string(),
            voter_name: None,
            option_indexes: vec![option],
            vote_count: 1,
        });
    }
    app.join_conversation(G1_914);
    app.execute_action_by_hint(ActionMenuHint::Vote);
    assert!(app.is_overlay(OverlayKind::PollVote));
    assert_eq!(app.poll_vote.selections, ticked);
}

// --- Answering someone whose clock is ahead (#948) ---

/// Our answer is older than the message it answers. It still finds its reply.
#[rstest]
#[case::sent(true, "hi", MessageStatus::Read)]
#[case::failed(false, "hi", MessageStatus::Failed)]
#[case::poll(true, "/poll \"Lunch?\" \"Yes\" \"No\"", MessageStatus::Read)]
fn an_answer_to_a_message_from_the_future(
    mut app: App,
    #[case] arrives: bool,
    #[case] text: &str,
    #[case] expected: MessageStatus,
) {
    // Two of them: among two messages the old lookup found ours by luck.
    for (seconds, text) in [(30, "lunch?"), (31, "or dinner?")] {
        let mut question = make_msg("+1", Some(text), None, false);
        question.timestamp = chrono::Utc::now() + chrono::Duration::seconds(seconds);
        app.handle_signal_event(SignalEvent::MessageReceived(question));
    }
    app.active_conversation = Some("+1".to_string());

    app.input.buffer = text.to_string();
    app.input.cursor = text.len();
    let local_ts = match app.handle_input() {
        Some(SendRequest::Message { local_ts_ms, .. })
        | Some(SendRequest::PollCreate { local_ts_ms, .. }) => local_ts_ms,
        _ => panic!("nothing sent"),
    };
    let token = SendToken::new("rpc-948");
    app.pending
        .sends
        .insert(token.clone(), ("+1".to_string(), local_ts));
    if arrives {
        let server_ts = local_ts + 5;
        app.handle_signal_event(SignalEvent::SendTimestamp { token, server_ts });
        app.handle_signal_event(SignalEvent::ReceiptReceived {
            sender: "+1".to_string(),
            receipt_type: ReceiptKind::Read,
            timestamps: vec![server_ts],
        });
    } else {
        app.handle_signal_event(SignalEvent::SendFailed {
            token,
            why: Default::default(),
        });
    }

    let shown = &app.store.conversations["+1"].messages;
    let stored = app.db.load_messages_page("+1", 10, 0).unwrap();
    for messages in [shown, &stored] {
        assert!(messages.is_sorted_by_key(|m| m.timestamp_ms));
        let ours: Vec<_> = messages.iter().filter(|m| m.is_outgoing()).collect();
        assert_eq!(ours.len(), 1);
        assert_eq!(ours[0].status, Some(expected));
    }
}

// --- Edits that fail (#856) ---

/// Edits can overlap, and answers come in any order. What shows in the end
/// is the last text that went out, here and after a restart.
#[rstest]
#[case::both_work(&[(0, true), (1, true)], "two")]
#[case::first_fails(&[(0, false), (1, true)], "two")]
#[case::second_fails(&[(0, true), (1, false)], "one")]
#[case::second_fails_first(&[(1, false), (0, true)], "one")]
#[case::both_fail(&[(0, false), (1, false)], "zero")]
#[case::both_fail_the_other_way(&[(1, false), (0, false)], "zero")]
fn failed_edits_are_undone(mut app: App, #[case] answers: &[(usize, bool)], #[case] shown: &str) {
    push_outgoing(&mut app, "+1", "zero", MessageStatus::Sent, 1000);
    let mut tokens = Vec::new();
    for (i, text) in ["one", "two"].into_iter().enumerate() {
        app.editing_message = Some(EditTarget {
            timestamp_ms: 1000,
            conv_id: "+1".to_string(),
            original: String::new(),
        });
        app.input.buffer = text.to_string();
        app.input.cursor = text.len();
        let Some(SendRequest::Edit { local_ts_ms, .. }) = app.handle_input() else {
            panic!("expected Edit");
        };
        let token = SendToken::new(format!("edit-{i}"));
        app.pending
            .sends
            .insert(token.clone(), ("+1".to_string(), local_ts_ms));
        tokens.push(token);
        // Two edits in one millisecond would share their entry.
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    for &(edit, works) in answers {
        let token = tokens[edit].clone();
        app.handle_signal_event(if works {
            SignalEvent::SendTimestamp {
                token,
                server_ts: 2000 + edit as i64,
            }
        } else {
            SignalEvent::SendFailed {
                token,
                why: Default::default(),
            }
        });
    }
    let stored = app.db.load_messages_page("+1", 10, 0).unwrap();
    for message in [&app.store.conversations["+1"].messages[0], &stored[0]] {
        assert_eq!(message.body, shown);
        assert_eq!(message.is_edited, shown != "zero");
        assert_eq!(message.status, Some(MessageStatus::Sent));
    }
}

// --- A number that becomes known while something is on its way (#972) ---

// --- Disappearing-message timers from the contact list (#929) ---

fn contact_with_timer(seconds: Option<i64>) -> SignalEvent {
    SignalEvent::ContactList(vec![Contact {
        expiration_timer: seconds,
        ..race_contact()
    }])
}

fn timed_message(from: &str, ts: i64, seconds: i64) -> SignalEvent {
    SignalEvent::MessageReceived(SignalMessage {
        expires_in_seconds: seconds,
        ..SignalMessage {
            source: from.to_string(),
            ..uuid_keyed_message(ts, "hi")
        }
    })
}

/// The list sets the timer of a chat that is open already, and of one that is
/// opened later, also after a restart.
#[rstest]
#[case::known_chat(true, Some(3600), 3600)]
#[case::later_chat(false, Some(3600), 3600)]
#[case::switched_off(true, Some(0), 0)]
#[case::the_list_does_not_say(true, None, 60)]
fn the_contact_list_sets_the_timer(
    #[case] exists: bool,
    #[case] listed: Option<i64>,
    #[case] expected: i64,
) {
    let (mut app, db_path) = app_with_file_db();
    let open = |app: &mut App| {
        app.store
            .get_or_create_conversation(RACE_NUMBER, "Ada", false, &app.db);
    };
    if exists {
        open(&mut app);
        let conv = app.store.conversations.get_mut(RACE_NUMBER).unwrap();
        conv.expiration_timer = 60;
        app.db.update_expiration_timer(RACE_NUMBER, 60).unwrap();
    }
    app.handle_signal_event(contact_with_timer(listed));
    open(&mut app);
    assert_eq!(
        app.store.conversations[RACE_NUMBER].expiration_timer,
        expected
    );
    let stored = Database::open(&db_path)
        .unwrap()
        .load_conversations(1)
        .unwrap();
    assert_eq!(stored[0].expiration_timer, expected);
}

/// A list can be older than the newest message, so it doesn't undo what that
/// said, also when it moves the chat to the person's number.
#[rstest]
#[case::by_number(RACE_NUMBER)]
#[case::by_uuid(RACE_UUID)]
fn the_contact_list_does_not_undo_a_newer_timer(mut app: App, #[case] from: &str) {
    app.handle_signal_event(timed_message(from, 1_700_000_000_000, 60));
    app.handle_signal_event(contact_with_timer(Some(3600)));
    assert_eq!(app.store.conversations[RACE_NUMBER].expiration_timer, 60);
    // Neither does it in a chat that was deleted and opened again.
    app.store.conversations.remove(RACE_NUMBER);
    app.store
        .get_or_create_conversation(RACE_NUMBER, "Ada", false, &app.db);
    assert_eq!(app.store.conversations[RACE_NUMBER].expiration_timer, 60);
}

/// A send and an edit still find their message once its chat is keyed by
/// number.
#[rstest]
#[case::sent(false, true, "hello", Some(MessageStatus::Sent))]
#[case::failed(false, false, "hello", Some(MessageStatus::Failed))]
#[case::edited(true, true, "hello you", Some(MessageStatus::Sent))]
#[case::failed_edit(true, false, "hello", Some(MessageStatus::Sent))]
fn answers_find_a_chat_that_moved_to_its_number(
    #[case] edit: bool,
    #[case] works: bool,
    #[case] shown: &str,
    #[case] status: Option<MessageStatus>,
) {
    let (mut app, db_path) = app_with_file_db();
    let ts = 1_700_000_000_000;
    app.handle_signal_event(SignalEvent::MessageReceived(uuid_keyed_message(ts, "hi")));
    app.active_conversation = Some(RACE_UUID.to_string());
    if edit {
        push_outgoing(&mut app, RACE_UUID, "hello", MessageStatus::Sent, ts + 1);
        app.editing_message = Some(EditTarget {
            timestamp_ms: ts + 1,
            conv_id: RACE_UUID.to_string(),
            original: "hello".to_string(),
        });
    }
    app.input.buffer = if edit { "hello you" } else { "hello" }.to_string();
    app.input.cursor = app.input.buffer.len();
    let local_ts = match app.handle_input() {
        Some(SendRequest::Message { local_ts_ms, .. } | SendRequest::Edit { local_ts_ms, .. }) => {
            local_ts_ms
        }
        _ => panic!("nothing sent"),
    };
    let token = SendToken::new("rpc-972");
    app.pending
        .sends
        .insert(token.clone(), (RACE_UUID.to_string(), local_ts));

    app.handle_signal_event(SignalEvent::ContactList(vec![race_contact()]));
    app.handle_signal_event(if works {
        SignalEvent::SendTimestamp {
            token,
            server_ts: local_ts + 5,
        }
    } else {
        SignalEvent::SendFailed {
            token,
            why: Default::default(),
        }
    });

    let stored = reload_messages(&db_path, RACE_NUMBER);
    for messages in [&app.store.conversations[RACE_NUMBER].messages, &stored] {
        let ours = messages.iter().find(|m| m.is_outgoing()).unwrap();
        assert_eq!(ours.body, shown);
        assert_eq!(ours.status, status);
    }
    assert!(app.pending.edits.is_empty());
}

/// A failed edit is undone although someone it mentions got another name.
#[rstest]
fn a_failed_edit_is_undone_after_a_rename(mut app: App) {
    let bob = |name: &str| {
        SignalEvent::ContactList(vec![Contact {
            number: Some("+2".to_string()),
            uuid: Some("u-bob".to_string()),
            name: Some(name.to_string()),
            username: None,
            expiration_timer: None,
        }])
    };
    app.handle_signal_event(bob("Bob"));
    push_outgoing(&mut app, "+1", "ask", MessageStatus::Sent, 1000);
    app.active_conversation = Some("+1".to_string());
    app.editing_message = Some(EditTarget {
        timestamp_ms: 1000,
        conv_id: "+1".to_string(),
        original: "ask".to_string(),
    });
    app.input.buffer = "ask @Bob".to_string();
    app.input.cursor = app.input.buffer.len();
    app.autocomplete.pending_mentions = vec![("Bob".to_string(), Some("u-bob".to_string()))];
    let Some(SendRequest::Edit { local_ts_ms, .. }) = app.handle_input() else {
        panic!("expected Edit");
    };
    let token = SendToken::new("rpc-972");
    app.pending
        .sends
        .insert(token.clone(), ("+1".to_string(), local_ts_ms));
    app.handle_signal_event(bob("Robert"));
    assert_eq!(
        app.store.conversations["+1"].messages[0].body,
        "ask @Robert"
    );

    app.handle_signal_event(SignalEvent::SendFailed {
        token,
        why: Default::default(),
    });
    let stored = app.db.load_messages_page("+1", 10, 0).unwrap();
    for message in [&app.store.conversations["+1"].messages[0], &stored[0]] {
        assert_eq!(message.body, "ask");
        assert!(!message.is_edited);
    }
}

/// `/join @name` opens the chat under the person's number, also if they were
/// a group member before it was known.
#[rstest]
fn a_username_finds_the_number_not_the_uuid(mut app: App) {
    for person in [RACE_UUID, RACE_NUMBER] {
        app.store
            .number_to_uuid
            .insert(person.to_string(), RACE_UUID.to_string());
    }
    // The map's order is random, so one try could be luck.
    for _ in 0..40 {
        app.store.number_to_uuid = app.store.number_to_uuid.drain().collect();
        app.store.username_to_id.clear();
        app.pending.username_resolve = Some("ada.42".to_string());
        app.handle_signal_event(SignalEvent::UserStatusList(vec![UserStatus {
            recipient: "ada.42".to_string(),
            username: Some("ada.42".to_string()),
            uuid: Some(RACE_UUID.to_string()),
            registered: true,
        }]));
        assert_eq!(app.store.username_to_id["ada.42"], RACE_NUMBER);
    }
}

/// signal-cli also lists groups that we have left (#924).
#[rstest]
#[case::never_known(false, false, false, None)]
#[case::an_empty_chat_from_an_older_version(false, true, false, None)]
#[case::left_before_siggy_started(false, true, true, Some(false))]
#[case::left_just_now(true, true, true, Some(true))]
fn a_group_we_left(
    mut app: App,
    #[case] was_member: bool,
    #[case] has_chat: bool,
    #[case] has_messages: bool,
    #[case] archived: Option<bool>,
) {
    let club = |is_member| {
        SignalEvent::GroupList(vec![Group {
            id: "g1".to_string(),
            name: "Club".to_string(),
            members: vec![],
            member_uuids: vec![],
            expiration_timer: None,
            is_member,
        }])
    };
    if was_member {
        app.handle_signal_event(club(true));
    } else if has_chat {
        app.store
            .get_or_create_conversation("g1", "Club", true, &app.db);
    }
    if has_messages {
        push_outgoing(&mut app, "g1", "bye", MessageStatus::Sent, 1000);
    }
    app.handle_signal_event(club(false));
    let conv = app.store.conversations.get("g1");
    assert_eq!(conv.map(|conv| conv.archived), archived);
    assert!(!app.store.groups.contains_key("g1"));
    let stored = app.db.load_conversations(1).unwrap();
    assert_eq!(stored.first().map(|conv| conv.archived), archived);
}

/// #933: nobody else has a message that was never sent.
#[test]
fn a_message_that_was_never_sent_is_only_deleted_here() {
    use crate::handlers::keys;
    let (mut app, _db_path) = app_with_file_db();
    let ts = compose_852(&mut app, "lost");
    let conv = app.store.conversations.get_mut("+1").unwrap();
    conv.messages[0].status = Some(MessageStatus::Failed);
    app.scroll.focused_index = Some(0);

    keys::execute_react(&mut app);
    assert_eq!(
        app.status_message,
        "can't react: this message was never sent"
    );
    keys::execute_pin_toggle(&mut app);
    assert_eq!(app.status_message, "can't pin: this message was never sent");
    assert!(app.prepare_reaction_send_emoji("👍").is_none());
    let message = msg_852(&app, "+1", ts);
    assert!(message.reactions.is_empty() && !message.is_pinned);
    assert!(!app.has_overlay());

    app.scroll.focused_index = Some(0);
    keys::execute_delete_confirm(&mut app);
    assert!(app.handle_delete_confirm_key(KeyCode::Char('y')).is_none());
    assert!(msg_852(&app, "+1", ts).is_deleted);
}

/// #933: once for a chat opened during the startup sync, and still for what
/// arrives in it after that.
#[rstest]
fn read_receipts_go_out_once_during_the_sync(mut app: App) {
    app.send_read_receipts = true;
    app.set_connected();
    group_text_866(&mut app, ALICE_866, 1000, "hello");
    app.sync.active = true;
    app.join_conversation(GROUP_866);
    group_text_866(&mut app, ALICE_866, 2000, "there");
    app.end_sync();
    let mut sent: Vec<i64> = std::mem::take(&mut app.pending.read_receipts)
        .into_iter()
        .flat_map(|receipt| receipt.timestamps)
        .collect();
    sent.sort();
    assert_eq!(sent, [1000, 2000]);
    assert_eq!(app.pending.read_syncs.len(), 2);
}
