//! Receive-side attachment hydration (#643 U14).
//!
//! Downloads run on the engine thread against a lazily-loaded second
//! Manager (`get_attachment` takes &self; the receive stream owns the
//! session Manager mutably). A message is journaled before its files are
//! fetched, so a crash meanwhile loses the files and not the message, and
//! again with their local_path, so a replay then agrees with the original
//! delivery. Saving follows the signal-cli path's rules
//! (#793): a file already holding the name is reused only when it has the
//! same bytes, otherwise the attachment gets a suffixed name. That needs
//! the bytes, so a server redelivery downloads again and then reuses the
//! identical file. `created_by_siggy` is set only when this delivery wrote
//! the file, so expiry/remote-delete cleanup (#787) never removes a file
//! siggy didn't make.

use std::path::Path;
use std::sync::Arc;

use presage::libsignal_service::proto;

use crate::debug_log;
use crate::signal::parse::helpers::{place_attachment_bytes, sanitize_attachment_name};
use crate::signal::types::{Attachment, SignalEvent, SignalMessage, Sticker};

use super::guarded_store::Engine;
use super::identities::Identities;
use super::receive;

/// Download-dir filename for a pointer, via the shared (signal-cli
/// parity) naming semantics: sender filename when present - sanitized,
/// it is attacker input - else an id-derived generated name.
pub(super) fn pointer_dest_name(ap: &proto::AttachmentPointer) -> String {
    let id = receive::attachment_id(ap);
    let content_type = ap
        .content_type
        .as_deref()
        .unwrap_or("application/octet-stream");
    sanitize_attachment_name(ap.file_name.as_deref(), &id, content_type)
}

/// Fill `local_path` on every pointer-backed attachment in `events`.
/// Failures leave local_path None - the message renders with the
/// existing placeholder. A sticker's picture is fetched the same way.
pub(super) async fn hydrate(
    events: &mut [SignalEvent],
    item: &presage::model::messages::Received,
    manager: &mut Option<Engine>,
    store_file: &Path,
    identities: &Arc<Identities>,
    download_dir: &Path,
) {
    let Some(dm) = item_data_message(item) else {
        return;
    };
    for event in events.iter_mut() {
        let message = match event {
            SignalEvent::MessageReceived(message) => message,
            SignalEvent::PollCreated { message, .. } => message,
            _ => continue,
        };
        for (attachment, ap) in with_pointers(message, dm) {
            if attachment.local_path.is_some() {
                continue;
            }
            let name = pointer_dest_name(ap);
            if let Some(bytes) = download(ap, manager, store_file, identities).await
                && let Some(saved) =
                    save_bytes(&bytes, &name, &receive::attachment_id(ap), download_dir)
            {
                attachment.filename = Some(saved.name);
                attachment.local_path = Some(saved.local_path);
                attachment.created_by_siggy = saved.created_by_siggy;
            }
        }
        // Taken either way: the app would wait for signal-cli to download
        // the sticker's pack.
        if let Some(sticker) = message.missing_sticker.take()
            && let Some(ap) = dm.sticker.as_ref().and_then(|s| s.data.as_ref())
            && let Some(bytes) = download(ap, manager, store_file, identities).await
        {
            show_sticker(message, &sticker, ap, &bytes, download_dir);
        }
    }
}

/// The attachments of `message`, each with what it is fetched by. Pairing is
/// by index: the mapper walked the same [`receive::shown_attachments`] in
/// order.
fn with_pointers<'a>(
    message: &'a mut SignalMessage,
    dm: &'a proto::DataMessage,
) -> impl Iterator<Item = (&'a mut Attachment, &'a proto::AttachmentPointer)> {
    let pointers = receive::shown_attachments(dm);
    message.attachments.iter_mut().zip(pointers)
}

/// What a sticker's picture is saved as. Its sender chooses the emoji, the
/// ids and the file name, so none of them is used; [`save_bytes`] tells
/// different pictures apart.
const STICKER_FILE: &str = "sticker.webp";

/// Save a sticker's picture and show it in place of its placeholder, as the
/// row that the signal-cli build shows for a sticker whose pack it has
/// (#610). If it can't be saved the placeholder stays.
fn show_sticker(
    message: &mut SignalMessage,
    sticker: &Sticker,
    ap: &proto::AttachmentPointer,
    bytes: &[u8],
    download_dir: &Path,
) {
    let id = receive::attachment_id(ap);
    let Some(saved) = save_bytes(bytes, STICKER_FILE, &id, download_dir) else {
        return;
    };
    message.body.take_if(|body| *body == sticker.placeholder());
    message.attachments.push(Attachment {
        id: format!("sticker:{}:{}", sticker.pack_id, sticker.id),
        content_type: "image/webp".to_string(),
        filename: Some(sticker.name()),
        local_path: Some(saved.local_path),
        created_by_siggy: saved.created_by_siggy,
    });
}

/// The DataMessage inside a received item, ours from another device or
/// someone else's: its attachments are in mapper order.
fn item_data_message(item: &presage::model::messages::Received) -> Option<&proto::DataMessage> {
    use presage::libsignal_service::content::ContentBody;
    use presage::model::messages::Received;
    let Received::Content(content) = item else {
        return None;
    };
    match &content.body {
        ContentBody::DataMessage(dm) => Some(dm),
        ContentBody::SynchronizeMessage(sm) => match &sm.content {
            Some(proto::sync_message::Content::Sent(sent)) => sent.message.as_ref(),
            _ => None,
        },
        _ => None,
    }
}

/// A downloaded attachment as saved in the download dir.
struct Saved {
    /// File name actually used (may carry a #793 clash suffix).
    name: String,
    local_path: String,
    /// This delivery wrote the file (#787 cleanup may delete it).
    created_by_siggy: bool,
}

/// The decrypted bytes that `ap` points to.
async fn download(
    ap: &proto::AttachmentPointer,
    manager: &mut Option<Engine>,
    store_file: &Path,
    identities: &Arc<Identities>,
) -> Option<Vec<u8>> {
    if manager.is_none() {
        match super::send::load_manager(store_file, identities.clone()).await {
            Ok(m) => *manager = Some(m),
            Err(e) => {
                debug_log::logf(format_args!("attachment manager load failed: {e}"));
                return None;
            }
        }
    }
    match manager
        .as_ref()
        .expect("loaded above")
        .get_attachment(ap)
        .await
    {
        Ok(bytes) => Some(bytes),
        Err(e) => {
            debug_log::logf(format_args!("attachment download failed: {e}"));
            None
        }
    }
}

/// Write downloaded bytes into the download dir via the shared #793
/// placement rules. Split from `download` so it is testable offline.
fn save_bytes(bytes: &[u8], name: &str, id: &str, download_dir: &Path) -> Option<Saved> {
    let (name, local_path, created_by_siggy) =
        place_attachment_bytes(bytes, name, id, download_dir);
    Some(Saved {
        name,
        local_path: local_path?,
        created_by_siggy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::types::SignalEvent;
    use chrono::DateTime;
    use presage::libsignal_service::content::{Content, Metadata};
    use presage::libsignal_service::protocol::{Aci, ServiceId};
    use presage::model::messages::Received;

    const SENDER_ACI: &str = "9d0652a3-dcc3-4d11-975f-74d61598733f";
    const OWN_ACI: &str = "8eb3dbda-7a9d-4344-8167-d037a7e2bbbd";

    fn pointer(filename: Option<&str>, content_type: &str, key: &str) -> proto::AttachmentPointer {
        proto::AttachmentPointer {
            content_type: Some(content_type.to_string()),
            file_name: filename.map(|s| s.to_string()),
            attachment_identifier: Some(proto::attachment_pointer::AttachmentIdentifier::CdnKey(
                key.to_string(),
            )),
            ..Default::default()
        }
    }

    struct NoopResolver;
    impl receive::IdentityResolver for NoopResolver {
        fn number_for_aci(&self, _aci: &str) -> Option<String> {
            None
        }
        fn name_for_aci(&self, _aci: &str) -> Option<String> {
            None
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

    /// A `Received::Content` DataMessage carrying `ap` as its sole
    /// attachment, mirroring receive.rs's own test fixtures.
    fn test_received_with_attachment(ap: &proto::AttachmentPointer) -> Received {
        let dm = proto::DataMessage {
            timestamp: Some(1_700_000_000_000),
            attachments: vec![ap.clone()],
            ..Default::default()
        };
        let content = Content::from_body(dm, metadata_from(SENDER_ACI));
        Received::Content(Box::new(content))
    }

    /// The mapped `SignalEvent::MessageReceived` for `ap`, via
    /// `receive::map_received` so `local_path` starts None exactly as
    /// `map_attachment` produces it.
    fn test_message_event_with_attachment(ap: &proto::AttachmentPointer) -> SignalEvent {
        let item = test_received_with_attachment(ap);
        let events = receive::map_received(&item, OWN_ACI, &NoopResolver);
        events.into_iter().next().expect("one MessageReceived")
    }

    #[test]
    fn dest_name_prefers_sanitized_sender_filename() {
        let name = pointer_dest_name(&pointer(Some("../../.bashrc"), "text/plain", "cdnkey12"));
        assert!(!name.contains('/') && !name.contains(".."));
    }

    /// Voice notes arrive with no filename and an audio content type; the
    /// generated name must keep the audio extension so the existing
    /// playback path (content-type + file on disk) works unchanged.
    #[test]
    fn voice_note_pointer_gets_audio_extension() {
        let mut ap = pointer(None, "audio/aac", "voicekey99");
        ap.flags = Some(proto::attachment_pointer::Flags::VoiceMessage as u32);
        let name = pointer_dest_name(&ap);
        assert!(
            name.ends_with(".aac"),
            "generated voice-note name keeps audio ext: {name}"
        );
    }

    /// #793 parity: a same-named file with other bytes in the download dir
    /// (e.g. the user's own) is never reused for an incoming attachment.
    /// Without bytes to compare, hydrate must download, so with no usable
    /// store it leaves `local_path` None and the user's file untouched.
    #[tokio::test]
    async fn hydrate_never_reuses_an_existing_file_without_downloading() {
        let dir = tempfile::tempdir().unwrap();
        let ap = pointer(Some("photo.jpg"), "image/jpeg", "cdnkey12");
        let existing = dir.path().join(pointer_dest_name(&ap));
        std::fs::write(&existing, b"user's own").unwrap();

        // An empty store: opening works, loading a registered manager fails,
        // so the download can't happen.
        let store = dir.path().join("acct").join("store.sqlite");
        let mut events = vec![test_message_event_with_attachment(&ap)];
        let mut manager = None;
        hydrate(
            &mut events,
            &test_received_with_attachment(&ap),
            &mut manager,
            &store,
            &Arc::new(Identities::open(&store)),
            dir.path(),
        )
        .await;
        crate::instance_lock::release_for_process(&super::super::store::lock_file_for(&store));

        assert!(manager.is_none(), "no registered account to load");
        let SignalEvent::MessageReceived(m) = &events[0] else {
            panic!()
        };
        assert!(m.attachments[0].local_path.is_none());
        assert!(!m.attachments[0].created_by_siggy);
        assert_eq!(std::fs::read(&existing).unwrap(), b"user's own");
    }

    /// A phone puts the long text before the photo.
    #[test]
    fn a_photo_under_a_long_text_is_fetched_by_its_own_pointer() {
        let photo = pointer(Some("photo.jpg"), "image/jpeg", "photokey");
        let dm = proto::DataMessage {
            timestamp: Some(1_700_000_000_000),
            body: Some("long".into()),
            attachments: vec![
                pointer(None, "text/x-signal-plain", "textkey"),
                photo.clone(),
            ],
            ..Default::default()
        };
        let content = Content::from_body(dm.clone(), metadata_from(SENDER_ACI));
        let item = Received::Content(Box::new(content));
        let mut events = receive::map_received(&item, OWN_ACI, &NoopResolver);
        let SignalEvent::MessageReceived(message) = &mut events[0] else {
            panic!("{events:?}");
        };
        let pairs: Vec<_> = with_pointers(message, &dm).collect();
        let [(attachment, ap)] = &pairs[..] else {
            panic!("{pairs:?}");
        };
        assert_eq!(attachment.content_type, "image/jpeg");
        assert_eq!(**ap, photo);
    }

    // --- stickers ---

    /// A sticker message with whatever its sender put in it.
    fn sticker_item(emoji: Option<&str>, file_name: Option<&str>) -> Received {
        let dm = proto::DataMessage {
            timestamp: Some(1_700_000_000_000),
            sticker: Some(proto::data_message::Sticker {
                pack_id: Some(vec![0xab; 16]),
                pack_key: Some(vec![1; 32]),
                sticker_id: Some(3),
                data: Some(pointer(file_name, "image/webp", "../../stickerkey")),
                emoji: emoji.map(str::to_string),
            }),
            ..Default::default()
        };
        Received::Content(Box::new(Content::from_body(dm, metadata_from(SENDER_ACI))))
    }

    fn only_message(events: &[SignalEvent]) -> &crate::signal::types::SignalMessage {
        let [SignalEvent::MessageReceived(message)] = events else {
            panic!("expected one message: {events:?}");
        };
        message
    }

    /// The picture takes the placeholder's place, as an image row like the
    /// signal-cli build's. Nothing the sender wrote is in its path.
    #[test]
    fn a_stickers_picture_replaces_its_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        let item = sticker_item(Some("../\u{1F389}"), Some("../../.bashrc"));
        let mut events = receive::map_received(&item, OWN_ACI, &NoopResolver);
        assert_eq!(
            only_message(&events).body.as_deref(),
            Some("[Sticker: ../\u{1F389}]")
        );
        let SignalEvent::MessageReceived(message) = &mut events[0] else {
            unreachable!();
        };
        let sticker = message.missing_sticker.take().expect("to be fetched");
        let ap = pointer(Some("../../.bashrc"), "image/webp", "../../stickerkey");
        show_sticker(message, &sticker, &ap, b"webp", &downloads);

        assert_eq!(message.body, None);
        let [picture] = &message.attachments[..] else {
            panic!("one picture");
        };
        assert_eq!(picture.filename.as_deref(), Some("sticker ../\u{1F389}"));
        assert_eq!(picture.content_type, "image/webp");
        assert!(picture.created_by_siggy);
        let path = downloads.join("sticker.webp");
        assert_eq!(picture.local_path.as_deref(), path.to_str());
        assert_eq!(std::fs::read(path).unwrap(), b"webp");

        // The row that the signal-cli build shows for a sticker it has.
        let config = dir.path().join("config.toml");
        let db_path = dir.path().join("siggy.db");
        let open = || {
            let db = crate::db::Database::open(&db_path).unwrap();
            let mut app = crate::app::App::new("+15550000000".to_string(), db, &config);
            app.load_from_db().unwrap();
            app
        };
        let mut app = open();
        app.handle_signal_event(events[0].clone());
        for app in [app, open()] {
            let [row] = &app.store.conversations[SENDER_ACI].messages[..] else {
                panic!("one row");
            };
            assert!(
                row.body
                    .starts_with("[image: sticker ../\u{1F389}](file://")
            );
            assert!(row.body.ends_with("/sticker.webp)"), "{}", row.body);
            assert!(row.is_attachment);
        }

        // Another one doesn't take its place, and stays in the directory.
        let other = save_bytes(b"other", STICKER_FILE, "../../stickerkey", &downloads).unwrap();
        let other = std::path::PathBuf::from(other.local_path);
        assert_eq!(other.parent(), Some(&*downloads));
        assert_eq!(std::fs::read_dir(&downloads).unwrap().count(), 2);
    }

    /// Without the picture the placeholder stays, and nobody waits for a
    /// file from signal-cli.
    #[tokio::test]
    async fn a_sticker_that_cannot_be_fetched_keeps_its_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("acct").join("store.sqlite");
        let downloads = dir.path().join("downloads");
        let item = sticker_item(Some("\u{1F389}"), None);
        let mut events = receive::map_received(&item, OWN_ACI, &NoopResolver);
        assert!(only_message(&events).missing_sticker.is_some());
        let identities = Arc::new(Identities::open(&store));
        hydrate(
            &mut events,
            &item,
            &mut None,
            &store,
            &identities,
            &downloads,
        )
        .await;
        crate::instance_lock::release_for_process(&super::super::store::lock_file_for(&store));

        let message = only_message(&events);
        assert_eq!(message.body.as_deref(), Some("[Sticker: \u{1F389}]"));
        assert!(message.missing_sticker.is_none());
        assert!(message.attachments.is_empty());
        assert!(!downloads.exists());
    }

    #[test]
    fn save_bytes_fresh_file_is_created_by_siggy() {
        let dir = tempfile::tempdir().unwrap();
        let saved = save_bytes(b"jpeg", "photo.jpg", "cdnkey12345678", dir.path()).unwrap();
        let dest = dir.path().join("photo.jpg");
        assert_eq!(saved.name, "photo.jpg");
        assert_eq!(saved.local_path, dest.to_string_lossy());
        assert!(saved.created_by_siggy);
        assert_eq!(std::fs::read(&dest).unwrap(), b"jpeg");
    }

    /// #793 + #787: a clash with a different file gets its own suffixed
    /// file (ours to delete later); the existing file is left alone.
    #[test]
    fn save_bytes_name_clash_gets_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("secret.pdf");
        std::fs::write(&existing, b"user's own").unwrap();

        let saved = save_bytes(b"attacker", "secret.pdf", "cdnkey12345678", dir.path()).unwrap();

        let own = dir.path().join("secret-12345678.pdf");
        assert_eq!(saved.name, "secret-12345678.pdf");
        assert_eq!(saved.local_path, own.to_string_lossy());
        assert!(saved.created_by_siggy);
        assert_eq!(std::fs::read(&own).unwrap(), b"attacker");
        assert_eq!(std::fs::read(&existing).unwrap(), b"user's own");
    }

    /// Guard: a redelivery (same bytes) reuses the file and does not claim
    /// it, so a second message's cleanup can't delete the first one's file.
    #[test]
    fn save_bytes_redelivery_reuses_identical_file_unclaimed() {
        let dir = tempfile::tempdir().unwrap();
        let first = save_bytes(b"same", "a.jpg", "cdnkey12345678", dir.path()).unwrap();
        let again = save_bytes(b"same", "a.jpg", "cdnkey12345678", dir.path()).unwrap();
        assert_eq!(first.local_path, again.local_path);
        assert!(first.created_by_siggy);
        assert!(!again.created_by_siggy);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
