//! presage `Received` → [`SignalEvent`] mapping (#642 U11, plan KTD-5/KTD-6).
//!
//! Pure translation layer: no store access, no channels, no I/O. Identity
//! resolution (the KTD-6 selection rule, E.164-when-known-else-ACI-uuid) is
//! injected through [`IdentityResolver`] so the mapping is unit-testable
//! against constructed protos, mirroring U2's fixture list for the
//! signal-cli parser. The receive supervisor (next U11 stage) feeds this
//! from the engine thread's stream and owns persistence ordering; nothing
//! here touches the DB.
//!
//! Every proto service-id read goes through [`service_id_from`], which
//! prefers the `*_binary` field current clients send (#858).
//!
//! Attachment pointers map to [`Attachment`] rows with no `local_path`;
//! the files are fetched later, from what presage stored (`attachments.rs`,
//! #1058).
//!
//! Polls, pins, stickers, shared contacts, payments, calls and admin deletes
//! map to what the signal-cli parser makes of them (#999); the tests in
//! `receive_parity_tests.rs` compare the two. A sticker's picture is
//! fetched before the message is shown and replaces its placeholder.
//!
//! Deliberately unmapped: stories, gift badges, group calls.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::DateTime;
use presage::libsignal_service::content::{Content, ContentBody};
use presage::libsignal_service::proto;
use presage::libsignal_service::proto::sync_message::Content as SyncContent;
use presage::libsignal_service::protocol::ServiceId;
use presage::libsignal_service::zkgroup::groups::{GroupMasterKey, GroupSecretParams};
use presage::manager::LONG_TEXT_CONTENT_TYPE;
use presage::model::messages::Received;

use crate::signal::parse::described::{self, SharedContact};
use crate::signal::parse::helpers::format_expiration;
use crate::signal::types::{
    Attachment, CallStep, LinkPreview, Mention, PollData, PollOption, ReceiptKind, SignalEvent,
    SignalMessage, Sticker, StyleType, TextStyle,
};

/// Identity resolution the mapper borrows from the adapter (KTD-6). The
/// selection rule is pinned by the plan: a peer keys by E.164 when the
/// number is known, else by ACI uuid; the adapter backs this with the
/// presage store's contacts and re-keys on late contact sync (U11 race
/// test).
pub trait IdentityResolver {
    /// The E.164 for an ACI uuid, when known.
    fn number_for_aci(&self, aci: &str) -> Option<String>;
    /// Display name for an ACI uuid, when known.
    fn name_for_aci(&self, aci: &str) -> Option<String>;
    /// Whether the store says that this person is an admin of the group
    /// (an id as [`derive_group_id`] makes it). Unknown means no: this is
    /// what lets someone delete another member's message.
    fn is_group_admin(&self, _group_id: &str, _aci: &str) -> bool {
        false
    }
    /// Whether this person is in the group; `None` if the store doesn't
    /// have the group.
    fn is_group_member(&self, _group_id: &str, _aci: &str) -> Option<bool> {
        None
    }
}

/// KTD-6 peer key: E.164 when the store knows the number, else the ACI
/// uuid string as-is.
fn peer_id(aci: &str, resolver: &impl IdentityResolver) -> String {
    resolver
        .number_for_aci(aci)
        .unwrap_or_else(|| aci.to_string())
}

/// The key of the 1:1 chat with the person `service_id`, if they can have one.
/// Until someone first answers, our phone may know them only by the id of
/// their phone number (PNI). Nothing can be sent to that from here, and their
/// messages never come under it, so it is no key. presage's contacts don't
/// have PNIs, so the number has to come with the id.
fn chat_key(service_id: &str, resolver: &impl IdentityResolver) -> Option<String> {
    match ServiceId::parse_from_service_id_string(service_id)? {
        ServiceId::Aci(_) => Some(peer_id(service_id, resolver)),
        ServiceId::Pni(_) => None,
    }
}

/// A service id from a proto's `*_binary` / legacy string field pair
/// (#858). Current Signal clients fill only the binary form (16-byte uuid
/// for an ACI, 0x01 + uuid for a PNI); older clients only the string. The
/// binary form wins and renders as libsignal's standard string (bare
/// lowercase uuid for an ACI, `PNI:<uuid>` for a PNI), the same text the
/// string field carries, so identity resolution downstream is unchanged.
/// Unparseable bytes fall back to the string, which passes through as-is
/// (as before #858); an empty string counts as unset.
fn service_id_from(binary: Option<&[u8]>, string: Option<&str>) -> Option<String> {
    binary
        .and_then(ServiceId::parse_from_service_id_binary)
        .map(|id| id.service_id_string())
        .or_else(|| string.filter(|s| !s.is_empty()).map(str::to_string))
}

/// Group conversation id in signal-cli's rendering (KTD-6 format lock):
/// base64 of the 32-byte group identifier derived from the master key.
pub fn derive_group_id(master_key: &[u8]) -> Option<String> {
    let bytes: [u8; 32] = master_key.try_into().ok()?;
    let params = GroupSecretParams::derive_from_master_key(GroupMasterKey::new(bytes));
    Some(BASE64.encode(params.get_group_identifier()))
}

/// The master key of the group that someone else's `item` is for, if any:
/// who is in it has to be known before the item counts ([`is_outsider`]).
pub(super) fn sender_group(item: &Received, own_aci: &str) -> Option<[u8; 32]> {
    let Received::Content(content) = item else {
        return None;
    };
    if content.metadata.sender.service_id_string() == own_aci {
        return None;
    }
    let dm = match &content.body {
        ContentBody::DataMessage(dm) => dm,
        ContentBody::EditMessage(edit) => edit.data_message.as_ref()?,
        _ => return None,
    };
    dm.group_v2.as_ref()?.master_key.as_deref()?.try_into().ok()
}

/// Whether `item` is for a group that its sender is not a member of. Such
/// items are ignored, as signal-cli does. A group that the store doesn't
/// have says nothing about its members, so its messages still count.
pub(super) fn is_outsider(
    item: &Received,
    own_aci: &str,
    resolver: &impl IdentityResolver,
) -> bool {
    let (Received::Content(content), Some(group_id)) = (
        item,
        sender_group(item, own_aci).and_then(|key| derive_group_id(&key)),
    ) else {
        return false;
    };
    let sender = content.metadata.sender.service_id_string();
    resolver.is_group_member(&group_id, &sender) == Some(false)
}

/// Shown for each message that could not be decrypted. The server has the ack
/// already, so it doesn't come again.
pub const UNDECRYPTABLE: &str = "a message could not be decrypted and is lost";

/// Shown for each message sent on the phone that has no chat here
/// ([`chat_key`]).
pub const NO_NUMBER: &str = "message sent on the phone not shown: number unknown";

/// Map one stream item to zero or more boundary events.
pub fn map_received(
    item: &Received,
    own_aci: &str,
    resolver: &impl IdentityResolver,
) -> Vec<SignalEvent> {
    match item {
        // KTD-5: QueueEmpty IS the end-of-sync boundary; the native path
        // never runs the wall-clock heuristic.
        Received::QueueEmpty => vec![SignalEvent::SyncComplete],
        // Contacts come from the storage service (#777): presage syncs
        // them into its store, and the supervisor re-reads the store and
        // emits ContactList itself (it needs store access this pure layer
        // refuses to own).
        Received::Content(content) => map_content(content, own_aci, resolver),
        // A peer could not decrypt what we sent. Nothing to show; presage
        // logs it.
        Received::DecryptionError(_) => vec![],
        Received::Undecryptable(_) => vec![SignalEvent::Error(UNDECRYPTABLE.to_string())],
    }
}

/// Whether a stream item comes from a conversation the user blocked (U16
/// PR C), keyed like the app keys conversations (KTD-6). Matches
/// signal-cli's `isMessageBlocked`, which ignores such items outright:
/// anything a blocked contact sends (in 1:1 or in any group, receipts and
/// typing included), plus anything posted in a blocked group. Our own
/// devices' traffic is never blocked: a transcript of what we sent to a
/// blocked contact or group is still ours.
pub fn is_blocked(
    item: &Received,
    own_aci: &str,
    resolver: &impl IdentityResolver,
    blocked: &std::collections::HashSet<String>,
) -> bool {
    if blocked.is_empty() {
        return false;
    }
    let (sender, body) = match item {
        Received::Content(content) => (&content.metadata.sender, Some(&content.body)),
        Received::Undecryptable(Some(sender)) => (sender, None),
        _ => return false,
    };
    let sender = sender.service_id_string();
    if sender == own_aci {
        return false;
    }
    // The conversation key is the number when the store knows it, else
    // the uuid; an older row may use either, so check both.
    if blocked.contains(&sender)
        || resolver
            .number_for_aci(&sender)
            .is_some_and(|number| blocked.contains(&number))
    {
        return true;
    }
    body.and_then(content_group_id)
        .is_some_and(|group_id| blocked.contains(&group_id))
}

/// The group conversation a peer's content belongs to, if any: the v2
/// context of a DataMessage (also inside an edit), or a typing message's
/// group identifier.
fn content_group_id(body: &ContentBody) -> Option<String> {
    let from_context = |dm: &proto::DataMessage| {
        dm.group_v2
            .as_ref()
            .and_then(|g| g.master_key.as_deref())
            .and_then(derive_group_id)
    };
    match body {
        ContentBody::DataMessage(dm) => from_context(dm),
        ContentBody::EditMessage(em) => em.data_message.as_ref().and_then(from_context),
        ContentBody::TypingMessage(tm) => tm.group_id.as_deref().map(|g| BASE64.encode(g)),
        _ => None,
    }
}

fn map_content(
    content: &Content,
    own_aci: &str,
    resolver: &impl IdentityResolver,
) -> Vec<SignalEvent> {
    let sender_aci = content.metadata.sender.service_id_string();
    let fallback_ts = content.metadata.client_timestamp.timestamp_millis();

    match &content.body {
        ContentBody::DataMessage(dm) => {
            map_data_message(dm, &sender_aci, false, None, fallback_ts, resolver)
        }
        ContentBody::SynchronizeMessage(sm) => map_sync_message(sm, &sender_aci, own_aci, resolver),
        ContentBody::ReceiptMessage(rm) => map_receipt(rm, &sender_aci, resolver),
        ContentBody::TypingMessage(tm) => map_typing(tm, &sender_aci, resolver),
        ContentBody::EditMessage(em) => {
            map_edit(em, &sender_aci, false, None, fallback_ts, resolver)
        }
        ContentBody::CallMessage(call) => map_call(call, &sender_aci, fallback_ts, resolver),
        // Stories, decryption errors, PNI signatures, null keepalives:
        // out of scope for the core receive path (plan Phase 3 decides which
        // earn UI surface).
        _ => vec![],
    }
}

/// The conversation a DataMessage lands in (KTD-6): group id when a v2
/// group context is present; for 1:1, the sync destination when this is our
/// own outgoing echo, else the sender.
fn data_message_conv_id(
    dm: &proto::DataMessage,
    sender_id: &str,
    outgoing_destination: Option<&str>,
    resolver: &impl IdentityResolver,
) -> String {
    let _ = resolver;
    if let Some(group_id) = dm
        .group_v2
        .as_ref()
        .and_then(|g| g.master_key.as_deref())
        .and_then(derive_group_id)
    {
        return group_id;
    }
    match outgoing_destination {
        Some(dest) => dest.to_string(),
        None => sender_id.to_string(),
    }
}

fn map_data_message(
    dm: &proto::DataMessage,
    sender_aci: &str,
    is_outgoing: bool,
    outgoing_destination: Option<&str>,
    fallback_ts: i64,
    resolver: &impl IdentityResolver,
) -> Vec<SignalEvent> {
    let sender = peer_id(sender_aci, resolver);
    let sender_name = resolver.name_for_aci(sender_aci);
    let ts_ms = dm.timestamp.map(|t| t as i64).unwrap_or(fallback_ts);
    let group_id = dm
        .group_v2
        .as_ref()
        .and_then(|g| g.master_key.as_deref())
        .and_then(derive_group_id);
    if dm.group_v2.is_some() && group_id.is_none() {
        // Not a 1:1 message, and no way to tell which group's it is.
        return dropped("group message", "group");
    }
    let conv_id = data_message_conv_id(dm, &sender, outgoing_destination, resolver);

    if let Some(reaction) = &dm.reaction {
        let target_author = service_id_from(
            reaction.target_author_aci_binary.as_deref(),
            reaction.target_author_aci.as_deref(),
        )
        .map(|a| peer_id(&a, resolver))
        .unwrap_or_default();
        return vec![SignalEvent::ReactionReceived {
            conv_id,
            emoji: reaction.emoji.clone().unwrap_or_default(),
            sender,
            sender_name,
            target_author,
            target_timestamp: reaction.target_sent_timestamp.unwrap_or(0) as i64,
            is_remove: reaction.remove.unwrap_or(false),
        }];
    }

    // The order of the kinds from here on is the signal-cli parser's.
    if let Some(vote) = &dm.poll_vote {
        let Some(target_timestamp) = target_timestamp(vote.target_sent_timestamp) else {
            return dropped("poll vote", "target");
        };
        // The voter is the sender: the vote's author field names the poll's.
        return vec![SignalEvent::PollVoteReceived {
            conv_id,
            target_timestamp,
            voter: sender,
            voter_name: sender_name,
            option_indexes: vote.option_indexes.iter().copied().map(i64::from).collect(),
            vote_count: vote.vote_count.map_or(1, i64::from),
        }];
    }
    if let Some(end) = &dm.poll_terminate {
        let Some(target_timestamp) = target_timestamp(end.target_sent_timestamp) else {
            return dropped("poll end", "target");
        };
        return vec![SignalEvent::PollTerminated {
            conv_id,
            sender,
            target_timestamp,
        }];
    }
    let poll_data = match &dm.poll_create {
        Some(poll) => match map_poll(poll) {
            Some(poll_data) => Some(poll_data),
            None => return dropped("poll", "question"),
        },
        None => None,
    };

    if let Some(pin) = &dm.pin_message {
        use proto::data_message::pin_message::PinDuration;
        let Some((target_author, target_timestamp)) = target(
            pin.target_author_aci_binary.as_deref(),
            pin.target_sent_timestamp,
            resolver,
        ) else {
            return dropped("pin", "target");
        };
        return vec![SignalEvent::PinReceived {
            conv_id,
            sender,
            sender_name,
            target_author,
            target_timestamp,
            // As signal-cli writes it: 0 if the pin doesn't say.
            duration_seconds: match pin.pin_duration {
                Some(PinDuration::PinDurationForever(true)) => -1,
                Some(PinDuration::PinDurationSeconds(seconds)) => i64::from(seconds),
                Some(PinDuration::PinDurationForever(false)) | None => 0,
            },
        }];
    }
    if let Some(unpin) = &dm.unpin_message {
        let Some((target_author, target_timestamp)) = target(
            unpin.target_author_aci_binary.as_deref(),
            unpin.target_sent_timestamp,
            resolver,
        ) else {
            return dropped("unpin", "target");
        };
        return vec![SignalEvent::UnpinReceived {
            conv_id,
            sender,
            sender_name,
            target_author,
            target_timestamp,
        }];
    }

    if let Some(delete) = &dm.delete {
        return vec![SignalEvent::RemoteDeleteReceived {
            conv_id,
            sender,
            target_timestamp: delete.target_sent_timestamp.unwrap_or(0) as i64,
        }];
    }

    // An admin removed a member's message. Anyone can send this, so whether
    // the sender may is checked here, as signal-cli does before it writes a
    // frame (`IncomingMessageHandler.isNotAllowedToSendToGroup`). Like
    // there, a transcript needs no check: our phone did it. The delete then
    // counts as the author's own (#921), and the app checks that the message
    // is theirs.
    if let Some(delete) = &dm.admin_delete {
        // Only groups have admins.
        let Some(group_id) = group_id else {
            return dropped("admin delete", "group");
        };
        let Some((target_author, target_timestamp)) = target(
            delete.target_author_aci_binary.as_deref(),
            delete.target_sent_timestamp,
            resolver,
        ) else {
            return dropped("admin delete", "target");
        };
        if !is_outgoing && !resolver.is_group_admin(&group_id, sender_aci) {
            return dropped("admin delete", "admin as its sender");
        }
        return vec![SignalEvent::RemoteDeleteReceived {
            conv_id: group_id,
            sender: target_author,
            target_timestamp,
        }];
    }

    // Expiration timer update: flag bit 2, same copy as the signal-cli
    // parser so the system row renders identically per engine.
    if dm.flags.unwrap_or(0) & (proto::data_message::Flags::ExpirationTimerUpdate as u32) != 0 {
        let seconds = dm.expire_timer.unwrap_or(0) as i64;
        return vec![SignalEvent::ExpirationTimerChanged {
            conv_id,
            is_group: group_id.is_some(),
            is_outgoing,
            seconds,
            body: format_expiration(seconds),
            timestamp: DateTime::from_timestamp_millis(ts_ms).unwrap_or_default(),
            timestamp_ms: ts_ms,
        }];
    }

    let has_body = has_body(dm);
    let mut sticker = dm.sticker.as_ref().map(map_sticker);
    // Stands in for the text of a message without one.
    let mut placeholder = sticker
        .as_ref()
        .map(Sticker::placeholder)
        .or_else(|| described_content(dm))
        .filter(|_| !has_body);
    if dm.is_view_once() {
        placeholder = Some(described::VIEW_ONCE.to_string());
        sticker = None;
    }
    if !has_body && dm.attachments.is_empty() && placeholder.is_none() && poll_data.is_none() {
        // Profile-key updates, typing chrome, reactions-only protos with
        // nothing displayable: nothing to emit.
        return vec![];
    }

    let (mentions, text_styles) = map_body_ranges(&dm.body_ranges);
    let message = SignalMessage {
        source: sender,
        source_name: sender_name,
        source_uuid: Some(sender_aci.to_string()),
        timestamp: DateTime::from_timestamp_millis(ts_ms).unwrap_or_default(),
        body: placeholder.or_else(|| dm.body.clone()),
        attachments: shown_attachments(dm)
            .map(|(_, ap)| map_attachment(ap))
            .collect(),
        group_id,
        group_name: None, // resolved by the supervisor from the store
        is_outgoing,
        destination: outgoing_destination.map(|d| d.to_string()),
        mentions,
        text_styles,
        quote: dm
            .quote
            .as_ref()
            .map(|q| {
                (
                    q.id.unwrap_or(0) as i64,
                    service_id_from(q.author_aci_binary.as_deref(), q.author_aci.as_deref())
                        .map(|a| peer_id(&a, resolver))
                        .unwrap_or_default(),
                    q.text.clone().unwrap_or_default(),
                )
            })
            .or_else(|| story_quote(dm, resolver)),
        expires_in_seconds: dm.expire_timer.unwrap_or(0) as i64,
        previews: dm
            .preview
            .iter()
            .filter(|_| !dm.is_view_once())
            .map(|p| LinkPreview {
                url: p.url.clone().unwrap_or_default(),
                title: p.title.clone().filter(|t| !t.is_empty()),
                description: p.description.clone().filter(|d| !d.is_empty()),
                image_path: None, // attachment fetch is Phase 3
                image_created_by_siggy: false,
            })
            .collect(),
        // Until `attachments::fetch_sticker` has tried to get the picture.
        missing_sticker: sticker,
    };
    vec![message.into_event(poll_data)]
}

fn has_body(dm: &proto::DataMessage) -> bool {
    dm.body.as_deref().is_some_and(|b| !b.is_empty())
}

/// The files to fetch and show, each with its position among all of them, as
/// in the signal-cli parser: none of a message to view once, and not the whole
/// of a long text, which presage has put into the body.
pub(super) fn shown_attachments(
    dm: &proto::DataMessage,
) -> impl Iterator<Item = (usize, &proto::AttachmentPointer)> {
    let in_body = has_body(dm);
    let hidden = move |ap: &proto::AttachmentPointer| {
        dm.is_view_once() || (in_body && ap.content_type() == LONG_TEXT_CONTENT_TYPE)
    };
    let all = dm.attachments.iter().enumerate();
    all.filter(move |(_, ap)| !hidden(ap))
}

/// A reply to a story, which siggy doesn't have, looks like any other reply.
fn story_quote(
    dm: &proto::DataMessage,
    resolver: &impl IdentityResolver,
) -> Option<(i64, String, String)> {
    let story = dm.story_context.as_ref()?;
    let author = service_id_from(
        story.author_aci_binary.as_deref(),
        story.author_aci.as_deref(),
    )?;
    let sent = target_timestamp(story.sent_timestamp)?;
    Some((sent, peer_id(&author, resolver), "Story".to_string()))
}

/// Drop content that lacks something it needs, with one line that says what
/// and nothing about anyone.
fn dropped(kind: &str, missing: &str) -> Vec<SignalEvent> {
    crate::debug_log::logf(format_args!(
        "native receive: {kind} with no usable {missing}: dropped"
    ));
    vec![]
}

/// The timestamp that names the message something is aimed at.
fn target_timestamp(timestamp: Option<u64>) -> Option<i64> {
    timestamp
        .and_then(|ts| i64::try_from(ts).ok())
        .filter(|ts| *ts > 0)
}

/// The author's key and the timestamp of the message something is aimed at.
/// The newer kinds have only the binary form of the author's id.
fn target(
    author: Option<&[u8]>,
    timestamp: Option<u64>,
    resolver: &impl IdentityResolver,
) -> Option<(String, i64)> {
    let author = service_id_from(author, None)?;
    Some((peer_id(&author, resolver), target_timestamp(timestamp)?))
}

/// `None` for a poll without a question. A vote names the options by their
/// place, so each keeps it.
fn map_poll(poll: &proto::data_message::PollCreate) -> Option<PollData> {
    Some(PollData {
        question: poll.question.clone()?,
        options: (0..)
            .zip(&poll.options)
            .map(|(id, text)| PollOption {
                id,
                text: text.clone(),
            })
            .collect(),
        allow_multiple: poll.allow_multiple(),
        closed: false,
    })
}

/// The pack id only names the sticker: nothing is looked up by it here. The
/// emoji is any text the sender likes, and siggy puts brackets around it.
fn map_sticker(sticker: &proto::data_message::Sticker) -> Sticker {
    let pack_id = sticker.pack_id.as_deref().filter(|id| id.len() == 16);
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect();
    Sticker {
        pack_id: pack_id.map(hex).unwrap_or_default(),
        id: sticker.sticker_id.map_or(-1, i64::from),
        emoji: Some(described::clean(sticker.emoji())).filter(|emoji| !emoji.is_empty()),
    }
}

/// What a message without text holds, if siggy can only name it.
fn described_content(dm: &proto::DataMessage) -> Option<String> {
    use proto::data_message::payment::Item;
    let contacts: Vec<_> = dm.contact.iter().map(map_shared_contact).collect();
    described::contacts(&contacts).or_else(|| match dm.payment.as_ref()?.item.as_ref()? {
        Item::Notification(payment) => Some(described::payment(payment.note())),
        // Asks to turn payments on, or says that they are.
        Item::Activation(_) => None,
    })
}

fn map_shared_contact(contact: &proto::data_message::Contact) -> SharedContact<'_> {
    // signal-cli writes a blank name as none.
    fn known(text: &Option<String>) -> Option<&str> {
        text.as_deref().filter(|t| !t.trim().is_empty())
    }
    let name = contact.name.as_ref();
    let parts = name.map(|n| {
        [
            &n.prefix,
            &n.given_name,
            &n.middle_name,
            &n.family_name,
            &n.suffix,
        ]
    });
    let phones = contact.number.iter().map(|phone| phone.value());
    let emails = contact.email.iter().map(|email| email.value());
    SharedContact {
        name: parts.into_iter().flatten().filter_map(known).collect(),
        nickname: name.and_then(|n| known(&n.nickname)),
        organization: known(&contact.organization),
        addresses: phones.chain(emails).collect(),
    }
}

/// A step of an incoming 1:1 call, as the signal-cli parser reads it.
/// Answers, ICE candidates and busy signals are about calls that this device
/// makes, and a group's ring comes as `opaque`.
fn map_call(
    call: &proto::CallMessage,
    sender_aci: &str,
    timestamp_ms: i64,
    resolver: &impl IdentityResolver,
) -> Vec<SignalEvent> {
    use proto::call_message::{hangup, offer};
    let (id, step) = if let Some(offer) = &call.offer {
        let is_video = offer.r#type() == offer::Type::OfferVideoCall;
        (offer.id, CallStep::Offer { is_video })
    } else if let Some(hangup) = &call.hangup {
        // The caller's own hangup ends the call; the others tell our
        // remaining devices what one of them did.
        let step = match hangup.r#type() {
            hangup::Type::HangupAccepted => CallStep::Answered,
            hangup::Type::HangupDeclined | hangup::Type::HangupBusy => CallStep::Declined,
            hangup::Type::HangupNormal | hangup::Type::HangupNeedPermission => CallStep::HungUp,
        };
        (hangup.id, step)
    } else {
        return vec![];
    };
    let Some(id) = id else {
        return dropped("call", "id");
    };
    vec![SignalEvent::Call {
        conv_id: peer_id(sender_aci, resolver),
        call_id: id.to_string(),
        step,
        timestamp_ms,
    }]
}

fn map_sync_message(
    sm: &proto::SyncMessage,
    sender_aci: &str,
    own_aci: &str,
    resolver: &impl IdentityResolver,
) -> Vec<SignalEvent> {
    // Sync messages are only valid from our own account.
    if sender_aci != own_aci {
        crate::debug_log::logf(format_args!(
            "native receive: ignoring a {} sync message not sent by our own account",
            sync_kind(sm)
        ));
        return vec![];
    }

    // Outgoing echo (another of our devices sent something), including Note
    // to Self - the same envelope shape signal-cli exposes as
    // syncMessage.sentMessage (#639 spike finding).
    if let Some(SyncContent::Sent(sent)) = &sm.content {
        // Current phones fill only destination_service_id_binary (#858).
        let service_id = service_id_from(
            sent.destination_service_id_binary.as_deref(),
            sent.destination_service_id.as_deref(),
        );
        let destination = service_id
            .as_deref()
            .and_then(|id| chat_key(id, resolver))
            .or_else(|| sent.destination_e164.clone().filter(|e| !e.is_empty()));
        // The last resort for a 1:1 chat is the sender, which here is this
        // account: without a recipient or a group it would be filed under
        // our own number, as in the signal-cli parser (#913).
        let data = sent
            .message
            .as_ref()
            .or_else(|| sent.edit_message.as_ref()?.data_message.as_ref());
        if destination.is_none() && data.is_some_and(|dm| dm.group_v2.is_none()) {
            crate::debug_log::logf(format_args!(
                "native receive: sent 1:1 transcript with no usable destination: dropped ({})",
                about_transcript(sent)
            ));
            // Android sends some transcripts a second time, first without any
            // destination. One that has an id comes only once.
            let is_lost = service_id.is_some()
                && sent.message.as_ref().is_some_and(|dm| {
                    let events = map_data_message(dm, own_aci, true, None, 0, resolver);
                    events.iter().any(|event| {
                        matches!(
                            event,
                            SignalEvent::MessageReceived(_) | SignalEvent::PollCreated { .. }
                        )
                    })
                });
            return if is_lost {
                vec![SignalEvent::Error(NO_NUMBER.to_string())]
            } else {
                vec![]
            };
        }
        let fallback_ts = sent.timestamp.unwrap_or(0) as i64;
        if let Some(dm) = &sent.message {
            return map_data_message(
                dm,
                own_aci,
                true,
                destination.as_deref(),
                fallback_ts,
                resolver,
            );
        }
        if let Some(em) = &sent.edit_message {
            return map_edit(
                em,
                own_aci,
                true,
                destination.as_deref(),
                fallback_ts,
                resolver,
            );
        }
        return vec![];
    }

    // Read syncs from our other devices: (sender, timestamp) pairs the app
    // uses to clear unread state.
    let read_pairs: Vec<(String, i64)> = sm
        .read
        .iter()
        .filter_map(|r| {
            let sender = service_id_from(r.sender_aci_binary.as_deref(), r.sender_aci.as_deref())?;
            Some((peer_id(&sender, resolver), r.timestamp.unwrap_or(0) as i64))
        })
        .collect();
    if !read_pairs.is_empty() {
        return vec![SignalEvent::ReadSyncReceived {
            read_messages: read_pairs,
        }];
    }

    if let Some(SyncContent::DeleteForMe(delete)) = &sm.content {
        return map_delete_for_me(delete, resolver);
    }

    vec![]
}

/// What a transcript holds and which fields name its chat, for logs: never an
/// id, a number or any text.
fn about_transcript(sent: &proto::sync_message::Sent) -> String {
    let yes_no = |present: bool| if present { "yes" } else { "no" };
    let has_text = |field: &Option<String>| yes_no(field.as_ref().is_some_and(|t| !t.is_empty()));
    let binary = sent.destination_service_id_binary.as_ref();
    format!(
        "{}, number: {}, service id: {}, binary service id: {}, unidentified_status: {}, \
         is_recipient_update: {}",
        transcript_kind(sent),
        has_text(&sent.destination_e164),
        has_text(&sent.destination_service_id),
        yes_no(binary.is_some_and(|bytes| !bytes.is_empty())),
        sent.unidentified_status.len(),
        sent.is_recipient_update(),
    )
}

/// In the order in which [`map_data_message`] looks for them.
fn transcript_kind(sent: &proto::sync_message::Sent) -> &'static str {
    let Some(dm) = &sent.message else {
        return if sent.edit_message.is_some() {
            "edit"
        } else {
            "other"
        };
    };
    let is_timer = proto::data_message::Flags::ExpirationTimerUpdate as u32;
    let kinds = [
        (dm.reaction.is_some(), "reaction"),
        (dm.poll_vote.is_some(), "poll vote"),
        (dm.poll_terminate.is_some(), "poll end"),
        (dm.poll_create.is_some(), "poll"),
        (dm.pin_message.is_some(), "pin"),
        (dm.unpin_message.is_some(), "unpin"),
        (dm.delete.is_some(), "delete"),
        (dm.admin_delete.is_some(), "admin delete"),
        (dm.flags() & is_timer != 0, "timer"),
        (dm.is_view_once(), "view once"),
        (dm.sticker.is_some(), "sticker"),
        (!dm.attachments.is_empty(), "attachment"),
        (has_body(dm), "text"),
        (!dm.contact.is_empty(), "contact"),
        (dm.payment.is_some(), "payment"),
    ];
    let kind = kinds.into_iter().find(|(is_it, _)| *is_it);
    kind.map_or("other", |(_, name)| name)
}

/// What a sync message carries, for logs: never its content. The kinds
/// are one oneof since the #777 proto bump; `read` and `viewed` stay
/// repeated fields beside it.
fn sync_kind(sm: &proto::SyncMessage) -> &'static str {
    match &sm.content {
        Some(SyncContent::Sent(_)) => "sent",
        Some(SyncContent::DeleteForMe(_)) => "deleteForMe",
        Some(SyncContent::MessageRequestResponse(_)) => "messageRequestResponse",
        Some(SyncContent::Blocked(_)) => "blocked",
        Some(SyncContent::Contacts(_)) => "contacts",
        Some(SyncContent::Request(_)) => "request",
        Some(SyncContent::Keys(_)) => "keys",
        Some(SyncContent::FetchLatest(_)) => "fetchLatest",
        Some(_) => "other",
        None if !sm.read.is_empty() => "read",
        None if !sm.viewed.is_empty() => "viewed",
        None => "other",
    }
}

/// "Delete for me" from another of our devices (#860): one
/// [`SignalEvent::DeleteForMeReceived`] per message, and one event per
/// deleted chat, keyed like the conversation (KTD-6). An entry missing its
/// conversation, author or a non-zero timestamp, or naming one that does
/// not parse, is dropped whole: a delete is never guessed at. A deleted chat
/// can lose some of the messages it names that way, which deletes less, but
/// not all. `attachmentDeletes` are left unmapped (logged): siggy stores
/// nothing that identifies one attachment of a message.
fn map_delete_for_me(
    delete: &proto::sync_message::DeleteForMe,
    resolver: &impl IdentityResolver,
) -> Vec<SignalEvent> {
    let unmapped = delete.attachment_deletes.len();
    if unmapped > 0 {
        crate::debug_log::logf(format_args!(
            "native receive: {unmapped} attachment delete-for-me item(s) not applied"
        ));
    }
    let chat = |conversation: &Option<proto::ConversationIdentifier>| {
        let id = conversation
            .as_ref()
            .and_then(|c| delete_for_me_conversation(c, resolver));
        if id.is_none() {
            crate::debug_log::logf(format_args!(
                "native receive: delete-for-me without a usable conversation dropped"
            ));
        }
        id
    };
    let mut events = Vec::new();
    for deletes in &delete.message_deletes {
        let Some(conv_id) = chat(&deletes.conversation) else {
            continue;
        };
        for (target_author, target_timestamp) in delete_for_me_messages(&deletes.messages, resolver)
        {
            events.push(SignalEvent::DeleteForMeReceived {
                conv_id: conv_id.clone(),
                target_author,
                target_timestamp,
            });
        }
    }
    for deleted in &delete.conversation_deletes {
        let Some(conv_id) = chat(&deleted.conversation) else {
            continue;
        };
        let recent = delete_for_me_messages(&deleted.most_recent_messages, resolver);
        let recent_lasting =
            delete_for_me_messages(&deleted.most_recent_non_expiring_messages, resolver);
        if recent.is_empty() && recent_lasting.is_empty() {
            crate::debug_log::log("native receive: chat delete without a usable message dropped");
            continue;
        }
        events.push(SignalEvent::ChatDeleteForMeReceived {
            conv_id,
            recent,
            recent_lasting,
            is_full_delete: deleted.is_full_delete.unwrap_or(false),
        });
    }
    let local_only = delete.local_only_conversation_deletes.iter();
    let local_only = local_only.filter_map(|deleted| chat(&deleted.conversation));
    events.extend(local_only.map(|conv_id| SignalEvent::LocalChatDeleteForMeReceived { conv_id }));
    events
}

/// The messages a delete-for-me names, as `(author, timestamp)`, without
/// those that can't be found by it.
fn delete_for_me_messages(
    messages: &[proto::AddressableMessage],
    resolver: &impl IdentityResolver,
) -> Vec<(String, i64)> {
    let usable = |message: &proto::AddressableMessage| {
        let author = message
            .author
            .as_ref()
            .and_then(|a| delete_for_me_author(a, resolver));
        let timestamp = message
            .sent_timestamp
            .filter(|ts| *ts > 0)
            .and_then(|ts| i64::try_from(ts).ok());
        let named = author.zip(timestamp);
        if named.is_none() {
            crate::debug_log::logf(format_args!(
                "native receive: delete-for-me entry without a usable author or timestamp dropped"
            ));
        }
        named
    };
    messages.iter().filter_map(usable).collect()
}

/// The conversation key a delete-for-me names: a 1:1 thread by service id
/// (binary or string) or E.164, a group by its 32-byte identifier, base64
/// as the app keys groups.
fn delete_for_me_conversation(
    conversation: &proto::ConversationIdentifier,
    resolver: &impl IdentityResolver,
) -> Option<String> {
    use proto::conversation_identifier::Identifier;
    match conversation.identifier.as_ref()? {
        Identifier::ThreadServiceIdBinary(bytes) => {
            service_id_from(Some(bytes), None).and_then(|id| chat_key(&id, resolver))
        }
        Identifier::ThreadServiceId(id) => chat_key(id, resolver),
        Identifier::ThreadGroupId(identifier) => {
            (identifier.len() == 32).then(|| BASE64.encode(identifier))
        }
        Identifier::ThreadE164(number) => Some(number.clone()).filter(|n| !n.is_empty()),
    }
}

/// The author key of a message a delete-for-me names, like the
/// conversation's: our own messages come out as our own key (the own
/// number, through the supervisor's seeded resolver).
fn delete_for_me_author(
    author: &proto::addressable_message::Author,
    resolver: &impl IdentityResolver,
) -> Option<String> {
    use proto::addressable_message::Author;
    match author {
        Author::AuthorServiceIdBinary(bytes) => {
            service_id_from(Some(bytes), None).map(|id| peer_id(&id, resolver))
        }
        Author::AuthorServiceId(id) => {
            service_id_from(None, Some(id)).map(|id| peer_id(&id, resolver))
        }
        Author::AuthorE164(number) => Some(number.clone()).filter(|n| !n.is_empty()),
    }
}

fn map_receipt(
    rm: &proto::ReceiptMessage,
    sender_aci: &str,
    resolver: &impl IdentityResolver,
) -> Vec<SignalEvent> {
    use proto::receipt_message::Type;
    let receipt_type = match rm.r#type.and_then(|t| Type::try_from(t).ok()) {
        Some(Type::Delivery) => ReceiptKind::Delivery,
        Some(Type::Read) => ReceiptKind::Read,
        Some(Type::Viewed) => ReceiptKind::Viewed,
        None => return vec![],
    };
    vec![SignalEvent::ReceiptReceived {
        sender: peer_id(sender_aci, resolver),
        receipt_type,
        timestamps: rm.timestamp.iter().map(|t| *t as i64).collect(),
    }]
}

fn map_typing(
    tm: &proto::TypingMessage,
    sender_aci: &str,
    resolver: &impl IdentityResolver,
) -> Vec<SignalEvent> {
    use proto::typing_message::Action;
    let Some(action) = tm.action.and_then(|a| Action::try_from(a).ok()) else {
        return vec![];
    };
    // TypingMessage carries the 32-byte group identifier directly (not a
    // master key), so base64 alone matches the conversation id format.
    let group_id = tm.group_id.as_deref().map(|g| BASE64.encode(g));
    vec![SignalEvent::TypingIndicator {
        sender: peer_id(sender_aci, resolver),
        sender_name: resolver.name_for_aci(sender_aci),
        is_typing: action == Action::Started,
        group_id,
    }]
}

fn map_edit(
    em: &proto::EditMessage,
    sender_aci: &str,
    is_outgoing: bool,
    outgoing_destination: Option<&str>,
    fallback_ts: i64,
    resolver: &impl IdentityResolver,
) -> Vec<SignalEvent> {
    let Some(dm) = &em.data_message else {
        return vec![];
    };
    let sender = peer_id(sender_aci, resolver);
    let new_timestamp = dm.timestamp.map(|t| t as i64).unwrap_or(fallback_ts);
    // The new body's ranges, read like a plain message's (#868).
    let (mentions, text_styles) = map_body_ranges(&dm.body_ranges);
    vec![SignalEvent::EditReceived {
        conv_id: data_message_conv_id(dm, &sender, outgoing_destination, resolver),
        sender: sender.clone(),
        sender_name: resolver.name_for_aci(sender_aci),
        target_timestamp: em.target_sent_timestamp.unwrap_or(0) as i64,
        new_body: dm.body.clone().unwrap_or_default(),
        mentions,
        text_styles,
        new_timestamp,
        is_outgoing,
    }]
}

fn map_body_ranges(ranges: &[proto::BodyRange]) -> (Vec<Mention>, Vec<TextStyle>) {
    use proto::body_range::{AssociatedValue, Style};
    let mut mentions = Vec::new();
    let mut styles = Vec::new();
    for r in ranges {
        let start = r.start.unwrap_or(0) as usize;
        let length = r.length.unwrap_or(0) as usize;
        // The two mention forms are a oneof, so each arm has only its own
        // field to read (#858). An unparseable binary ACI drops the mention
        // and keeps the text.
        let mention = |uuid: Option<String>| {
            uuid.map(|uuid| Mention {
                start,
                length,
                uuid,
            })
        };
        match &r.associated_value {
            Some(AssociatedValue::MentionAci(aci)) => {
                mentions.extend(mention(service_id_from(None, Some(aci))));
            }
            Some(AssociatedValue::MentionAciBinary(bytes)) => {
                mentions.extend(mention(service_id_from(Some(bytes), None)));
            }
            Some(AssociatedValue::Style(s)) => {
                let style = match Style::try_from(*s).ok() {
                    Some(Style::Bold) => StyleType::Bold,
                    Some(Style::Italic) => StyleType::Italic,
                    Some(Style::Spoiler) => StyleType::Spoiler,
                    Some(Style::Strikethrough) => StyleType::Strikethrough,
                    Some(Style::Monospace) => StyleType::Monospace,
                    _ => continue,
                };
                styles.push(TextStyle {
                    start,
                    length,
                    style,
                });
            }
            // Future range kinds: skip rather than guess.
            _ => {}
        }
    }
    (mentions, styles)
}

/// Attachment id as signal-cli renders it: the CDN key when present, else
/// the numeric CDN id (U2 format lock; also the stem for generated
/// filenames in the shared naming helper).
pub(super) fn attachment_id(ap: &proto::AttachmentPointer) -> String {
    use proto::attachment_pointer::AttachmentIdentifier;
    match &ap.attachment_identifier {
        Some(AttachmentIdentifier::CdnId(id)) => id.to_string(),
        Some(AttachmentIdentifier::CdnKey(key)) => key.clone(),
        None => String::new(),
    }
}

fn map_attachment(ap: &proto::AttachmentPointer) -> Attachment {
    Attachment {
        id: attachment_id(ap),
        content_type: ap
            .content_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_string()),
        filename: ap.file_name.clone().filter(|f| !f.is_empty()),
        // The file comes after the message (`attachments::mark_missing`).
        // Until then the row is a placeholder, like signal-cli's without one.
        local_path: None,
        created_by_siggy: false,
        missing: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use presage::libsignal_service::content::Metadata;
    use presage::libsignal_service::protocol::Aci;
    use std::collections::HashMap;

    const ALICE_ACI: &str = "9d0652a3-dcc3-4d11-975f-74d61598733f";
    const OWN_ACI: &str = "8eb3dbda-7a9d-4344-8167-d037a7e2bbbd";
    const ALICE_E164: &str = "+15550001111";

    #[derive(Default)]
    struct FakeResolver {
        numbers: HashMap<String, String>,
        names: HashMap<String, String>,
    }

    impl FakeResolver {
        fn with_alice() -> Self {
            let mut r = Self::default();
            r.numbers
                .insert(ALICE_ACI.to_string(), ALICE_E164.to_string());
            r.names.insert(ALICE_ACI.to_string(), "Alice".to_string());
            r
        }
    }

    impl IdentityResolver for FakeResolver {
        fn number_for_aci(&self, aci: &str) -> Option<String> {
            self.numbers.get(aci).cloned()
        }
        fn name_for_aci(&self, aci: &str) -> Option<String> {
            self.names.get(aci).cloned()
        }
    }

    fn metadata_from(aci: &str) -> Metadata {
        let sender: ServiceId = Aci::from(aci.parse::<uuid::Uuid>().unwrap()).into();
        Metadata {
            sender,
            destination: Aci::from(OWN_ACI.parse::<uuid::Uuid>().unwrap()).into(),
            sender_device: 1u32.try_into().unwrap(),
            pni_verified: None,
            client_timestamp: DateTime::from_timestamp_millis(1_700_000_000_000).unwrap(),
            server_timestamp: DateTime::from_timestamp_millis(1_700_000_000_500).unwrap(),
            needs_receipt: false,
            unidentified_sender: false,
            was_plaintext: false,
            server_guid: None,
        }
    }

    fn content(aci: &str, body: impl Into<ContentBody>) -> Content {
        Content::from_body(body, metadata_from(aci))
    }

    fn text_data_message(body: &str, ts: u64) -> proto::DataMessage {
        proto::DataMessage {
            body: Some(body.to_string()),
            timestamp: Some(ts),
            ..Default::default()
        }
    }

    // --- KTD-5: sync boundary ---

    #[test]
    fn queue_empty_maps_to_sync_complete() {
        let events = map_received(&Received::QueueEmpty, OWN_ACI, &FakeResolver::default());
        assert!(matches!(&events[..], [SignalEvent::SyncComplete]));
    }

    /// Contacts arrive through the storage service (#777): the "fetch the
    /// latest manifest" sync that announces a change maps to nothing here
    /// (the supervisor reloads the store itself), and so does a
    /// decryption error.
    #[test]
    fn storage_fetch_latest_and_decryption_errors_emit_nothing_here() {
        use proto::sync_message::fetch_latest::Type;
        let fetch = proto::SyncMessage::from(proto::sync_message::FetchLatest {
            r#type: Some(Type::StorageManifest as i32),
        });
        let c = content(OWN_ACI, fetch);
        assert!(
            map_received(
                &Received::Content(Box::new(c)),
                OWN_ACI,
                &FakeResolver::default()
            )
            .is_empty()
        );
        let alice: ServiceId = Aci::from(ALICE_ACI.parse::<uuid::Uuid>().unwrap()).into();
        assert!(
            map_received(
                &Received::DecryptionError(alice),
                OWN_ACI,
                &FakeResolver::default()
            )
            .is_empty()
        );
    }

    /// The server has the ack, so it won't come again. As signal-cli's
    /// exceptions, it is said in the status bar, without who or what.
    #[test]
    fn an_undecryptable_message_is_said() {
        let alice: ServiceId = Aci::from(ALICE_ACI.parse::<uuid::Uuid>().unwrap()).into();
        for sender in [Some(alice), None] {
            let item = Received::Undecryptable(sender);
            let events = map_received(&item, OWN_ACI, &FakeResolver::with_alice());
            let [SignalEvent::Error(text)] = &events[..] else {
                panic!("{events:?}");
            };
            assert_eq!(text, UNDECRYPTABLE);
        }
    }

    #[test]
    fn a_blocked_senders_undecryptable_message_is_ignored() {
        let alice: ServiceId = Aci::from(ALICE_ACI.parse::<uuid::Uuid>().unwrap()).into();
        let resolver = FakeResolver::with_alice();
        let blocked = std::collections::HashSet::from([ALICE_ACI.to_string()]);
        let ignored = |sender| {
            let item = Received::Undecryptable(sender);
            is_blocked(&item, OWN_ACI, &resolver, &blocked)
        };
        assert!(ignored(Some(alice)));
        assert!(!ignored(None));
        let own: ServiceId = Aci::from(OWN_ACI.parse::<uuid::Uuid>().unwrap()).into();
        assert!(!ignored(Some(own)));
    }

    // --- KTD-6: identity selection rule ---

    #[test]
    fn known_number_keys_conversation_by_e164() {
        let c = content(ALICE_ACI, text_data_message("hi", 1_700_000_000_000));
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::MessageReceived(m)] = &events[..] else {
            panic!("expected one MessageReceived, got {events:?}");
        };
        assert_eq!(m.source, ALICE_E164);
        assert_eq!(m.source_uuid.as_deref(), Some(ALICE_ACI));
        assert_eq!(m.source_name.as_deref(), Some("Alice"));
    }

    #[test]
    fn unknown_number_falls_back_to_aci_uuid() {
        let c = content(ALICE_ACI, text_data_message("hi", 1_700_000_000_000));
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::default(),
        );
        let [SignalEvent::MessageReceived(m)] = &events[..] else {
            panic!("expected one MessageReceived");
        };
        assert_eq!(m.source, ALICE_ACI, "uuid key when number unknown");
        assert!(m.source_name.is_none());
    }

    #[test]
    fn group_master_key_derives_stable_base64_id() {
        let mk = [7u8; 32];
        let id1 = derive_group_id(&mk).unwrap();
        let id2 = derive_group_id(&mk).unwrap();
        assert_eq!(id1, id2, "derivation must be deterministic");
        // 32-byte identifier -> 44-char standard base64 with padding,
        // matching signal-cli's rendering (U2 id-format lock).
        assert_eq!(id1.len(), 44);
        assert!(id1.ends_with('='));
        assert!(derive_group_id(&[1u8; 16]).is_none(), "wrong-length key");
    }

    #[test]
    fn group_message_keys_by_derived_group_id() {
        let mk = [9u8; 32];
        let mut dm = text_data_message("group hello", 1_700_000_000_000);
        dm.group_v2 = Some(proto::GroupContextV2 {
            master_key: Some(mk.to_vec()),
            ..Default::default()
        });
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::MessageReceived(m)] = &events[..] else {
            panic!("expected one MessageReceived");
        };
        assert_eq!(m.group_id.as_deref(), derive_group_id(&mk).as_deref());
        assert_eq!(m.source, ALICE_E164, "sender still resolves to E164");
    }

    // --- message payload fidelity ---

    #[test]
    fn body_ranges_split_into_mentions_and_styles() {
        let mut dm = text_data_message("hey \u{fffc} *bold*", 1_700_000_000_000);
        dm.body_ranges = vec![
            proto::BodyRange {
                start: Some(4),
                length: Some(1),
                associated_value: Some(proto::body_range::AssociatedValue::MentionAci(
                    OWN_ACI.to_string(),
                )),
            },
            proto::BodyRange {
                start: Some(6),
                length: Some(4),
                associated_value: Some(proto::body_range::AssociatedValue::Style(
                    proto::body_range::Style::Bold as i32,
                )),
            },
        ];
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::MessageReceived(m)] = &events[..] else {
            panic!("expected one MessageReceived");
        };
        assert_eq!(m.mentions.len(), 1);
        assert_eq!(m.mentions[0].uuid, OWN_ACI);
        assert_eq!(m.mentions[0].start, 4);
        assert_eq!(m.text_styles.len(), 1);
        assert_eq!(m.text_styles[0].style, StyleType::Bold);
    }

    #[test]
    fn quote_resolves_author_to_peer_key() {
        let mut dm = text_data_message("replying", 1_700_000_000_000);
        dm.quote = Some(proto::data_message::Quote {
            id: Some(1_699_999_999_000),
            author_aci: Some(ALICE_ACI.to_string()),
            text: Some("original".to_string()),
            ..Default::default()
        });
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::MessageReceived(m)] = &events[..] else {
            panic!("expected one MessageReceived");
        };
        assert_eq!(
            m.quote,
            Some((
                1_699_999_999_000,
                ALICE_E164.to_string(),
                "original".to_string()
            ))
        );
    }

    #[test]
    fn attachment_pointer_maps_without_local_path() {
        let mut dm = proto::DataMessage {
            timestamp: Some(1_700_000_000_000),
            ..Default::default()
        };
        dm.attachments = vec![proto::AttachmentPointer {
            content_type: Some("image/png".to_string()),
            file_name: Some("cat.png".to_string()),
            attachment_identifier: Some(proto::attachment_pointer::AttachmentIdentifier::CdnKey(
                "abc123".to_string(),
            )),
            ..Default::default()
        }];
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::MessageReceived(m)] = &events[..] else {
            panic!("attachment-only message must still emit");
        };
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].id, "abc123");
        assert_eq!(m.attachments[0].content_type, "image/png");
        assert_eq!(m.attachments[0].filename.as_deref(), Some("cat.png"));
        assert!(m.attachments[0].local_path.is_none());
    }

    #[test]
    fn empty_data_message_emits_nothing() {
        let dm = proto::DataMessage {
            timestamp: Some(1_700_000_000_000),
            profile_key: Some(vec![1, 2, 3]),
            ..Default::default()
        };
        let c = content(ALICE_ACI, dm);
        assert!(
            map_received(
                &Received::Content(Box::new(c)),
                OWN_ACI,
                &FakeResolver::with_alice()
            )
            .is_empty(),
            "profile-key-only protos are chrome, not messages"
        );
    }

    // --- reactions / deletes / edits / timer ---

    #[test]
    fn reaction_maps_with_resolved_target_author() {
        let mut dm = proto::DataMessage {
            timestamp: Some(1_700_000_001_000),
            ..Default::default()
        };
        dm.reaction = Some(proto::data_message::Reaction {
            emoji: Some("👍".to_string()),
            remove: Some(false),
            target_author_aci: Some(OWN_ACI.to_string()),
            target_sent_timestamp: Some(1_700_000_000_000),
            ..Default::default()
        });
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [
            SignalEvent::ReactionReceived {
                conv_id,
                emoji,
                sender,
                target_author,
                target_timestamp,
                is_remove,
                ..
            },
        ] = &events[..]
        else {
            panic!("expected ReactionReceived, got {events:?}");
        };
        assert_eq!(conv_id, ALICE_E164);
        assert_eq!(emoji, "👍");
        assert_eq!(sender, ALICE_E164);
        assert_eq!(target_author, OWN_ACI, "own aci has no number mapping");
        assert_eq!(*target_timestamp, 1_700_000_000_000);
        assert!(!is_remove);
    }

    #[test]
    fn remote_delete_maps_to_conv_and_target() {
        let mut dm = proto::DataMessage {
            timestamp: Some(1_700_000_002_000),
            ..Default::default()
        };
        dm.delete = Some(proto::data_message::Delete {
            target_sent_timestamp: Some(1_700_000_000_000),
        });
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        assert!(matches!(
            &events[..],
            [SignalEvent::RemoteDeleteReceived { conv_id, target_timestamp: 1_700_000_000_000, .. }]
                if conv_id == ALICE_E164
        ));
    }

    #[test]
    fn edit_maps_target_and_new_body() {
        let em = proto::EditMessage {
            target_sent_timestamp: Some(1_700_000_000_000),
            data_message: Some(text_data_message("fixed typo", 1_700_000_003_000)),
        };
        let c = content(ALICE_ACI, em);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [
            SignalEvent::EditReceived {
                conv_id,
                target_timestamp,
                new_body,
                new_timestamp,
                is_outgoing,
                ..
            },
        ] = &events[..]
        else {
            panic!("expected EditReceived");
        };
        assert_eq!(conv_id, ALICE_E164);
        assert_eq!(*target_timestamp, 1_700_000_000_000);
        assert_eq!(new_body, "fixed typo");
        assert_eq!(*new_timestamp, 1_700_000_003_000);
        assert!(!is_outgoing);
    }

    #[test]
    fn edit_maps_mentions_and_styles_of_the_new_body() {
        // #868: the edit's DataMessage body ranges ride along, mentions in
        // either ACI form (string or binary) resolved via service_id_from.
        let mut dm = text_data_message("*b* \u{fffc} \u{fffc}", 1_700_000_003_000);
        dm.body_ranges = vec![
            proto::BodyRange {
                start: Some(0),
                length: Some(3),
                associated_value: Some(proto::body_range::AssociatedValue::Style(
                    proto::body_range::Style::Bold as i32,
                )),
            },
            proto::BodyRange {
                start: Some(4),
                length: Some(1),
                associated_value: Some(proto::body_range::AssociatedValue::MentionAci(
                    OWN_ACI.to_string(),
                )),
            },
            proto::BodyRange {
                start: Some(6),
                length: Some(1),
                associated_value: Some(proto::body_range::AssociatedValue::MentionAciBinary(
                    aci_bytes(ALICE_ACI),
                )),
            },
        ];
        let em = proto::EditMessage {
            target_sent_timestamp: Some(1_700_000_000_000),
            data_message: Some(dm),
        };
        let c = content(ALICE_ACI, em);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [
            SignalEvent::EditReceived {
                mentions,
                text_styles,
                ..
            },
        ] = &events[..]
        else {
            panic!("expected EditReceived, got {events:?}");
        };
        assert_eq!(
            mentions,
            &vec![
                Mention {
                    start: 4,
                    length: 1,
                    uuid: OWN_ACI.to_string(),
                },
                Mention {
                    start: 6,
                    length: 1,
                    uuid: ALICE_ACI.to_string(),
                },
            ]
        );
        assert_eq!(
            text_styles,
            &vec![TextStyle {
                start: 0,
                length: 3,
                style: StyleType::Bold,
            }]
        );
    }

    #[test]
    fn expiration_timer_update_uses_shared_copy() {
        let dm = proto::DataMessage {
            timestamp: Some(1_700_000_004_000),
            flags: Some(proto::data_message::Flags::ExpirationTimerUpdate as u32),
            expire_timer: Some(3600),
            ..Default::default()
        };
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [
            SignalEvent::ExpirationTimerChanged {
                conv_id,
                seconds,
                body,
                timestamp_ms,
                ..
            },
        ] = &events[..]
        else {
            panic!("expected ExpirationTimerChanged");
        };
        assert_eq!(conv_id, ALICE_E164);
        assert_eq!(*seconds, 3600);
        assert_eq!(body, &format_expiration(3600), "same copy as signal-cli");
        assert_eq!(*timestamp_ms, 1_700_000_004_000);
    }

    fn timer_update(seconds: u32, ts: u64) -> proto::DataMessage {
        proto::DataMessage {
            timestamp: Some(ts),
            flags: Some(proto::data_message::Flags::ExpirationTimerUpdate as u32),
            expire_timer: Some(seconds),
            ..Default::default()
        }
    }

    /// (conv_id, is_group, is_outgoing) of the one timer event mapped.
    fn timer_direction(events: &[SignalEvent]) -> (String, bool, bool) {
        let [
            SignalEvent::ExpirationTimerChanged {
                conv_id,
                is_group,
                is_outgoing,
                ..
            },
        ] = events
        else {
            panic!("expected one ExpirationTimerChanged, got {events:?}");
        };
        (conv_id.clone(), *is_group, *is_outgoing)
    }

    /// #892: the handler's request gate needs to know whose timer change
    /// it is. A peer's is incoming, a contact's or a stranger's alike
    /// (the resolver knows no number for a stranger: keyed by ACI).
    #[test]
    fn a_peers_timer_update_is_incoming() {
        let ts = 1_700_000_004_500;
        let c = content(ALICE_ACI, timer_update(3600, ts));
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        assert_eq!(
            timer_direction(&events),
            (ALICE_E164.to_string(), false, false)
        );

        let c = content(ALICE_ACI, timer_update(3600, ts));
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::default(),
        );
        assert_eq!(
            timer_direction(&events),
            (ALICE_ACI.to_string(), false, false),
            "a nameless stranger"
        );
    }

    /// #892: our own timer change from another device is outgoing, keyed
    /// by the destination.
    #[test]
    fn our_own_timer_sync_is_outgoing() {
        let ts = 1_700_000_004_600;
        let sm = proto::SyncMessage::from(proto::sync_message::Sent {
            destination_service_id: Some(ALICE_ACI.to_string()),
            timestamp: Some(ts),
            message: Some(timer_update(604_800, ts)),
            ..Default::default()
        });
        let c = content(OWN_ACI, sm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        assert_eq!(
            timer_direction(&events),
            (ALICE_E164.to_string(), false, true)
        );
    }

    /// #892: a timer update in a group context says it is a group.
    #[test]
    fn a_group_timer_update_is_a_group_event() {
        let mk = [9u8; 32];
        let mut dm = timer_update(3600, 1_700_000_004_700);
        dm.group_v2 = Some(proto::GroupContextV2 {
            master_key: Some(mk.to_vec()),
            ..Default::default()
        });
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        assert_eq!(
            timer_direction(&events),
            (derive_group_id(&mk).unwrap(), true, false)
        );
    }

    // --- receipts / typing / read sync ---

    #[test]
    fn receipt_types_map_to_receipt_kinds() {
        for (proto_type, kind) in [
            (
                proto::receipt_message::Type::Delivery,
                ReceiptKind::Delivery,
            ),
            (proto::receipt_message::Type::Read, ReceiptKind::Read),
            (proto::receipt_message::Type::Viewed, ReceiptKind::Viewed),
        ] {
            let rm = proto::ReceiptMessage {
                r#type: Some(proto_type as i32),
                timestamp: vec![1_700_000_000_000, 1_700_000_001_000],
            };
            let c = content(ALICE_ACI, rm);
            let events = map_received(
                &Received::Content(Box::new(c)),
                OWN_ACI,
                &FakeResolver::with_alice(),
            );
            let [
                SignalEvent::ReceiptReceived {
                    sender,
                    receipt_type,
                    timestamps,
                },
            ] = &events[..]
            else {
                panic!("expected ReceiptReceived");
            };
            assert_eq!(sender, ALICE_E164);
            assert_eq!(*receipt_type, kind);
            assert_eq!(timestamps, &[1_700_000_000_000, 1_700_000_001_000]);
        }
    }

    #[test]
    fn typing_start_stop_and_group_context() {
        let tm = proto::TypingMessage {
            timestamp: Some(1_700_000_000_000),
            action: Some(proto::typing_message::Action::Started as i32),
            group_id: Some(vec![5u8; 32]),
        };
        let c = content(ALICE_ACI, tm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [
            SignalEvent::TypingIndicator {
                sender,
                is_typing,
                group_id,
                ..
            },
        ] = &events[..]
        else {
            panic!("expected TypingIndicator");
        };
        assert_eq!(sender, ALICE_E164);
        assert!(is_typing);
        assert_eq!(group_id.as_deref(), Some(BASE64.encode([5u8; 32]).as_str()));
    }

    // --- sync messages (own devices) ---

    #[test]
    fn sync_sent_maps_to_outgoing_with_destination() {
        let sm = proto::SyncMessage::from(proto::sync_message::Sent {
            destination_service_id: Some(ALICE_ACI.to_string()),
            timestamp: Some(1_700_000_005_000),
            message: Some(text_data_message("from my phone", 1_700_000_005_000)),
            ..Default::default()
        });
        let c = content(OWN_ACI, sm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::MessageReceived(m)] = &events[..] else {
            panic!("expected MessageReceived for sync echo");
        };
        assert!(m.is_outgoing);
        assert_eq!(m.destination.as_deref(), Some(ALICE_E164));
        assert_eq!(m.body.as_deref(), Some("from my phone"));
    }

    #[test]
    fn note_to_self_sync_keys_by_own_identity() {
        // Note to Self: destination == own account (spike finding: arrives
        // as SyncMessage{sent}, signal-cli's syncMessage.sentMessage shape).
        let sm = proto::SyncMessage::from(proto::sync_message::Sent {
            destination_service_id: Some(OWN_ACI.to_string()),
            timestamp: Some(1_700_000_006_000),
            message: Some(text_data_message("note to self", 1_700_000_006_000)),
            ..Default::default()
        });
        let c = content(OWN_ACI, sm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::default(),
        );
        let [SignalEvent::MessageReceived(m)] = &events[..] else {
            panic!("expected MessageReceived");
        };
        assert!(m.is_outgoing);
        assert_eq!(m.destination.as_deref(), Some(OWN_ACI));
    }

    #[test]
    fn sync_sent_group_message_keys_by_group_id() {
        // The sync echo of an own group send (replayed on reconnect) must
        // land in the group conversation, not a 1:1 keyed by destination.
        let mk = [4u8; 32];
        let mut dm = text_data_message("me, from my phone, to the group", 1_700_000_006_000);
        dm.group_v2 = Some(proto::GroupContextV2 {
            master_key: Some(mk.to_vec()),
            ..Default::default()
        });
        let sm = proto::SyncMessage::from(proto::sync_message::Sent {
            timestamp: Some(1_700_000_006_000),
            message: Some(dm),
            ..Default::default()
        });
        let c = content(OWN_ACI, sm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::MessageReceived(m)] = &events[..] else {
            panic!("expected MessageReceived for group sync echo");
        };
        assert!(m.is_outgoing);
        assert_eq!(m.group_id.as_deref(), derive_group_id(&mk).as_deref());
    }

    #[test]
    fn read_sync_collects_sender_timestamp_pairs() {
        let sm = proto::SyncMessage {
            read: vec![
                proto::sync_message::Read {
                    sender_aci: Some(ALICE_ACI.to_string()),
                    timestamp: Some(1_700_000_000_000),
                    ..Default::default()
                },
                proto::sync_message::Read {
                    sender_aci: Some(ALICE_ACI.to_string()),
                    timestamp: Some(1_700_000_001_000),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let c = content(OWN_ACI, sm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::ReadSyncReceived { read_messages }] = &events[..] else {
            panic!("expected ReadSyncReceived");
        };
        assert_eq!(
            read_messages,
            &[
                (ALICE_E164.to_string(), 1_700_000_000_000),
                (ALICE_E164.to_string(), 1_700_000_001_000)
            ]
        );
    }

    // --- binary service-id fields (#858) ---
    //
    // Current Signal clients fill only the `*_binary` forms and leave the
    // legacy strings unset. These payloads mirror that shape.

    const PNI_UUID: &str = "11112222-3333-4444-5555-666677778888";

    /// The 16-byte binary form of an ACI.
    fn aci_bytes(aci: &str) -> Vec<u8> {
        aci.parse::<uuid::Uuid>().unwrap().as_bytes().to_vec()
    }

    /// The binary form of a PNI: kind prefix 0x01, then the 16-byte uuid.
    fn pni_bytes(uuid: &str) -> Vec<u8> {
        let mut bytes = vec![0x01];
        bytes.extend_from_slice(uuid.parse::<uuid::Uuid>().unwrap().as_bytes());
        bytes
    }

    fn only_message(events: &[SignalEvent]) -> &SignalMessage {
        let [SignalEvent::MessageReceived(m)] = events else {
            panic!("expected one MessageReceived, got {events:?}");
        };
        m
    }

    fn binary_sync_sent(destination: Vec<u8>, dm: proto::DataMessage) -> proto::SyncMessage {
        proto::SyncMessage::from(proto::sync_message::Sent {
            destination_service_id_binary: Some(destination),
            timestamp: dm.timestamp,
            message: Some(dm),
            ..Default::default()
        })
    }

    #[test]
    fn service_id_from_aci_binary_gives_the_string_form() {
        assert_eq!(
            service_id_from(Some(&aci_bytes(ALICE_ACI)), None).as_deref(),
            Some(ALICE_ACI)
        );
    }

    #[test]
    fn service_id_from_pni_binary_matches_the_string_path() {
        let string_form = format!("PNI:{PNI_UUID}");
        let from_string = service_id_from(None, Some(&string_form));
        let from_binary = service_id_from(Some(&pni_bytes(PNI_UUID)), None);
        assert_eq!(from_binary, from_string);
        assert_eq!(from_binary.as_deref(), Some(string_form.as_str()));
    }

    #[test]
    fn service_id_from_prefers_binary_over_string() {
        assert_eq!(
            service_id_from(Some(&aci_bytes(ALICE_ACI)), Some(OWN_ACI)).as_deref(),
            Some(ALICE_ACI)
        );
    }

    #[test]
    fn service_id_from_malformed_binary_falls_back_to_string() {
        for bad in [&[][..], &[1, 2, 3][..], &[0xffu8; 17][..], &[0u8; 18][..]] {
            assert_eq!(
                service_id_from(Some(bad), Some(ALICE_ACI)).as_deref(),
                Some(ALICE_ACI),
                "bytes {bad:?}"
            );
            assert_eq!(service_id_from(Some(bad), None), None, "bytes {bad:?}");
        }
    }

    #[test]
    fn service_id_from_neither_form_is_none() {
        assert_eq!(service_id_from(None, None), None);
        assert_eq!(
            service_id_from(None, Some("")),
            None,
            "empty string is unset"
        );
    }

    #[test]
    fn binary_only_note_to_self_sync_keys_by_own_identity() {
        let sm = binary_sync_sent(
            aci_bytes(OWN_ACI),
            text_data_message("note to self", 1_700_000_006_000),
        );
        let c = content(OWN_ACI, sm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::default(),
        );
        let m = only_message(&events);
        assert!(m.is_outgoing);
        assert_eq!(m.destination.as_deref(), Some(OWN_ACI));
    }

    #[test]
    fn binary_only_sync_sent_to_peer_resolves_destination() {
        let sm = binary_sync_sent(
            aci_bytes(ALICE_ACI),
            text_data_message("from my phone", 1_700_000_005_000),
        );
        let c = content(OWN_ACI, sm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let m = only_message(&events);
        assert!(m.is_outgoing);
        assert_eq!(m.destination.as_deref(), Some(ALICE_E164));
    }

    #[test]
    fn binary_only_edit_sync_keys_by_destination() {
        let sm = proto::SyncMessage::from(proto::sync_message::Sent {
            destination_service_id_binary: Some(aci_bytes(ALICE_ACI)),
            timestamp: Some(1_700_000_007_000),
            edit_message: Some(proto::EditMessage {
                target_sent_timestamp: Some(1_700_000_005_000),
                data_message: Some(text_data_message("edited", 1_700_000_007_000)),
            }),
            ..Default::default()
        });
        let c = content(OWN_ACI, sm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [
            SignalEvent::EditReceived {
                conv_id,
                is_outgoing,
                ..
            },
        ] = &events[..]
        else {
            panic!("expected EditReceived, got {events:?}");
        };
        assert_eq!(conv_id, ALICE_E164);
        assert!(is_outgoing);
    }

    #[test]
    fn binary_only_quote_author_resolves_to_peer_key() {
        let mut dm = text_data_message("replying", 1_700_000_000_000);
        dm.quote = Some(proto::data_message::Quote {
            id: Some(1_699_999_999_000),
            author_aci_binary: Some(aci_bytes(ALICE_ACI)),
            text: Some("original".to_string()),
            ..Default::default()
        });
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        assert_eq!(
            only_message(&events).quote,
            Some((
                1_699_999_999_000,
                ALICE_E164.to_string(),
                "original".to_string()
            ))
        );
    }

    #[test]
    fn binary_only_reaction_target_author_resolves() {
        let dm = proto::DataMessage {
            timestamp: Some(1_700_000_001_000),
            reaction: Some(proto::data_message::Reaction {
                emoji: Some("👍".to_string()),
                remove: Some(false),
                target_author_aci_binary: Some(aci_bytes(ALICE_ACI)),
                target_sent_timestamp: Some(1_700_000_000_000),
                ..Default::default()
            }),
            ..Default::default()
        };
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::ReactionReceived { target_author, .. }] = &events[..] else {
            panic!("expected ReactionReceived, got {events:?}");
        };
        assert_eq!(target_author, ALICE_E164);
    }

    #[test]
    fn binary_only_mention_maps_to_aci_string() {
        let mut dm = text_data_message("hey \u{fffc}", 1_700_000_000_000);
        dm.body_ranges = vec![proto::BodyRange {
            start: Some(4),
            length: Some(1),
            associated_value: Some(proto::body_range::AssociatedValue::MentionAciBinary(
                aci_bytes(OWN_ACI),
            )),
        }];
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let m = only_message(&events);
        assert_eq!(m.mentions.len(), 1);
        assert_eq!(m.mentions[0].uuid, OWN_ACI);
        assert_eq!(m.mentions[0].start, 4);
        assert_eq!(m.mentions[0].length, 1);
    }

    #[test]
    fn malformed_binary_mention_is_dropped_but_text_kept() {
        let mut dm = text_data_message("hey \u{fffc}", 1_700_000_000_000);
        dm.body_ranges = vec![proto::BodyRange {
            start: Some(4),
            length: Some(1),
            associated_value: Some(proto::body_range::AssociatedValue::MentionAciBinary(vec![
                1, 2, 3,
            ])),
        }];
        let c = content(ALICE_ACI, dm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let m = only_message(&events);
        assert!(m.mentions.is_empty());
        assert_eq!(m.body.as_deref(), Some("hey \u{fffc}"));
    }

    #[test]
    fn binary_only_read_sync_resolves_sender() {
        let sm = proto::SyncMessage {
            read: vec![proto::sync_message::Read {
                sender_aci_binary: Some(aci_bytes(ALICE_ACI)),
                timestamp: Some(1_700_000_000_000),
                ..Default::default()
            }],
            ..Default::default()
        };
        let c = content(OWN_ACI, sm);
        let events = map_received(
            &Received::Content(Box::new(c)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        );
        let [SignalEvent::ReadSyncReceived { read_messages }] = &events[..] else {
            panic!("expected ReadSyncReceived, got {events:?}");
        };
        assert_eq!(
            read_messages,
            &[(ALICE_E164.to_string(), 1_700_000_000_000)]
        );
    }

    // --- #860: SyncMessage.deleteForMe ---

    use proto::addressable_message::Author;
    use proto::conversation_identifier::Identifier;
    use proto::sync_message::DeleteForMe;
    use proto::sync_message::delete_for_me::{
        AttachmentDelete, ConversationDelete, LocalOnlyConversationDelete, MessageDeletes,
    };

    fn addressable(author: Option<Author>, ts: Option<u64>) -> proto::AddressableMessage {
        proto::AddressableMessage {
            author,
            sent_timestamp: ts,
        }
    }

    fn thread(identifier: Identifier) -> Option<proto::ConversationIdentifier> {
        Some(proto::ConversationIdentifier {
            identifier: Some(identifier),
        })
    }

    fn map_delete_for_me(delete: DeleteForMe, resolver: &FakeResolver) -> Vec<SignalEvent> {
        let sm = proto::SyncMessage::from(delete);
        map_received(
            &Received::Content(Box::new(content(OWN_ACI, sm))),
            OWN_ACI,
            resolver,
        )
    }

    fn deleted(conv_id: &str, author: &str, ts: i64) -> (String, String, i64) {
        (conv_id.to_string(), author.to_string(), ts)
    }

    fn deletes_of(events: &[SignalEvent]) -> Vec<(String, String, i64)> {
        events
            .iter()
            .map(|e| match e {
                SignalEvent::DeleteForMeReceived {
                    conv_id,
                    target_author,
                    target_timestamp,
                } => deleted(conv_id, target_author, *target_timestamp),
                other => panic!("expected DeleteForMeReceived, got {other:?}"),
            })
            .collect()
    }

    /// A phone's binary-only 1:1 delete: thread and author by binary ACI,
    /// both keyed like the conversation (E.164 when known). One event per
    /// message, own messages included.
    #[test]
    fn delete_for_me_maps_each_message_by_conversation_author_and_timestamp() {
        let delete = DeleteForMe {
            message_deletes: vec![MessageDeletes {
                conversation: thread(Identifier::ThreadServiceIdBinary(aci_bytes(ALICE_ACI))),
                messages: vec![
                    addressable(
                        Some(Author::AuthorServiceIdBinary(aci_bytes(ALICE_ACI))),
                        Some(1_700_000_000_001),
                    ),
                    addressable(
                        Some(Author::AuthorServiceIdBinary(aci_bytes(OWN_ACI))),
                        Some(1_700_000_000_002),
                    ),
                ],
            }],
            ..Default::default()
        };
        let events = map_delete_for_me(delete, &FakeResolver::with_alice());
        assert_eq!(
            deletes_of(&events),
            vec![
                deleted(ALICE_E164, ALICE_E164, 1_700_000_000_001),
                // The supervisor's resolver maps the own ACI to the own
                // number (seed_own_identity); this fake does not.
                deleted(ALICE_E164, OWN_ACI, 1_700_000_000_002),
            ]
        );
    }

    #[test]
    fn delete_for_me_in_a_group_keys_by_the_group_id() {
        let identifier = vec![7u8; 32];
        let delete = DeleteForMe {
            message_deletes: vec![MessageDeletes {
                conversation: thread(Identifier::ThreadGroupId(identifier.clone())),
                messages: vec![addressable(
                    Some(Author::AuthorServiceId(ALICE_ACI.to_string())),
                    Some(1_700_000_000_003),
                )],
            }],
            ..Default::default()
        };
        let events = map_delete_for_me(delete, &FakeResolver::with_alice());
        assert_eq!(
            deletes_of(&events),
            vec![deleted(
                &BASE64.encode(&identifier),
                ALICE_E164,
                1_700_000_000_003
            )]
        );
    }

    /// Legacy string forms (service id or E.164) name the same keys.
    #[test]
    fn delete_for_me_reads_string_and_e164_forms() {
        let delete = DeleteForMe {
            message_deletes: vec![
                MessageDeletes {
                    conversation: thread(Identifier::ThreadServiceId(ALICE_ACI.to_string())),
                    messages: vec![addressable(
                        Some(Author::AuthorServiceId(ALICE_ACI.to_string())),
                        Some(1),
                    )],
                },
                MessageDeletes {
                    conversation: thread(Identifier::ThreadE164(ALICE_E164.to_string())),
                    messages: vec![addressable(
                        Some(Author::AuthorE164(ALICE_E164.to_string())),
                        Some(2),
                    )],
                },
            ],
            ..Default::default()
        };
        let events = map_delete_for_me(delete, &FakeResolver::with_alice());
        assert_eq!(
            deletes_of(&events),
            vec![
                deleted(ALICE_E164, ALICE_E164, 1),
                deleted(ALICE_E164, ALICE_E164, 2),
            ]
        );
    }

    /// Anything not fully addressed is dropped: no author, no timestamp, a
    /// zero timestamp, no conversation, an unparseable binary id, a group
    /// id that is not 32 bytes. Only the complete entry survives.
    #[test]
    fn delete_for_me_drops_entries_it_cannot_address_exactly() {
        let good = addressable(
            Some(Author::AuthorServiceIdBinary(aci_bytes(ALICE_ACI))),
            Some(1_700_000_000_004),
        );
        let delete = DeleteForMe {
            message_deletes: vec![
                MessageDeletes {
                    conversation: thread(Identifier::ThreadServiceIdBinary(aci_bytes(ALICE_ACI))),
                    messages: vec![
                        addressable(None, Some(1_700_000_000_005)),
                        addressable(
                            Some(Author::AuthorServiceIdBinary(aci_bytes(ALICE_ACI))),
                            None,
                        ),
                        addressable(
                            Some(Author::AuthorServiceIdBinary(aci_bytes(ALICE_ACI))),
                            Some(0),
                        ),
                        addressable(
                            Some(Author::AuthorServiceIdBinary(vec![1, 2, 3])),
                            Some(1_700_000_000_006),
                        ),
                        addressable(Some(Author::AuthorE164(String::new())), Some(7)),
                        good,
                    ],
                },
                MessageDeletes {
                    conversation: None,
                    messages: vec![addressable(
                        Some(Author::AuthorServiceId(ALICE_ACI.to_string())),
                        Some(8),
                    )],
                },
                MessageDeletes {
                    conversation: thread(Identifier::ThreadServiceIdBinary(vec![9; 5])),
                    messages: vec![addressable(
                        Some(Author::AuthorServiceId(ALICE_ACI.to_string())),
                        Some(9),
                    )],
                },
                MessageDeletes {
                    conversation: thread(Identifier::ThreadGroupId(vec![1; 16])),
                    messages: vec![addressable(
                        Some(Author::AuthorServiceId(ALICE_ACI.to_string())),
                        Some(10),
                    )],
                },
            ],
            ..Default::default()
        };
        let events = map_delete_for_me(delete, &FakeResolver::with_alice());
        assert_eq!(
            deletes_of(&events),
            vec![deleted(ALICE_E164, ALICE_E164, 1_700_000_000_004)]
        );
    }

    /// Attachment deletes are not mapped: they must never turn into message
    /// or chat deletes.
    #[test]
    fn attachment_deletes_map_to_nothing() {
        let delete = DeleteForMe {
            attachment_deletes: vec![AttachmentDelete {
                conversation: thread(Identifier::ThreadServiceIdBinary(aci_bytes(ALICE_ACI))),
                target_message: Some(by_binary(ALICE_ACI, 1_700_000_000_007)),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(map_delete_for_me(delete, &FakeResolver::with_alice()).is_empty());
    }

    fn by_binary(author: &str, ts: u64) -> proto::AddressableMessage {
        addressable(
            Some(Author::AuthorServiceIdBinary(aci_bytes(author))),
            Some(ts),
        )
    }

    fn chat_deletes(deletes: Vec<ConversationDelete>) -> Vec<SignalEvent> {
        let delete = DeleteForMe {
            conversation_deletes: deletes,
            ..Default::default()
        };
        map_delete_for_me(delete, &FakeResolver::with_alice())
    }

    const BOB_ACI: &str = "bbbbbbbb-8600-4000-8000-000000000002";

    /// `(chat, recent, recent_lasting, is_full_delete)`.
    type ChatDelete = (String, Vec<(String, i64)>, Vec<(String, i64)>, bool);

    fn chat_deletes_of(events: Vec<SignalEvent>) -> Vec<ChatDelete> {
        let parts = events.into_iter().map(|event| match event {
            SignalEvent::ChatDeleteForMeReceived {
                conv_id,
                recent,
                recent_lasting,
                is_full_delete,
            } => (conv_id, recent, recent_lasting, is_full_delete),
            other => panic!("expected ChatDeleteForMeReceived, got {other:?}"),
        });
        parts.collect()
    }

    /// A phone's binary-only chat deletes, a 1:1 and a group.
    #[test]
    fn chat_deletes_map_with_their_newest_messages() {
        let group = [7u8; 32];
        let events = chat_deletes(vec![
            ConversationDelete {
                conversation: thread(Identifier::ThreadServiceIdBinary(aci_bytes(ALICE_ACI))),
                most_recent_messages: vec![by_binary(ALICE_ACI, 20), by_binary(OWN_ACI, 10)],
                is_full_delete: Some(true),
                most_recent_non_expiring_messages: vec![by_binary(ALICE_ACI, 5)],
            },
            ConversationDelete {
                conversation: thread(Identifier::ThreadGroupId(group.to_vec())),
                most_recent_messages: vec![by_binary(BOB_ACI, 30)],
                is_full_delete: None,
                most_recent_non_expiring_messages: vec![],
            },
        ]);
        let alice = |ts| (ALICE_E164.to_string(), ts);
        assert_eq!(
            chat_deletes_of(events),
            [
                (
                    ALICE_E164.to_string(),
                    vec![alice(20), (OWN_ACI.to_string(), 10)],
                    vec![alice(5)],
                    true
                ),
                (
                    BASE64.encode(group),
                    vec![(BOB_ACI.to_string(), 30)],
                    vec![],
                    false
                ),
            ]
        );
    }

    #[test]
    fn chat_deletes_read_string_and_e164_forms() {
        let events = chat_deletes(vec![ConversationDelete {
            conversation: thread(Identifier::ThreadServiceId(ALICE_ACI.to_string())),
            most_recent_messages: vec![
                addressable(
                    Some(Author::AuthorServiceId(ALICE_ACI.to_string())),
                    Some(2),
                ),
                addressable(Some(Author::AuthorE164(ALICE_E164.to_string())), Some(1)),
            ],
            is_full_delete: Some(false),
            most_recent_non_expiring_messages: vec![],
        }]);
        let recent = vec![(ALICE_E164.to_string(), 2), (ALICE_E164.to_string(), 1)];
        assert_eq!(
            chat_deletes_of(events),
            [(ALICE_E164.to_string(), recent, vec![], false)]
        );
    }

    /// An unusable anchor is left out, which can only delete less. Without
    /// any, or without a chat, there is nothing to go by. It never becomes
    /// the delete of a chat without messages.
    #[test]
    fn chat_deletes_drop_what_they_cannot_address() {
        let alice = || thread(Identifier::ThreadServiceIdBinary(aci_bytes(ALICE_ACI)));
        let author = || Some(Author::AuthorServiceIdBinary(aci_bytes(ALICE_ACI)));
        let bad = || {
            vec![
                addressable(None, Some(9)),
                addressable(author(), None),
                addressable(author(), Some(0)),
                addressable(author(), Some(u64::MAX)),
                addressable(Some(Author::AuthorServiceIdBinary(vec![1, 2])), Some(9)),
                addressable(Some(Author::AuthorE164(String::new())), Some(9)),
            ]
        };
        let delete = |conversation, recent, lasting| ConversationDelete {
            conversation,
            most_recent_messages: recent,
            is_full_delete: Some(true),
            most_recent_non_expiring_messages: lasting,
        };
        let one = || vec![by_binary(ALICE_ACI, 3)];
        let mut mixed = bad();
        mixed.extend(one());
        let events = chat_deletes(vec![
            delete(None, one(), one()),
            delete(thread(Identifier::ThreadGroupId(vec![1; 16])), one(), one()),
            delete(alice(), bad(), bad()),
            delete(alice(), vec![], vec![]),
            delete(alice(), mixed, bad()),
        ]);
        let recent = vec![(ALICE_E164.to_string(), 3)];
        assert_eq!(
            chat_deletes_of(events),
            [(ALICE_E164.to_string(), recent, vec![], true)]
        );
    }

    #[test]
    fn local_only_chat_deletes_map_to_their_chat() {
        let chats = [
            thread(Identifier::ThreadServiceIdBinary(aci_bytes(ALICE_ACI))),
            None,
            thread(Identifier::ThreadGroupId(vec![7; 32])),
        ];
        let delete = DeleteForMe {
            local_only_conversation_deletes: chats
                .into_iter()
                .map(|conversation| LocalOnlyConversationDelete { conversation })
                .collect(),
            ..Default::default()
        };
        let events = map_delete_for_me(delete, &FakeResolver::with_alice());
        let ids: Vec<_> = events
            .iter()
            .map(|event| match event {
                SignalEvent::LocalChatDeleteForMeReceived { conv_id } => conv_id.clone(),
                other => panic!("expected LocalChatDeleteForMeReceived, got {other:?}"),
            })
            .collect();
        assert_eq!(ids, [ALICE_E164.to_string(), BASE64.encode([7; 32])]);
    }

    /// Only our own devices can delete a chat here.
    #[test]
    fn chat_deletes_from_another_account_map_to_nothing() {
        let alice = || thread(Identifier::ThreadServiceIdBinary(aci_bytes(ALICE_ACI)));
        let delete = DeleteForMe {
            conversation_deletes: vec![ConversationDelete {
                conversation: alice(),
                most_recent_messages: vec![by_binary(ALICE_ACI, 1)],
                is_full_delete: Some(true),
                most_recent_non_expiring_messages: vec![],
            }],
            local_only_conversation_deletes: vec![LocalOnlyConversationDelete {
                conversation: alice(),
            }],
            ..Default::default()
        };
        let map = |sender: &str| {
            let sync = proto::SyncMessage::from(delete.clone());
            map_received(
                &Received::Content(Box::new(content(sender, sync))),
                OWN_ACI,
                &FakeResolver::with_alice(),
            )
        };
        assert_eq!(map(OWN_ACI).len(), 2);
        assert!(map(ALICE_ACI).is_empty());
    }

    /// From the wire to the DB: the phone deletes a chat with one of ours in
    /// it, and what came in after that stays.
    #[test]
    fn a_chat_deleted_on_the_phone_goes_through_the_app() {
        const OWN_E164: &str = "+15555550199";
        let mut resolver = FakeResolver::with_alice();
        let numbers = &mut resolver.numbers;
        numbers.insert(OWN_ACI.to_string(), OWN_E164.to_string());
        let dir = crate::test_support::test_tempdir();
        let open = || {
            let db = crate::db::Database::open(&dir.join("siggy.db")).unwrap();
            let config = dir.join("config.toml");
            let mut app = crate::app::App::new(OWN_E164.into(), db, &config);
            app.load_from_db().unwrap();
            app
        };
        let mut app = open();
        let feed = |app: &mut crate::app::App, sender: &str, body: ContentBody| {
            let received = Received::Content(Box::new(content(sender, body)));
            for event in map_received(&received, OWN_ACI, &resolver) {
                app.handle_signal_event(event);
            }
        };
        let phone_deletes = |ts: u64| {
            let delete = DeleteForMe {
                conversation_deletes: vec![ConversationDelete {
                    conversation: thread(Identifier::ThreadServiceIdBinary(aci_bytes(ALICE_ACI))),
                    most_recent_messages: vec![by_binary(OWN_ACI, ts), by_binary(ALICE_ACI, ts)],
                    is_full_delete: Some(true),
                    most_recent_non_expiring_messages: vec![],
                }],
                ..Default::default()
            };
            ContentBody::SynchronizeMessage(proto::SyncMessage::from(delete))
        };
        const T: u64 = 1_700_000_000_000;
        feed(&mut app, ALICE_ACI, text_data_message("hi", T).into());
        let ours = binary_sync_sent(aci_bytes(ALICE_ACI), text_data_message("hello", T + 1));
        feed(&mut app, OWN_ACI, ours.into());
        feed(
            &mut app,
            ALICE_ACI,
            text_data_message("newer", T + 2).into(),
        );

        feed(&mut app, OWN_ACI, phone_deletes(T + 1));
        for app in [&app, &open()] {
            let messages = &app.store.conversations[ALICE_E164].messages;
            let bodies: Vec<_> = messages.iter().map(|m| m.body.as_str()).collect();
            assert_eq!(bodies, ["newer"]);
        }

        feed(&mut app, OWN_ACI, phone_deletes(T + 2));
        for app in [&app, &open()] {
            assert!(app.store.conversations.is_empty());
        }
    }

    // --- people known only by their phone number's id (PNI, #1060) ---

    const NEW_E164: &str = "+12025550142";

    /// Our phone's transcript to a PNI, with the number if it sent one.
    fn sent_to_pni(number: Option<&str>, binary: bool) -> proto::sync_message::Sent {
        proto::sync_message::Sent {
            destination_service_id_binary: binary.then(|| pni_bytes(PNI_UUID)),
            destination_service_id: (!binary).then(|| format!("PNI:{PNI_UUID}")),
            destination_e164: number.map(str::to_string),
            timestamp: Some(1_700_000_009_000),
            ..Default::default()
        }
    }

    fn map_sent(sent: proto::sync_message::Sent, resolver: &FakeResolver) -> Vec<SignalEvent> {
        let item = content(OWN_ACI, proto::SyncMessage::from(sent));
        map_received(&Received::Content(Box::new(item)), OWN_ACI, resolver)
    }

    /// What can be sent to one person, and whether it is a message of its own.
    fn sent_kinds() -> Vec<(&'static str, bool, proto::DataMessage)> {
        use proto::data_message as dm;
        const TEXT: &str = "secret plan";
        let message = || proto::DataMessage {
            timestamp: Some(1_700_000_009_000),
            ..Default::default()
        };
        let target = Some(1_700_000_000_012);
        let author = || Some(aci_bytes(OWN_ACI));

        let mut text = message();
        text.body = Some(TEXT.into());
        let mut attachment = message();
        attachment.attachments = vec![Default::default()];
        let mut sticker = message();
        sticker.sticker = Some(Default::default());
        let mut view_once = attachment.clone();
        view_once.is_view_once = Some(true);
        let mut contact = message();
        contact.contact = vec![dm::Contact {
            organization: Some(TEXT.into()),
            ..Default::default()
        }];
        let mut payment = message();
        payment.payment = Some(dm::Payment {
            item: Some(dm::payment::Item::Notification(Default::default())),
        });
        let mut poll = message();
        poll.poll_create = Some(dm::PollCreate {
            question: Some(TEXT.into()),
            ..Default::default()
        });
        let mut vote = message();
        vote.poll_vote = Some(dm::PollVote {
            target_author_aci_binary: author(),
            target_sent_timestamp: target,
            ..Default::default()
        });
        let mut poll_end = message();
        poll_end.poll_terminate = Some(dm::PollTerminate {
            target_sent_timestamp: target,
        });
        let mut pin = message();
        pin.pin_message = Some(dm::PinMessage {
            target_author_aci_binary: author(),
            target_sent_timestamp: target,
            pin_duration: None,
        });
        let mut unpin = message();
        unpin.unpin_message = Some(dm::UnpinMessage {
            target_author_aci_binary: author(),
            target_sent_timestamp: target,
        });
        let mut reaction = message();
        reaction.reaction = Some(dm::Reaction {
            emoji: Some("\u{1F419}".into()),
            target_author_aci_binary: author(),
            target_sent_timestamp: target,
            ..Default::default()
        });
        let mut delete = message();
        delete.delete = Some(dm::Delete {
            target_sent_timestamp: target,
        });
        let mut timer = message();
        timer.flags = Some(dm::Flags::ExpirationTimerUpdate as u32);
        timer.expire_timer = Some(3600);
        vec![
            ("text", true, text),
            ("attachment", true, attachment),
            ("sticker", true, sticker),
            ("view once", true, view_once),
            ("contact", true, contact),
            ("payment", true, payment),
            ("poll", true, poll),
            ("poll vote", false, vote),
            ("poll end", false, poll_end),
            ("pin", false, pin),
            ("unpin", false, unpin),
            ("reaction", false, reaction),
            ("delete", false, delete),
            ("timer", false, timer),
        ]
    }

    fn sent_edit(mut sent: proto::sync_message::Sent) -> proto::sync_message::Sent {
        sent.edit_message = Some(proto::EditMessage {
            target_sent_timestamp: Some(1_700_000_000_012),
            data_message: Some(text_data_message("secret plan", 1_700_000_009_000)),
        });
        sent
    }

    /// The chat an event belongs to.
    fn chat_of(event: &SignalEvent) -> &str {
        match event {
            SignalEvent::MessageReceived(message) | SignalEvent::PollCreated { message, .. } => {
                message.destination.as_deref().expect("a 1:1 transcript")
            }
            SignalEvent::PollVoteReceived { conv_id, .. }
            | SignalEvent::PollTerminated { conv_id, .. }
            | SignalEvent::PinReceived { conv_id, .. }
            | SignalEvent::UnpinReceived { conv_id, .. }
            | SignalEvent::ReactionReceived { conv_id, .. }
            | SignalEvent::RemoteDeleteReceived { conv_id, .. }
            | SignalEvent::ExpirationTimerChanged { conv_id, .. }
            | SignalEvent::EditReceived { conv_id, .. }
            | SignalEvent::ChatDeleteForMeReceived { conv_id, .. } => conv_id,
            other => panic!("no chat: {other:?}"),
        }
    }

    #[test]
    fn what_is_sent_to_a_pni_goes_to_the_chat_of_its_number() {
        let resolver = FakeResolver::default();
        for binary in [true, false] {
            for (kind, _, message) in sent_kinds() {
                let mut sent = sent_to_pni(Some(NEW_E164), binary);
                sent.message = Some(message);
                let events = map_sent(sent, &resolver);
                let [event] = &events[..] else {
                    panic!("{kind}: {events:?}");
                };
                assert_eq!(chat_of(event), NEW_E164, "{kind}");
            }
            let events = map_sent(sent_edit(sent_to_pni(Some(NEW_E164), binary)), &resolver);
            assert_eq!(chat_of(&events[0]), NEW_E164, "edit");
        }
    }

    /// Nothing can be sent to a bare PNI, so it gets no chat. Only a missing
    /// message is announced: the rest is about messages that aren't here.
    #[test]
    fn a_pni_without_a_number_opens_no_chat_and_says_so() {
        let resolver = FakeResolver::default();
        for number in [None, Some("")] {
            for (kind, is_message, message) in sent_kinds() {
                let mut sent = sent_to_pni(number, true);
                sent.message = Some(message);
                let events = map_sent(sent, &resolver);
                match &events[..] {
                    [SignalEvent::Error(text)] if is_message => assert_eq!(text, NO_NUMBER),
                    [] if !is_message => {}
                    _ => panic!("{kind}: {events:?}"),
                }
            }
            let events = map_sent(sent_edit(sent_to_pni(number, true)), &resolver);
            assert!(events.is_empty(), "edit: {events:?}");
        }
    }

    /// Their own messages are filed under the ACI until the store knows the
    /// number, so ours have to be too.
    #[test]
    fn an_aci_is_not_replaced_by_the_number_the_phone_sent() {
        let sent = proto::sync_message::Sent {
            destination_service_id_binary: Some(aci_bytes(ALICE_ACI)),
            destination_e164: Some(NEW_E164.into()),
            message: Some(text_data_message("hi", 1_700_000_009_000)),
            ..Default::default()
        };
        let events = map_sent(sent, &FakeResolver::default());
        assert_eq!(chat_of(&events[0]), ALICE_ACI);
    }

    /// Such a delete has no number, so nothing says which chat it means.
    #[test]
    fn a_chat_delete_that_names_a_pni_is_dropped() {
        let delete = |identifier| DeleteForMe {
            conversation_deletes: vec![ConversationDelete {
                conversation: thread(identifier),
                most_recent_messages: vec![addressable(
                    Some(Author::AuthorServiceIdBinary(aci_bytes(OWN_ACI))),
                    Some(1_700_000_000_012),
                )],
                ..Default::default()
            }],
            ..Default::default()
        };
        for identifier in [
            Identifier::ThreadServiceIdBinary(pni_bytes(PNI_UUID)),
            Identifier::ThreadServiceId(format!("PNI:{PNI_UUID}")),
        ] {
            let events = map_delete_for_me(delete(identifier), &FakeResolver::default());
            assert!(events.is_empty(), "{events:?}");
        }
        let by_number = delete(Identifier::ThreadE164(NEW_E164.into()));
        let events = map_delete_for_me(by_number, &FakeResolver::default());
        assert_eq!(chat_of(&events[0]), NEW_E164);
    }

    /// An app of our own account over the database in `dir`.
    fn app_in(dir: &std::path::Path) -> crate::app::App {
        let db = crate::db::Database::open(&dir.join("siggy.db")).unwrap();
        let mut app = crate::app::App::new(OWN_E164.into(), db, &dir.join("config.toml"));
        app.load_from_db().unwrap();
        app
    }
    const OWN_E164: &str = "+12025550100";

    /// The answer comes from the ACI, before the contact list has paired it
    /// with the number. After that there is one chat, also after a restart.
    #[test]
    fn a_new_contacts_answer_ends_up_in_the_same_chat() {
        const BOB_ACI: &str = "22223333-4444-5555-6666-777788889999";
        let dir = crate::test_support::test_tempdir();
        let mut app = app_in(&dir);
        let mut resolver = FakeResolver::default();
        let mut sent = sent_to_pni(Some(NEW_E164), true);
        sent.message = Some(text_data_message("hello Bob", 1_700_000_009_000));
        let answer = |body, ts| {
            let item = content(BOB_ACI, text_data_message(body, ts));
            Received::Content(Box::new(item))
        };

        let mut events = map_sent(sent, &resolver);
        let first = answer("who is this?", 1_700_000_010_000);
        events.extend(map_received(&first, OWN_ACI, &resolver));
        for event in events {
            app.handle_signal_event(event);
        }
        let bob = crate::signal::types::Contact {
            number: Some(NEW_E164.into()),
            name: Some("Bob".into()),
            uuid: Some(BOB_ACI.into()),
            username: None,
            expiration_timer: None,
        };
        app.handle_signal_event(SignalEvent::ContactList(vec![bob]));
        resolver.numbers.insert(BOB_ACI.into(), NEW_E164.into());
        let second = answer("ah, you", 1_700_000_011_000);
        for event in map_received(&second, OWN_ACI, &resolver) {
            app.handle_signal_event(event);
        }

        for app in [&app, &app_in(&dir)] {
            let chats: Vec<_> = app.store.conversations.keys().collect();
            assert_eq!(chats, [NEW_E164]);
            let messages = app.store.conversations[NEW_E164].messages.iter();
            let bodies: Vec<_> = messages.map(|m| m.body.as_str()).collect();
            assert_eq!(bodies, ["hello Bob", "who is this?", "ah, you"]);
        }
    }

    // --- transcripts without a destination ---

    /// Android sends a reaction in Note to Self twice, the first time without
    /// a destination.
    #[test]
    fn a_reaction_in_note_to_self_counts_once() {
        let dir = crate::test_support::test_tempdir();
        let mut app = app_in(&dir);
        let mut resolver = FakeResolver::default();
        resolver.numbers.insert(OWN_ACI.into(), OWN_E164.into());
        let note = text_data_message("milk", 1_700_000_000_012);
        let note = content(OWN_ACI, binary_sync_sent(aci_bytes(OWN_ACI), note));
        for event in map_received(&Received::Content(Box::new(note)), OWN_ACI, &resolver) {
            app.handle_signal_event(event);
        }

        let mut kinds = sent_kinds().into_iter();
        let (_, _, reaction) = kinds.find(|(kind, ..)| *kind == "reaction").unwrap();
        let first = proto::sync_message::Sent {
            message: Some(reaction),
            unidentified_status: vec![Default::default()],
            ..Default::default()
        };
        let mut second = first.clone();
        second.destination_service_id_binary = Some(aci_bytes(OWN_ACI));
        let mut events = map_sent(first, &resolver);
        events.extend(map_sent(second, &resolver));
        assert!(
            matches!(&events[..], [SignalEvent::ReactionReceived { .. }]),
            "{events:?}"
        );
        for event in events {
            app.handle_signal_event(event);
        }
        for app in [&app, &app_in(&dir)] {
            assert_eq!(app.store.conversations.len(), 1);
            let note = &app.store.conversations[OWN_E164].messages[0];
            assert_eq!(note.reactions.len(), 1);
        }
    }

    /// Compared whole, so there is no id, number or text in the line.
    #[test]
    fn the_line_about_a_dropped_transcript_says_what_it_was_and_not_whose() {
        for (kind, _, message) in sent_kinds() {
            let sent = proto::sync_message::Sent {
                message: Some(message),
                unidentified_status: vec![Default::default()],
                ..Default::default()
            };
            let expected = format!(
                "{kind}, number: no, service id: no, binary service id: no, \
                 unidentified_status: 1, is_recipient_update: false"
            );
            assert_eq!(about_transcript(&sent), expected);
        }

        let mut full = sent_edit(sent_to_pni(Some(NEW_E164), true));
        full.destination_service_id = Some(format!("PNI:{PNI_UUID}"));
        full.is_recipient_update = Some(true);
        let status = proto::sync_message::sent::UnidentifiedDeliveryStatus {
            destination_service_id: Some(ALICE_ACI.into()),
            ..Default::default()
        };
        full.unidentified_status = vec![status.clone(), status];
        assert_eq!(
            about_transcript(&full),
            "edit, number: yes, service id: yes, binary service id: yes, \
             unidentified_status: 2, is_recipient_update: true"
        );

        // An empty field counts as missing. Bytes that are no id don't.
        let odd = proto::sync_message::Sent {
            destination_e164: Some(String::new()),
            destination_service_id: Some(String::new()),
            destination_service_id_binary: Some(vec![1, 2, 3]),
            message: Some(Default::default()),
            ..Default::default()
        };
        assert_eq!(
            about_transcript(&odd),
            "other, number: no, service id: no, binary service id: yes, \
             unidentified_status: 0, is_recipient_update: false"
        );
    }

    // --- sync messages are only valid from our own account ---

    /// One sync message of each kind the app acts on (or may later), each
    /// of which maps to at least one event when our own account sends it,
    /// except the message request response, which receive does not map yet.
    fn sync_messages_of_each_kind() -> Vec<(&'static str, proto::SyncMessage)> {
        let sent = |dm: proto::DataMessage| {
            proto::SyncMessage::from(proto::sync_message::Sent {
                destination_service_id_binary: Some(aci_bytes(ALICE_ACI)),
                timestamp: dm.timestamp,
                message: Some(dm),
                ..Default::default()
            })
        };
        vec![
            ("sent", sent(text_data_message("hi", 1_700_000_000_020))),
            (
                "sent edit",
                proto::SyncMessage::from(proto::sync_message::Sent {
                    destination_service_id_binary: Some(aci_bytes(ALICE_ACI)),
                    timestamp: Some(1_700_000_000_022),
                    edit_message: Some(proto::EditMessage {
                        target_sent_timestamp: Some(1_700_000_000_020),
                        data_message: Some(text_data_message("hi!", 1_700_000_000_022)),
                    }),
                    ..Default::default()
                }),
            ),
            (
                "read",
                proto::SyncMessage {
                    read: vec![proto::sync_message::Read {
                        sender_aci_binary: Some(aci_bytes(ALICE_ACI)),
                        timestamp: Some(1_700_000_000_021),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ),
            (
                "deleteForMe",
                proto::SyncMessage::from(DeleteForMe {
                    message_deletes: vec![MessageDeletes {
                        conversation: thread(Identifier::ThreadServiceIdBinary(aci_bytes(
                            ALICE_ACI,
                        ))),
                        messages: vec![addressable(
                            Some(Author::AuthorServiceIdBinary(aci_bytes(ALICE_ACI))),
                            Some(1_700_000_000_021),
                        )],
                    }],
                    ..Default::default()
                }),
            ),
            (
                "messageRequestResponse",
                proto::SyncMessage::from(proto::sync_message::MessageRequestResponse {
                    thread_aci_binary: Some(aci_bytes(ALICE_ACI)),
                    r#type: Some(
                        proto::sync_message::message_request_response::Type::Accept as i32,
                    ),
                    ..Default::default()
                }),
            ),
        ]
    }

    fn content_from_service_id(sender: ServiceId, body: impl Into<ContentBody>) -> Content {
        let mut metadata = metadata_from(OWN_ACI);
        metadata.sender = sender;
        Content::from_body(body, metadata)
    }

    /// A sync message from any other account maps to nothing, whatever it
    /// carries: transcripts, read state, deletes, request responses.
    #[test]
    fn sync_messages_from_another_account_map_to_nothing() {
        for (kind, sm) in sync_messages_of_each_kind() {
            let events = map_received(
                &Received::Content(Box::new(content(ALICE_ACI, sm))),
                OWN_ACI,
                &FakeResolver::with_alice(),
            );
            assert!(events.is_empty(), "{kind}: got {events:?}");
        }
    }

    /// "Our own account" is our ACI exactly: a PNI with the same uuid
    /// bytes is not it.
    #[test]
    fn sync_message_from_a_pni_sharing_our_uuid_maps_to_nothing() {
        use presage::libsignal_service::protocol::Pni;
        let pni: ServiceId = Pni::from(OWN_ACI.parse::<uuid::Uuid>().unwrap()).into();
        for (kind, sm) in sync_messages_of_each_kind() {
            let events = map_received(
                &Received::Content(Box::new(content_from_service_id(pni, sm))),
                OWN_ACI,
                &FakeResolver::with_alice(),
            );
            assert!(events.is_empty(), "{kind}: got {events:?}");
        }
    }

    /// The same sync messages from our own account still map.
    #[test]
    fn sync_messages_from_our_own_account_still_map() {
        for (kind, sm) in sync_messages_of_each_kind() {
            let events = map_received(
                &Received::Content(Box::new(content(OWN_ACI, sm))),
                OWN_ACI,
                &FakeResolver::with_alice(),
            );
            match kind {
                "sent" => assert!(
                    matches!(&events[..], [SignalEvent::MessageReceived(m)] if m.is_outgoing),
                    "{kind}: got {events:?}"
                ),
                "sent edit" => assert!(
                    matches!(
                        &events[..],
                        [SignalEvent::EditReceived {
                            is_outgoing: true,
                            ..
                        }]
                    ),
                    "{kind}: got {events:?}"
                ),
                "read" => assert!(
                    matches!(&events[..], [SignalEvent::ReadSyncReceived { .. }]),
                    "{kind}: got {events:?}"
                ),
                "deleteForMe" => assert!(
                    matches!(&events[..], [SignalEvent::DeleteForMeReceived { .. }]),
                    "{kind}: got {events:?}"
                ),
                // Receive does not map message request responses yet.
                "messageRequestResponse" => assert!(events.is_empty(), "{kind}: got {events:?}"),
                other => panic!("unexpected kind {other}"),
            }
        }
    }

    /// End to end through the production event path: the phone's delete
    /// tombstones the message here, and it stays deleted after a restart.
    #[test]
    fn delete_for_me_sync_deletes_the_message_through_the_app() {
        const OWN_E164: &str = "+15550009999";
        let dir = crate::test_support::test_tempdir();
        let db_path = dir.join("siggy.db");
        let config_path = dir.join("config.toml");
        let mut app = crate::app::App::new(
            OWN_E164.into(),
            crate::db::Database::open(&db_path).unwrap(),
            &config_path,
        );
        let incoming = content(ALICE_ACI, text_data_message("bye", 1_700_000_000_012));
        for event in map_received(
            &Received::Content(Box::new(incoming)),
            OWN_ACI,
            &FakeResolver::with_alice(),
        ) {
            app.handle_signal_event(event);
        }

        let delete = DeleteForMe {
            message_deletes: vec![MessageDeletes {
                conversation: thread(Identifier::ThreadServiceIdBinary(aci_bytes(ALICE_ACI))),
                messages: vec![addressable(
                    Some(Author::AuthorServiceIdBinary(aci_bytes(ALICE_ACI))),
                    Some(1_700_000_000_012),
                )],
            }],
            ..Default::default()
        };
        for event in map_delete_for_me(delete, &FakeResolver::with_alice()) {
            app.handle_signal_event(event);
        }

        let fresh = crate::db::Database::open(&db_path).unwrap();
        let rows = fresh.load_messages_page(ALICE_E164, 50, 0).unwrap();
        let row = rows
            .iter()
            .find(|m| m.timestamp_ms == 1_700_000_000_012)
            .expect("row kept as a tombstone");
        assert!(row.is_deleted);
        assert_eq!(row.body, "[deleted]");
    }

    /// End to end, the live #858 failure: a phone's binary-only Note to
    /// Self sync through the mapping and the production event path must
    /// be in the own-number conversation after a restart. The resolver is
    /// seeded the way the supervisor's `seed_own_identity` does it (own
    /// ACI → own number).
    #[test]
    fn binary_only_note_to_self_sync_persists_to_own_conversation() {
        const OWN_E164: &str = "+15550009999";
        const BODY: &str = "note to self from my phone";
        let mut resolver = FakeResolver::default();
        resolver
            .numbers
            .insert(OWN_ACI.to_string(), OWN_E164.to_string());

        let sm = binary_sync_sent(
            aci_bytes(OWN_ACI),
            text_data_message(BODY, 1_700_000_008_000),
        );
        let c = content(OWN_ACI, sm);
        let events = map_received(&Received::Content(Box::new(c)), OWN_ACI, &resolver);
        assert!(!events.is_empty(), "the sync echo must map to an event");

        let dir = crate::test_support::test_tempdir();
        let db_path = dir.join("siggy.db");
        let config_path = dir.join("config.toml");
        let mut app = crate::app::App::new(
            OWN_E164.into(),
            crate::db::Database::open(&db_path).unwrap(),
            &config_path,
        );
        for event in events {
            app.handle_signal_event(event);
        }

        let mut fresh = crate::app::App::new(
            OWN_E164.into(),
            crate::db::Database::open(&db_path).unwrap(),
            &config_path,
        );
        fresh.load_from_db().unwrap();
        let conv = fresh
            .store
            .conversations
            .get(OWN_E164)
            .expect("own-number conversation exists after reload");
        let msg = conv
            .messages
            .iter()
            .find(|m| m.body == BODY)
            .expect("the Note to Self message survives a reload");
        assert_eq!(msg.timestamp_ms, 1_700_000_008_000);
        assert_eq!(msg.sender, "you");
    }
}
