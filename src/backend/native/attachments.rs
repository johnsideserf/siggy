//! Files of received messages (#643 U14, #1058).
//!
//! A message is stored and shown right away, and its files are fetched
//! afterwards, one at a time, by [`run_file_loop`] on the engine thread. The
//! app says which one is next, from its table `missing_files`. What a file is
//! fetched by, its key included, is only in presage's store, which keeps the
//! whole message until then ([`copies`](super::copies)): a [`FileRef`] says
//! where. So whatever isn't here when siggy stops, for whatever reason, is
//! fetched the next time.
//!
//! The bytes go to a temporary file in the download directory. The app gives
//! it its name when it shows it, by the signal-cli path's rules (#793): a
//! file already holding the name is reused only when it has the same bytes,
//! otherwise the attachment gets a suffixed name. Only a file that siggy
//! wrote is deleted with its message (#787).
//!
//! A sticker's picture is small, and is fetched before its message is shown.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use presage::libsignal_service::content::ContentBody;
use presage::libsignal_service::proto;
use presage::libsignal_service::protocol::ServiceId;
use presage::model::messages::Received;
use presage::store::ContentsStore as _;
use presage_store_sqlite::{SqliteStore, SqliteStoreError};
use tokio::sync::mpsc;

use crate::debug_log;
use crate::signal::parse::helpers::{
    create_download_dir, create_new, place_download, sanitize_attachment_name,
};
use crate::signal::types::{
    Attachment, FetchedFile, FileRef, MissingFile, SignalEvent, SignalMessage, Sticker,
};

use super::guarded_store::Engine;
use super::identities::Identities;
use super::receive;
use super::supervisor::EngineEvent;

/// Where files come from. Test builds have their own
/// ([`fake_wire`](super::fake_wire)).
#[cfg(not(test))]
mod wire {
    use super::*;

    pub(super) async fn download(
        manager: &Engine,
        ap: &proto::AttachmentPointer,
    ) -> Result<Vec<u8>, presage::Error<SqliteStoreError>> {
        manager.get_attachment(ap).await
    }
}
#[cfg(test)]
use super::fake_wire as wire;

/// Download-dir filename for a pointer, via the shared (signal-cli
/// parity) naming semantics: sender filename when present - sanitized,
/// it is attacker input - else an id-derived generated name.
pub(super) fn pointer_dest_name(ap: &proto::AttachmentPointer) -> String {
    let id = receive::attachment_id(ap);
    let content_type = ap
        .content_type
        .as_deref()
        .unwrap_or("application/octet-stream");
    let name = sanitize_attachment_name(ap.file_name.as_deref(), &id, content_type);
    // Or it would be deleted as a leftover of ours.
    match name.starts_with(TEMP_START) {
        true => format!("_{name}"),
        false => name,
    }
}

/// Say of each file in `events`, which are what `item` was mapped to, where
/// to find it later.
pub(super) fn mark_missing(events: &mut [SignalEvent], item: &Received) {
    let Received::Content(content) = item else {
        return;
    };
    let Some(dm) = data_message(&content.body) else {
        return;
    };
    for message in events.iter_mut().filter_map(message_of) {
        // The mapper walked the same ones in the same order.
        let shown = receive::shown_attachments(dm);
        for (attachment, (position, _)) in message.attachments.iter_mut().zip(shown) {
            attachment.missing = Some(FileRef {
                sender: content.metadata.sender.service_id_string(),
                timestamp_ms: content.metadata.client_timestamp.timestamp_millis(),
                position,
            });
        }
    }
}

fn message_of(event: &mut SignalEvent) -> Option<&mut SignalMessage> {
    match event {
        SignalEvent::MessageReceived(message) => Some(message),
        SignalEvent::PollCreated { message, .. } => Some(message),
        _ => None,
    }
}

/// Fetch a sticker's picture and show it in place of its placeholder, which
/// stays if that fails.
pub(super) async fn fetch_sticker(
    events: &mut [SignalEvent],
    item: &Received,
    manager: &mut Option<Engine>,
    store_file: &Path,
    identities: &Arc<Identities>,
    download_dir: &Path,
) {
    let Received::Content(content) = item else {
        return;
    };
    let Some(dm) = data_message(&content.body) else {
        return;
    };
    for message in events.iter_mut().filter_map(message_of) {
        // Taken either way: the app would wait for signal-cli to download
        // the sticker's pack.
        if let Some(sticker) = message.missing_sticker.take()
            && let Some(ap) = dm.sticker.as_ref().and_then(|s| s.data.as_ref())
            && let Some(engine) = loaded(manager, store_file, identities).await
            && let Ok(bytes) = download(engine, ap).await
        {
            let temp = temp_file(download_dir, store_file, "sticker");
            show_sticker(message, &sticker, ap, &bytes, &temp);
        }
    }
}

/// What a sticker's picture is saved as. Its sender chooses the emoji, the
/// ids and the file name, so none of them is used; [`save_bytes`] tells
/// different pictures apart.
const STICKER_FILE: &str = "sticker.webp";

/// Save a sticker's picture, by way of `temp`, and show it in place of its
/// placeholder, as the row that the signal-cli build shows for a sticker whose
/// pack it has (#610). If it can't be saved the placeholder stays.
fn show_sticker(
    message: &mut SignalMessage,
    sticker: &Sticker,
    ap: &proto::AttachmentPointer,
    bytes: &[u8],
    temp: &Path,
) {
    let id = receive::attachment_id(ap);
    let Some(saved) = save_bytes(bytes, STICKER_FILE, &id, temp) else {
        return;
    };
    message.body.take_if(|body| *body == sticker.placeholder());
    message.attachments.push(Attachment {
        id: format!("sticker:{}:{}", sticker.pack_id, sticker.id),
        content_type: "image/webp".to_string(),
        filename: Some(sticker.name()),
        local_path: Some(saved.local_path),
        created_by_siggy: saved.created_by_siggy,
        missing: None,
    });
}

/// The data message in what was received, ours from another device or someone
/// else's.
fn data_message(body: &ContentBody) -> Option<&proto::DataMessage> {
    match body {
        ContentBody::DataMessage(dm) => Some(dm),
        ContentBody::SynchronizeMessage(sm) => match &sm.content {
            Some(proto::sync_message::Content::Sent(sent)) => sent.message.as_ref(),
            _ => None,
        },
        _ => None,
    }
}

/// A picture as saved in the download dir.
struct Saved {
    local_path: String,
    /// This delivery wrote the file (#787 cleanup may delete it).
    created_by_siggy: bool,
}

/// The engine that downloads, loaded when it is first needed: the one that
/// receives is busy with that.
async fn loaded<'a>(
    manager: &'a mut Option<Engine>,
    store_file: &Path,
    identities: &Arc<Identities>,
) -> Option<&'a Engine> {
    if manager.is_none() {
        match super::send::load_manager(store_file, identities.clone()).await {
            Ok(m) => *manager = Some(m),
            Err(e) => debug_log::logf(format_args!("attachment manager load failed: {e}")),
        }
    }
    manager.as_ref()
}

/// More than Signal lets anyone send. presage reserves as much memory as the
/// sender says the file needs. If that ended siggy, it would do so again after
/// every start.
const MAX_SIZE: u32 = 1 << 30;

/// The decrypted bytes that `ap` points to.
async fn download(manager: &Engine, ap: &proto::AttachmentPointer) -> Result<Vec<u8>, FetchedFile> {
    if ap.size() > MAX_SIZE {
        return Err(FetchedFile::Damaged);
    }
    let bytes = wire::download(manager, ap).await;
    bytes.map_err(|e| {
        debug_log::logf(format_args!("attachment download failed: {e}"));
        failure(&e)
    })
}

/// Whether a download that failed like this is worth another try. Anything
/// that isn't known to be final is.
fn failure<S: std::error::Error>(e: &presage::Error<S>) -> FetchedFile {
    use presage::Error;
    use presage::libsignal_service::content::ServiceError;
    match e {
        Error::ServiceError(ServiceError::Http(e))
            if e.status().is_some_and(|status| status.as_u16() == 404) =>
        {
            FetchedFile::Gone
        }
        // The digest, the key, the encryption, or nothing to ask for.
        Error::UnexpectedAttachmentChecksum
        | Error::TryFromSliceError(_)
        | Error::AttachmentCipherError(_)
        | Error::ServiceError(ServiceError::InvalidFrame { .. }) => FetchedFile::Damaged,
        _ => FetchedFile::Failed,
    }
}

/// Fetch the files the app asks for, one after the other, and tell it what
/// came of each.
pub(super) async fn run_file_loop(
    store_file: PathBuf,
    download_dir: PathBuf,
    mut wanted: mpsc::UnboundedReceiver<MissingFile>,
    events: mpsc::UnboundedSender<EngineEvent>,
    identities: Arc<Identities>,
) {
    remove_leftovers(&download_dir, &temp_start(&store_file));
    let mut manager = None;
    while let Some(wanted) = wanted.recv().await {
        let temp = temp_file(&download_dir, &store_file, wanted.message_rowid);
        let result = match loaded(&mut manager, &store_file, &identities).await {
            Some(engine) => fetch(engine, &wanted.file, temp).await,
            None => FetchedFile::Failed,
        };
        let event = SignalEvent::FileFetched { wanted, result };
        let journal_id = None;
        if events.send(EngineEvent { journal_id, event }).is_err() {
            return;
        }
    }
}

/// Fetch one file into `temp`.
async fn fetch(engine: &Engine, file: &FileRef, temp: PathBuf) -> FetchedFile {
    let ap = match pointer(engine.store(), file).await {
        Ok(Some(ap)) => ap,
        Ok(None) => return FetchedFile::Gone,
        Err(e) => {
            debug_log::logf(format_args!("attachment: store read failed: {e}"));
            return FetchedFile::Failed;
        }
    };
    let bytes = match download(engine, &ap).await {
        Ok(bytes) => bytes,
        Err(failure) => return failure,
    };
    let to = temp.clone();
    let written = tokio::task::spawn_blocking(move || write_temp(&bytes, &to)).await;
    match written.map_err(std::io::Error::other).and_then(|w| w) {
        Ok(()) => FetchedFile::Here {
            temp,
            name: pointer_dest_name(&ap),
            id: receive::attachment_id(&ap),
            content_type: ap.content_type().to_string(),
        },
        Err(e) => {
            debug_log::logf(format_args!("attachment: not written: {e}"));
            FetchedFile::Failed
        }
    }
}

/// What `file` is fetched by, from the message as presage stored it. `None`
/// if that is gone: deleted, or never stored.
async fn pointer(
    store: &SqliteStore,
    file: &FileRef,
) -> Result<Option<proto::AttachmentPointer>, SqliteStoreError> {
    let sender = ServiceId::parse_from_service_id_string(&file.sender);
    let (Some(sender), Ok(at)) = (sender, u64::try_from(file.timestamp_ms)) else {
        return Ok(None);
    };
    let thread = store.thread_for_sender_and_timestamp(&sender, at).await?;
    let Some(thread) = thread else {
        return Ok(None);
    };
    let message = store.message(&thread, at).await?;
    let message = message.filter(|m| {
        m.metadata.sender == sender
            && m.metadata.client_timestamp.timestamp_millis() == file.timestamp_ms
    });
    let dm = message.as_ref().and_then(|m| data_message(&m.body));
    let mut shown = dm.into_iter().flat_map(receive::shown_attachments);
    let found = shown.find(|(position, _)| *position == file.position);
    Ok(found.map(|(_, ap)| ap.clone()))
}

/// How siggy's temporary files start. No received file gets such a name.
const TEMP_START: &str = ".siggy-";
const TEMP_END: &str = ".part";

/// How those of this account start. The siggy of another account may be
/// running, and use the same directory.
fn temp_start(store_file: &Path) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    store_file.hash(&mut hasher);
    format!("{TEMP_START}{:016x}-", hasher.finish())
}

pub(super) fn temp_file(
    download_dir: &Path,
    store_file: &Path,
    id: impl std::fmt::Display,
) -> PathBuf {
    download_dir.join(format!("{}{id}{TEMP_END}", temp_start(store_file)))
}

/// Delete what a siggy that was killed left in the download directory.
fn remove_leftovers(download_dir: &Path, start: &str) {
    let files = std::fs::read_dir(download_dir).into_iter().flatten();
    for file in files.flatten() {
        let name = file.file_name();
        let is_ours = name
            .to_str()
            .is_some_and(|name| name.starts_with(start) && name.ends_with(TEMP_END));
        if is_ours && file.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

fn write_temp(bytes: &[u8], temp: &Path) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(dir) = temp.parent() {
        create_download_dir(dir)?;
    }
    let _ = std::fs::remove_file(temp);
    let mut file = create_new(temp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    written.inspect_err(|_| {
        let _ = std::fs::remove_file(temp);
    })
}

/// Save downloaded bytes, by way of `temp`, in its directory, via the shared
/// #793 placement rules.
fn save_bytes(bytes: &[u8], name: &str, id: &str, temp: &Path) -> Option<Saved> {
    if let Err(e) = write_temp(bytes, temp) {
        debug_log::logf(format_args!("attachment: not written: {e}"));
        return None;
    }
    let (_, local_path, created_by_siggy) = place_download(temp, name, id, temp.parent()?);
    Some(Saved {
        local_path: local_path?,
        created_by_siggy,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use chrono::DateTime;
    use presage::libsignal_service::content::{Content, Metadata, ServiceError};
    use presage::libsignal_service::protocol::Aci;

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

    /// A file named like siggy's temporary ones would be deleted as one.
    #[test]
    fn a_senders_file_never_gets_the_name_of_a_temporary_one() {
        let store = Path::new("/acct/store.sqlite");
        let ours = temp_file(Path::new(""), store, 7);
        let ours = ours.to_str().unwrap();
        assert!(ours.starts_with(&temp_start(store)));
        let name = pointer_dest_name(&pointer(Some(ours), "image/png", "cdnkey12"));
        assert_eq!(name, format!("_{ours}"));
    }

    /// What presage reports when the server answers with `status`.
    pub(in crate::backend::native) async fn http_error(
        status: u16,
    ) -> presage::Error<SqliteStoreError> {
        use presage::libsignal_service::configuration::{Endpoint, SignalServers};
        use presage::libsignal_service::push_service::{HttpAuthOverride, PushService};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let answer = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request).await.unwrap();
            let head = format!("HTTP/1.1 {status} x\r\ncontent-length: 0\r\n\r\n");
            socket.write_all(head.as_bytes()).await.unwrap();
            socket
        };
        let service = PushService::new(SignalServers::Staging, None, "test");
        let endpoint = Endpoint::Absolute(url.parse().unwrap());
        let auth = HttpAuthOverride::Unidentified;
        let request = service.request(Default::default(), endpoint, auth);
        let (response, _socket) = tokio::join!(request.unwrap().send(), answer);
        let e = response.unwrap().error_for_status().unwrap_err();
        presage::Error::ServiceError(ServiceError::Http(e))
    }

    #[tokio::test]
    async fn only_what_is_final_ends_the_attempts() {
        use presage::Error;
        use presage::libsignal_service::attachment_cipher::AttachmentCipherError;
        let bad_key = <[u8; 64]>::try_from(&[0u8; 3][..]).unwrap_err();
        let no_id = ServiceError::InvalidFrame { reason: "no id" };
        let slow = ServiceError::Timeout { reason: "slow" };
        let cases: Vec<(Error<SqliteStoreError>, FetchedFile)> = vec![
            (http_error(404).await, FetchedFile::Gone),
            (http_error(403).await, FetchedFile::Failed),
            (http_error(500).await, FetchedFile::Failed),
            (Error::UnexpectedAttachmentChecksum, FetchedFile::Damaged),
            (AttachmentCipherError::MacError.into(), FetchedFile::Damaged),
            (bad_key.into(), FetchedFile::Damaged),
            (no_id.into(), FetchedFile::Damaged),
            (slow.into(), FetchedFile::Failed),
            (std::io::Error::other("reset").into(), FetchedFile::Failed),
        ];
        for (e, expected) in cases {
            assert_eq!(failure(&e), expected, "{e:?}");
        }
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
        let temp = downloads.join("temp");
        show_sticker(message, &sticker, &ap, b"webp", &temp);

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
        let other = save_bytes(b"other", STICKER_FILE, "../../stickerkey", &temp).unwrap();
        let other = std::path::PathBuf::from(other.local_path);
        assert_eq!(other.parent(), Some(&*downloads));
        assert_eq!(std::fs::read_dir(&downloads).unwrap().count(), 2);
    }

    /// Without the picture the placeholder stays, and nobody waits for a
    /// file from signal-cli.
    #[tokio::test]
    async fn a_sticker_that_cannot_be_fetched_keeps_its_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        // An empty store: opening works, loading a registered manager fails,
        // so the download can't happen.
        let store = dir.path().join("acct").join("store.sqlite");
        let downloads = dir.path().join("downloads");
        let item = sticker_item(Some("\u{1F389}"), None);
        let mut events = receive::map_received(&item, OWN_ACI, &NoopResolver);
        assert!(only_message(&events).missing_sticker.is_some());
        let identities = Arc::new(Identities::open(&store));
        fetch_sticker(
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
        let temp = dir.path().join("temp");
        let saved = save_bytes(b"jpeg", "photo.jpg", "cdnkey12345678", &temp).unwrap();
        let dest = dir.path().join("photo.jpg");
        assert_eq!(saved.local_path, dest.to_string_lossy());
        assert!(saved.created_by_siggy);
        assert_eq!(std::fs::read(&dest).unwrap(), b"jpeg");
        assert!(!temp.exists());
    }

    /// #793 + #787: a clash with a different file gets its own suffixed
    /// file (ours to delete later); the existing file is left alone.
    #[test]
    fn save_bytes_name_clash_gets_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("secret.pdf");
        std::fs::write(&existing, b"user's own").unwrap();

        let temp = dir.path().join("temp");
        let saved = save_bytes(b"attacker", "secret.pdf", "cdnkey12345678", &temp).unwrap();

        let own = dir.path().join("secret-12345678.pdf");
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
        let temp = dir.path().join("temp");
        let first = save_bytes(b"same", "a.jpg", "cdnkey12345678", &temp).unwrap();
        let again = save_bytes(b"same", "a.jpg", "cdnkey12345678", &temp).unwrap();
        assert_eq!(first.local_path, again.local_path);
        assert!(first.created_by_siggy);
        assert!(!again.created_by_siggy);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
