//! Receive-side attachment hydration (#643 U14).
//!
//! Downloads run on the engine thread against a lazily-loaded second
//! Manager (`get_attachment` takes &self; the receive stream owns the
//! session Manager mutably). Hydration happens after mapping and BEFORE
//! journaling, so journaled events carry local_path and replays agree
//! with the original delivery. Saving follows the signal-cli path's rules
//! (#793): a file already holding the name is reused only when it has the
//! same bytes, otherwise the attachment gets a suffixed name. That needs
//! the bytes, so a server redelivery downloads again and then reuses the
//! identical file. `created_by_siggy` is set only when this delivery wrote
//! the file, so expiry/remote-delete cleanup (#787) never removes a file
//! siggy didn't make.

use std::path::Path;

use presage::libsignal_service::proto;
use presage::manager::{Manager, Registered};
use presage_store_sqlite::SqliteStore;

use crate::debug_log;
use crate::signal::parse::helpers::{place_attachment_bytes, sanitize_attachment_name};
use crate::signal::types::SignalEvent;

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
/// Pairing is by index: the mapper walked the DataMessage's attachments
/// in order, so event attachments align with the item's pointers.
/// Failures leave local_path None - the message renders with the
/// existing placeholder.
pub(super) async fn hydrate(
    events: &mut [SignalEvent],
    item: &presage::model::messages::Received,
    manager: &mut Option<Manager<SqliteStore, Registered>>,
    store_file: &Path,
    download_dir: &Path,
) {
    let pointers = item_attachment_pointers(item);
    if pointers.is_empty() {
        return;
    }
    for event in events.iter_mut() {
        let SignalEvent::MessageReceived(message) = event else {
            continue;
        };
        for (attachment, ap) in message.attachments.iter_mut().zip(pointers.iter()) {
            if attachment.local_path.is_some() {
                continue;
            }
            if let Some(saved) = fetch_one(ap, manager, store_file, download_dir).await {
                attachment.filename = Some(saved.name);
                attachment.local_path = Some(saved.local_path);
                attachment.created_by_siggy = saved.created_by_siggy;
            }
        }
    }
}

/// The DataMessage attachment pointers inside a received item, in mapper
/// order - both the direct path and the sync-sent echo carry them.
fn item_attachment_pointers(
    item: &presage::model::messages::Received,
) -> Vec<proto::AttachmentPointer> {
    use presage::libsignal_service::content::ContentBody;
    use presage::model::messages::Received;
    let Received::Content(content) = item else {
        return Vec::new();
    };
    match &content.body {
        ContentBody::DataMessage(dm) => dm.attachments.clone(),
        ContentBody::SynchronizeMessage(sm) => match &sm.content {
            Some(proto::sync_message::Content::Sent(sent)) => sent
                .message
                .as_ref()
                .map(|dm| dm.attachments.clone())
                .unwrap_or_default(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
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

async fn fetch_one(
    ap: &proto::AttachmentPointer,
    manager: &mut Option<Manager<SqliteStore, Registered>>,
    store_file: &Path,
    download_dir: &Path,
) -> Option<Saved> {
    let name = pointer_dest_name(ap);
    if manager.is_none() {
        match super::send::load_manager(store_file).await {
            Ok(m) => *manager = Some(m),
            Err(e) => {
                debug_log::logf(format_args!("attachment manager load failed: {e}"));
                return None;
            }
        }
    }
    let bytes = match manager
        .as_ref()
        .expect("loaded above")
        .get_attachment(ap)
        .await
    {
        Ok(bytes) => bytes,
        Err(e) => {
            debug_log::logf(format_args!("attachment download failed: {e}"));
            return None;
        }
    };
    save_bytes(&bytes, &name, &receive::attachment_id(ap), download_dir)
}

/// Write downloaded bytes into the download dir via the shared #793
/// placement rules. Split from `fetch_one` so it is testable offline.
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
