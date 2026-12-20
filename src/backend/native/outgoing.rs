//! Outgoing `DataMessage` construction (#643 U15).
//!
//! Pure: no store, no network. The adapter hands the engine a [`RichBody`]
//! in siggy's own vocabulary (conversation keys, the composer's UTF-16
//! offsets); the engine resolves the keys to ACIs against the store and
//! uploads any preview image, then [`resolve_rich`] and [`data_message`]
//! assemble the wire message. Edits (U15 PR 3) reuse the same builder for
//! `EditMessage.data_message`.
//!
//! Offset semantics match the signal-cli adapter exactly: the composer
//! already substitutes U+FFFC for each mention and measures every range in
//! UTF-16 code units (`handlers::input::prepare_wire_text`), which is also
//! the unit `BodyRange` uses, so offsets pass through unchanged.

use std::path::Path;

use presage::libsignal_service::content::DataMessage;
use presage::libsignal_service::prelude::Uuid;
use presage::libsignal_service::proto;
use presage::libsignal_service::protocol::Aci;

use crate::debug_log;
use crate::signal::types::{LinkPreview, StyleType};

/// A quoted reply target, as the composer names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteRef {
    /// Wire timestamp of the quoted message (its Signal id).
    pub timestamp_ms: i64,
    /// Conversation key of the quoted author: E.164 or ACI uuid.
    pub author: String,
    pub body: String,
}

/// The rich parts of an outgoing message, before identity resolution.
#[derive(Debug, Clone, Default)]
pub struct RichBody {
    /// (UTF-16 offset of the U+FFFC placeholder, conversation key of the
    /// mentioned peer).
    pub mentions: Vec<(usize, String)>,
    /// UTF-16 (start, length, style) ranges.
    pub text_styles: Vec<(usize, usize, StyleType)>,
    pub quote: Option<QuoteRef>,
    /// Sender-generated link preview (#267).
    pub preview: Option<LinkPreview>,
}

impl RichBody {
    /// Gather the `SendRequest` fields. A quote needs all three parts, the
    /// same rule the signal-cli adapter applies.
    pub fn from_request(
        mentions: Vec<(usize, String)>,
        text_styles: Vec<(usize, usize, StyleType)>,
        preview: Option<LinkPreview>,
        quote: (Option<i64>, Option<String>, Option<String>),
    ) -> Self {
        let quote = match quote {
            (Some(timestamp_ms), Some(author), Some(body)) => Some(QuoteRef {
                timestamp_ms,
                author,
                body,
            }),
            _ => None,
        };
        Self {
            mentions,
            text_styles,
            quote,
            preview,
        }
    }

    /// Conversation keys that need an ACI, deduplicated, in first-seen
    /// order: mention targets, then the quote author.
    pub fn identity_keys(&self) -> Vec<&str> {
        let mut keys: Vec<&str> = Vec::new();
        let mentioned = self.mentions.iter().map(|(_, key)| key.as_str());
        let quoted = self.quote.iter().map(|q| q.author.as_str());
        for key in mentioned.chain(quoted) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys
    }

    /// Local file to upload as the preview thumbnail, when there is one.
    pub fn preview_image(&self) -> Option<&Path> {
        self.preview
            .as_ref()
            .and_then(|p| p.image_path.as_deref())
            .filter(|p| !p.is_empty())
            .map(Path::new)
    }
}

/// signal-cli's mention length: one U+FFFC placeholder (`"start:1:uuid"`).
const MENTION_LEN: u32 = 1;

fn wire_style(style: StyleType) -> proto::body_range::Style {
    use proto::body_range::Style;
    match style {
        StyleType::Bold => Style::Bold,
        StyleType::Italic => Style::Italic,
        StyleType::Strikethrough => Style::Strikethrough,
        StyleType::Monospace => Style::Monospace,
        StyleType::Spoiler => Style::Spoiler,
    }
}

/// The ACI string form the receive side reads back (`mention_aci`,
/// `author_aci`): the bare lowercase hyphenated uuid.
fn aci_string(uuid: Uuid) -> String {
    Aci::from(uuid).service_id_string()
}

fn log_unresolved(what: &str, key: &str) {
    debug_log::logf(format_args!(
        "native send: {what} dropped, no ACI for {}",
        debug_log::mask_phone(key)
    ));
}

/// The resolved wire fields a [`RichBody`] contributes to a `DataMessage`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WireRich {
    pub body_ranges: Vec<proto::BodyRange>,
    pub quote: Option<proto::data_message::Quote>,
    pub preview: Vec<proto::Preview>,
}

/// Resolve a [`RichBody`] to wire fields. `aci_for` maps a conversation key
/// to an ACI; a key it cannot map drops only its own mention range or the
/// quote, never the message. `preview_image` is the already-uploaded
/// thumbnail pointer, if any.
pub fn resolve_rich(
    rich: &RichBody,
    aci_for: impl Fn(&str) -> Option<Uuid>,
    preview_image: Option<proto::AttachmentPointer>,
) -> WireRich {
    use proto::body_range::AssociatedValue;

    let mentions = rich.mentions.iter().filter_map(|(start, key)| {
        let Some(aci) = aci_for(key) else {
            log_unresolved("mention", key);
            return None;
        };
        Some(proto::BodyRange {
            start: Some(u32::try_from(*start).ok()?),
            length: Some(MENTION_LEN),
            associated_value: Some(AssociatedValue::MentionAci(aci_string(aci))),
        })
    });
    let styles = rich.text_styles.iter().filter_map(|(start, len, style)| {
        Some(proto::BodyRange {
            start: Some(u32::try_from(*start).ok()?),
            length: Some(u32::try_from(*len).ok()?),
            associated_value: Some(AssociatedValue::Style(wire_style(*style) as i32)),
        })
    });
    let body_ranges = mentions.chain(styles).collect();

    let quote = rich.quote.as_ref().and_then(|q| {
        let Some(aci) = aci_for(&q.author) else {
            log_unresolved("quote", &q.author);
            return None;
        };
        Some(proto::data_message::Quote {
            id: Some(u64::try_from(q.timestamp_ms).ok()?),
            author_aci: Some(aci_string(aci)),
            text: Some(q.body.clone()),
            r#type: Some(proto::data_message::quote::Type::Normal as i32),
            ..Default::default()
        })
    });

    let preview = rich
        .preview
        .iter()
        .map(|p| proto::Preview {
            url: Some(p.url.clone()),
            title: p.title.clone(),
            description: p.description.clone(),
            image: preview_image.clone(),
            date: None,
        })
        .collect();

    WireRich {
        body_ranges,
        quote,
        preview,
    }
}

/// A plain (1:1) outgoing `DataMessage`; group sends add their `group_v2`
/// context on top (`send::group_data_message`).
pub fn data_message(
    body: String,
    timestamp_ms: u64,
    attachments: Vec<proto::AttachmentPointer>,
    rich: WireRich,
) -> DataMessage {
    DataMessage {
        body: Some(body),
        timestamp: Some(timestamp_ms),
        attachments,
        body_ranges: rich.body_ranges,
        quote: rich.quote,
        preview: rich.preview,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::native::receive::{IdentityResolver, map_received};
    use crate::db::Database;
    use crate::signal::types::{SignalEvent, SignalMessage};
    use chrono::DateTime;
    use presage::libsignal_service::content::{Content, ContentBody, Metadata};
    use presage::libsignal_service::protocol::{Aci, ServiceId};
    use presage::model::messages::Received;
    use proto::body_range::{AssociatedValue, Style};

    const ALICE_NUMBER: &str = "+15551234567";
    const ALICE_ACI: &str = "abcdef12-3456-7890-abcd-ef1234567890";
    const BOB_NUMBER: &str = "+15559876543";
    const BOB_ACI: &str = "0f0f0f0f-1111-2222-3333-444444444444";
    const OWN_ACI: &str = "8eb3dbda-7a9d-4344-8167-d037a7e2bbbd";
    const TS: u64 = 1_700_000_000_000;

    /// The store as the engine would see it: Bob's number is known, nobody
    /// else's.
    fn aci_for(key: &str) -> Option<Uuid> {
        match key {
            BOB_NUMBER => Some(BOB_ACI.parse().unwrap()),
            ALICE_NUMBER => Some(ALICE_ACI.parse().unwrap()),
            other => other.parse().ok(),
        }
    }

    fn mention(start: u32, aci: &str) -> proto::BodyRange {
        proto::BodyRange {
            start: Some(start),
            length: Some(1),
            associated_value: Some(AssociatedValue::MentionAci(aci.to_string())),
        }
    }

    fn style(start: u32, length: u32, style: Style) -> proto::BodyRange {
        proto::BodyRange {
            start: Some(start),
            length: Some(length),
            associated_value: Some(AssociatedValue::Style(style as i32)),
        }
    }

    fn utf16_at(body: &str, offset: usize) -> Option<u16> {
        body.encode_utf16().nth(offset)
    }

    // --- RichBody gathering ---

    #[test]
    fn from_request_keeps_every_rich_field() {
        let preview = LinkPreview {
            url: "https://example.com".into(),
            title: Some("Example".into()),
            description: None,
            image_path: None,
            image_created_by_siggy: false,
        };
        let rich = RichBody::from_request(
            vec![(4, BOB_ACI.to_string())],
            vec![(0, 3, StyleType::Bold)],
            Some(preview),
            (Some(42), Some(BOB_NUMBER.into()), Some("orig".into())),
        );
        assert_eq!(rich.mentions, vec![(4, BOB_ACI.to_string())]);
        assert_eq!(rich.text_styles, vec![(0, 3, StyleType::Bold)]);
        assert_eq!(
            rich.preview.map(|p| p.url).as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            rich.quote,
            Some(QuoteRef {
                timestamp_ms: 42,
                author: BOB_NUMBER.into(),
                body: "orig".into(),
            })
        );
    }

    #[test]
    fn from_request_needs_all_three_quote_parts() {
        let rich =
            RichBody::from_request(vec![], vec![], None, (Some(42), None, Some("orig".into())));
        assert!(rich.quote.is_none(), "same rule as the signal-cli adapter");
    }

    #[test]
    fn identity_keys_dedup_mentions_then_quote_author() {
        let rich = RichBody {
            mentions: vec![
                (0, BOB_ACI.into()),
                (2, ALICE_NUMBER.into()),
                (4, BOB_ACI.into()),
            ],
            quote: Some(QuoteRef {
                timestamp_ms: 1,
                author: ALICE_NUMBER.into(),
                body: String::new(),
            }),
            ..Default::default()
        };
        assert_eq!(rich.identity_keys(), vec![BOB_ACI, ALICE_NUMBER]);
    }

    #[test]
    fn preview_image_is_the_local_thumbnail_path() {
        let rich = RichBody {
            preview: Some(LinkPreview {
                url: "https://example.com".into(),
                title: None,
                description: None,
                image_path: Some("/dl/thumb.jpg".into()),
                image_created_by_siggy: false,
            }),
            ..Default::default()
        };
        assert_eq!(rich.preview_image(), Some(Path::new("/dl/thumb.jpg")));
        assert_eq!(RichBody::default().preview_image(), None);
    }

    // --- builder: mentions ---

    #[test]
    fn ascii_mention_carries_offset_and_aci() {
        let body = "hey \u{FFFC} there";
        let rich = RichBody {
            mentions: vec![(4, BOB_ACI.into())],
            ..Default::default()
        };
        let wire = resolve_rich(&rich, aci_for, None);
        assert_eq!(wire.body_ranges, vec![mention(4, BOB_ACI)]);
        assert_eq!(utf16_at(body, 4), Some(0xFFFC));
    }

    /// Emoji and other non-BMP chars are two UTF-16 units but four UTF-8
    /// bytes: the range must count UTF-16 units, or Signal clients put the
    /// mention on the wrong character.
    #[test]
    fn mention_after_non_bmp_chars_keeps_utf16_offset() {
        let body = "👋🏽 é \u{FFFC}!";
        let utf16_offset = body.encode_utf16().position(|u| u == 0xFFFC).unwrap();
        let byte_offset = body.find('\u{FFFC}').unwrap();
        assert_ne!(
            utf16_offset, byte_offset,
            "fixture must tell the units apart"
        );

        let rich = RichBody {
            mentions: vec![(utf16_offset, BOB_ACI.into())],
            ..Default::default()
        };
        let wire = resolve_rich(&rich, aci_for, None);
        assert_eq!(
            wire.body_ranges,
            vec![mention(utf16_offset as u32, BOB_ACI)]
        );
        let dm = data_message(body.to_string(), TS, vec![], wire);
        let start = dm.body_ranges[0].start.unwrap() as usize;
        assert_eq!(utf16_at(dm.body.as_deref().unwrap(), start), Some(0xFFFC));
    }

    #[test]
    fn e164_mention_key_resolves_through_the_store() {
        let rich = RichBody {
            mentions: vec![(0, BOB_NUMBER.into())],
            ..Default::default()
        };
        let wire = resolve_rich(&rich, aci_for, None);
        assert_eq!(wire.body_ranges, vec![mention(0, BOB_ACI)]);
    }

    // --- builder: styles ---

    #[test]
    fn every_style_type_maps_to_its_body_range_style() {
        let cases = [
            (StyleType::Bold, Style::Bold),
            (StyleType::Italic, Style::Italic),
            (StyleType::Strikethrough, Style::Strikethrough),
            (StyleType::Monospace, Style::Monospace),
            (StyleType::Spoiler, Style::Spoiler),
        ];
        for (siggy, wire_style) in cases {
            let rich = RichBody {
                text_styles: vec![(3, 5, siggy)],
                ..Default::default()
            };
            let wire = resolve_rich(&rich, aci_for, None);
            assert_eq!(wire.body_ranges, vec![style(3, 5, wire_style)], "{siggy:?}");
        }
    }

    #[test]
    fn mentions_and_styles_share_body_ranges() {
        let rich = RichBody {
            mentions: vec![(6, BOB_ACI.into())],
            text_styles: vec![(0, 5, StyleType::Bold)],
            ..Default::default()
        };
        let dm = data_message(
            "hello \u{FFFC}".into(),
            TS,
            vec![],
            resolve_rich(&rich, aci_for, None),
        );
        assert_eq!(
            dm.body_ranges,
            vec![mention(6, BOB_ACI), style(0, 5, Style::Bold)]
        );
        assert_eq!(dm.body.as_deref(), Some("hello \u{FFFC}"));
        assert_eq!(dm.timestamp, Some(TS));
    }

    // --- builder: quote ---

    #[test]
    fn quote_carries_id_author_aci_and_text() {
        let rich = RichBody {
            quote: Some(QuoteRef {
                timestamp_ms: 1_699_999_990_000,
                author: BOB_NUMBER.into(),
                body: "original text".into(),
            }),
            ..Default::default()
        };
        let quote = resolve_rich(&rich, aci_for, None)
            .quote
            .expect("quote resolved");
        assert_eq!(quote.id, Some(1_699_999_990_000));
        assert_eq!(quote.author_aci.as_deref(), Some(BOB_ACI));
        assert_eq!(quote.text.as_deref(), Some("original text"));
        assert_eq!(
            quote.r#type,
            Some(proto::data_message::quote::Type::Normal as i32)
        );
    }

    // --- builder: preview ---

    #[test]
    fn preview_carries_url_title_description_and_image() {
        let pointer = proto::AttachmentPointer {
            content_type: Some("image/jpeg".into()),
            ..Default::default()
        };
        let rich = RichBody {
            preview: Some(LinkPreview {
                url: "https://example.com/article".into(),
                title: Some("Example Article".into()),
                description: Some("An interesting article".into()),
                image_path: Some("/dl/thumb.jpg".into()),
                image_created_by_siggy: false,
            }),
            ..Default::default()
        };
        let wire = resolve_rich(&rich, aci_for, Some(pointer.clone()));
        assert_eq!(
            wire.preview,
            vec![proto::Preview {
                url: Some("https://example.com/article".into()),
                title: Some("Example Article".into()),
                description: Some("An interesting article".into()),
                image: Some(pointer),
                date: None,
            }]
        );
    }

    #[test]
    fn preview_without_image_keeps_its_text_fields() {
        let rich = RichBody {
            preview: Some(LinkPreview {
                url: "https://example.com".into(),
                title: Some("Example".into()),
                description: None,
                image_path: Some("/dl/upload-failed.jpg".into()),
                image_created_by_siggy: false,
            }),
            ..Default::default()
        };
        let preview = resolve_rich(&rich, aci_for, None).preview;
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].url.as_deref(), Some("https://example.com"));
        assert_eq!(preview[0].title.as_deref(), Some("Example"));
        assert!(preview[0].image.is_none());
    }

    // --- builder: unresolvable identities ---

    #[test]
    fn unresolvable_mention_and_quote_author_drop_alone() {
        let body = "\u{FFFC} and \u{FFFC} bold";
        let rich = RichBody {
            mentions: vec![(0, "+15550000404".into()), (6, BOB_ACI.into())],
            text_styles: vec![(8, 4, StyleType::Bold)],
            quote: Some(QuoteRef {
                timestamp_ms: 7,
                author: "+15550000404".into(),
                body: "lost".into(),
            }),
            ..Default::default()
        };
        let dm = data_message(body.into(), TS, vec![], resolve_rich(&rich, aci_for, None));
        assert_eq!(dm.body.as_deref(), Some(body), "text survives untouched");
        assert_eq!(
            dm.body_ranges,
            vec![mention(6, BOB_ACI), style(8, 4, Style::Bold)],
            "only the unresolvable mention is dropped"
        );
        assert!(
            dm.quote.is_none(),
            "unresolvable quote author drops the quote"
        );
    }

    #[test]
    fn plain_body_builds_a_plain_data_message() {
        let dm = data_message("hi".into(), TS, vec![], WireRich::default());
        assert_eq!(dm.body.as_deref(), Some("hi"));
        assert!(dm.body_ranges.is_empty());
        assert!(dm.quote.is_none());
        assert!(dm.preview.is_empty());
    }

    // --- round trip: send builder -> native receive == signal-cli parse ---

    struct Contacts;

    impl IdentityResolver for Contacts {
        fn number_for_aci(&self, aci: &str) -> Option<String> {
            match aci {
                ALICE_ACI => Some(ALICE_NUMBER.into()),
                BOB_ACI => Some(BOB_NUMBER.into()),
                _ => None,
            }
        }
        fn name_for_aci(&self, aci: &str) -> Option<String> {
            (aci == ALICE_ACI).then(|| "Alice".to_string())
        }
    }

    /// What Alice's device sends us, built by the native send builder.
    fn native_message(body: &str, rich: &RichBody) -> SignalMessage {
        let dm = data_message(body.into(), TS, vec![], resolve_rich(rich, aci_for, None));
        let metadata = Metadata {
            sender: ServiceId::from(Aci::from(ALICE_ACI.parse::<Uuid>().unwrap())),
            destination: Aci::from(OWN_ACI.parse::<Uuid>().unwrap()).into(),
            sender_device: 1u32.try_into().unwrap(),
            timestamp: DateTime::from_timestamp_millis(TS as i64).unwrap(),
            server_timestamp: DateTime::from_timestamp_millis(TS as i64).unwrap(),
            needs_receipt: false,
            unidentified_sender: false,
            was_plaintext: false,
            server_guid: None,
        };
        let content = Content::from_body(ContentBody::DataMessage(dm), metadata);
        let events = map_received(&Received::Content(Box::new(content)), OWN_ACI, &Contacts);
        match events.into_iter().next() {
            Some(SignalEvent::MessageReceived(m)) => m,
            other => panic!("expected MessageReceived, got {other:?}"),
        }
    }

    /// The same message as signal-cli renders it (U2 golden frame shape:
    /// quote author by number, mentions by uuid, textStyles, previews).
    fn signal_cli_message() -> SignalMessage {
        let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000000000,"dataMessage":{"timestamp":1700000000000,"message":"👋 hey \uFFFC, look at this","expiresInSeconds":0,"viewOnce":false,"mentions":[{"name":"+15559876543","number":"+15559876543","uuid":"0f0f0f0f-1111-2222-3333-444444444444","start":7,"length":1}],"textStyles":[{"style":"BOLD","start":10,"length":4},{"style":"SPOILER","start":18,"length":4}],"quote":{"id":1699999990000,"author":"+15559876543","authorNumber":"+15559876543","authorUuid":"0f0f0f0f-1111-2222-3333-444444444444","text":"original text"},"previews":[{"url":"https://example.com/article","title":"Example Article","description":"An interesting article"}]}},"account":"+15550000000","subscription":0}}"#;
        let resp: crate::signal::types::JsonRpcResponse = serde_json::from_str(frame).unwrap();
        match crate::signal::parse::parse_signal_event(&resp, Path::new("/nonexistent")) {
            Some(SignalEvent::MessageReceived(m)) => m,
            other => panic!("expected MessageReceived, got {other:?}"),
        }
    }

    /// UTF-16: the emoji is two units, so the mention sits at 7 (byte 9),
    /// "look" at 10..14 and "this" at 18..22.
    const ROUND_TRIP_BODY: &str = "👋 hey \u{FFFC}, look at this";

    fn round_trip_rich() -> RichBody {
        RichBody {
            // The quote author arrives as an E.164 key (reply to a peer
            // keyed by number), the mention as the ACI the composer holds.
            mentions: vec![(7, BOB_ACI.into())],
            text_styles: vec![(10, 4, StyleType::Bold), (18, 4, StyleType::Spoiler)],
            quote: Some(QuoteRef {
                timestamp_ms: 1_699_999_990_000,
                author: BOB_NUMBER.into(),
                body: "original text".into(),
            }),
            preview: Some(LinkPreview {
                url: "https://example.com/article".into(),
                title: Some("Example Article".into()),
                description: Some("An interesting article".into()),
                image_path: None,
                image_created_by_siggy: false,
            }),
        }
    }

    type Rendered = (
        Option<String>,
        Vec<(usize, usize, String)>,
        Vec<(usize, usize, StyleType)>,
        Option<(i64, String, String)>,
        Vec<(String, Option<String>, Option<String>)>,
    );

    fn rendered(m: &SignalMessage) -> Rendered {
        (
            m.body.clone(),
            m.mentions
                .iter()
                .map(|x| (x.start, x.length, x.uuid.clone()))
                .collect(),
            m.text_styles
                .iter()
                .map(|s| (s.start, s.length, s.style))
                .collect(),
            m.quote.clone(),
            m.previews
                .iter()
                .map(|p| (p.url.clone(), p.title.clone(), p.description.clone()))
                .collect(),
        )
    }

    #[test]
    fn round_trip_matches_the_signal_cli_parse() {
        let native = native_message(ROUND_TRIP_BODY, &round_trip_rich());
        let cli = signal_cli_message();
        assert_eq!(rendered(&native), rendered(&cli));
        // And the U2 expectations themselves: quote author keyed by number.
        assert_eq!(
            native.quote,
            Some((
                1_699_999_990_000,
                BOB_NUMBER.to_string(),
                "original text".to_string()
            ))
        );
        assert_eq!(native.mentions[0].uuid, BOB_ACI);
    }

    /// Insert through the app's event path, then reload via a fresh App's
    /// `load_from_db`, the way a restart sees it. Returns (live, reloaded).
    fn reload(msg: SignalMessage) -> (crate::app::DisplayMessage, crate::app::DisplayMessage) {
        let dir = crate::test_support::test_tempdir();
        let db_path = dir.join("siggy.db");
        let config_path = dir.join("config.toml");
        let mut app = crate::app::App::new(
            "+15550000000".into(),
            Database::open(&db_path).unwrap(),
            &config_path,
        );
        app.handle_signal_event(SignalEvent::MessageReceived(msg));
        let live = app.store.conversations[ALICE_NUMBER]
            .messages
            .last()
            .expect("message handled")
            .clone();
        drop(app);
        let mut fresh = crate::app::App::new(
            "+15550000000".into(),
            Database::open(&db_path).unwrap(),
            &config_path,
        );
        fresh.load_from_db().unwrap();
        let reloaded = fresh.store.conversations[ALICE_NUMBER]
            .messages
            .last()
            .expect("message persisted")
            .clone();
        (live, reloaded)
    }

    fn persisted(m: &crate::app::DisplayMessage) -> String {
        format!(
            "{:?}",
            (
                &m.body,
                &m.body_raw,
                m.mentions
                    .iter()
                    .map(|x| (x.start, x.length, &x.uuid))
                    .collect::<Vec<_>>(),
                &m.mention_ranges,
                &m.style_ranges,
                m.quote
                    .as_ref()
                    .map(|q| (&q.author, &q.body, q.timestamp_ms, &q.author_id)),
                m.preview
                    .as_ref()
                    .map(|p| (&p.url, &p.title, &p.description)),
            )
        )
    }

    #[test]
    fn round_trip_survives_db_reload_like_signal_cli() {
        let (native_live, native) = reload(native_message(ROUND_TRIP_BODY, &round_trip_rich()));
        let (cli_live, cli) = reload(signal_cli_message());
        // Live rows: styles and mention highlights render identically.
        assert_eq!(persisted(&native_live), persisted(&cli_live));
        assert_eq!(native_live.style_ranges.len(), 2, "styles rendered");
        assert_eq!(native_live.mention_ranges.len(), 1, "mention rendered");
        // After a restart. Style ranges are not a DB column for either
        // engine (pre-existing), so they reload empty on both sides.
        assert_eq!(persisted(&native), persisted(&cli));
        assert!(native.quote.is_some(), "quote persisted");
        assert_eq!(native.mentions.len(), 1, "mention persisted");
        assert!(native.preview.is_some(), "preview persisted");
    }
}
