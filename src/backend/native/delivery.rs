//! Whom a send reached (#1008).
//!
//! A group message counts as sent once a single member got it, as with
//! signal-cli. Those it missed are named by conversation key.

use presage::libsignal_service::prelude::{MessageSenderError, ServiceError, Uuid};
use presage::libsignal_service::protocol::{ServiceId, SignalProtocolError};
use presage::store::ContentsStore as _;
use presage_store_sqlite::{SqliteStore, SqliteStoreError};

use super::identities::Held;
use super::send::without_ids;
use super::supervisor::contact_e164;
use crate::debug_log;
use crate::signal::types::{SendFailure, SendProblem, Undelivered};

pub(super) type SendError = presage::Error<SqliteStoreError>;

/// The result of each member of a group but us.
pub(super) type Results<T> = Vec<(ServiceId, Result<T, MessageSenderError>)>;

/// Why a send isn't a full success.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Missed {
    /// Everyone else of the `total` people has it.
    Some {
        undelivered: Vec<Undelivered>,
        total: usize,
    },
    Everyone(SendFailure),
}

fn problem(error: &MessageSenderError) -> SendProblem {
    match error {
        MessageSenderError::UntrustedIdentity { .. }
        | MessageSenderError::ProtocolError(SignalProtocolError::UntrustedIdentity(_)) => {
            SendProblem::Identity
        }
        MessageSenderError::ProofRequired { .. } => SendProblem::Captcha,
        MessageSenderError::NotFound { .. } => SendProblem::Unregistered,
        MessageSenderError::ServiceError(error) => service_problem(error),
        _ => SendProblem::Other,
    }
}

fn service_problem(error: &ServiceError) -> SendProblem {
    match error {
        ServiceError::SignalProtocolError(SignalProtocolError::UntrustedIdentity(_)) => {
            SendProblem::Identity
        }
        ServiceError::ProofRequiredError(_) => SendProblem::Captcha,
        ServiceError::RateLimitExceeded { .. } => SendProblem::RateLimit,
        ServiceError::UnregisteredRecipient => SendProblem::Unregistered,
        ServiceError::Timeout { .. }
        | ServiceError::SendError { .. }
        | ServiceError::IO(_)
        | ServiceError::WsError(_)
        | ServiceError::WsClosing { .. }
        | ServiceError::Http(_)
        | ServiceError::Grpc(_)
        | ServiceError::GrpcTransport(_) => SendProblem::Network,
        _ => SendProblem::Other,
    }
}

/// Whom the error is about, if it says so.
fn culprit(error: &SendError) -> Option<String> {
    let SendError::MessageSenderError(error) = error else {
        return None;
    };
    match &**error {
        MessageSenderError::UntrustedIdentity { address: id }
        | MessageSenderError::NotFound { service_id: id } => Some(id.service_id_string()),
        _ => None,
    }
}

/// Why nobody got it, the error being about `person`.
fn failure(error: &SendError, person: Option<String>) -> SendFailure {
    let problem = match error {
        SendError::MessageSenderError(error) => problem(error),
        SendError::ServiceError(error) => service_problem(error),
        _ => SendProblem::Other,
    };
    let text = match problem {
        // presage's text has the token in it.
        SendProblem::Captcha => "Signal asks for a captcha".to_string(),
        _ => without_ids(&error.to_string()),
    };
    // The text says more than that it is another problem.
    let known = problem != SendProblem::Other;
    SendFailure {
        error: Some(text),
        undelivered: known
            .then_some(Undelivered { person, problem })
            .into_iter()
            .collect(),
    }
}

/// Why a message to `people` is held (#1012). The text is for those requests
/// that have no names in their answer.
pub(super) async fn held(store: &SqliteStore, people: &[(Uuid, Held)]) -> Missed {
    let undelivered = people.iter().map(|(aci, why)| Undelivered {
        person: Some(aci.to_string()),
        problem: match why {
            Held::Changed => SendProblem::Identity,
            Held::Unknown => SendProblem::Unknown,
        },
    });
    let mut undelivered: Vec<_> = undelivered.collect();
    name_by_key(store, &mut undelivered).await;
    let text = match people.iter().any(|(_, why)| *why == Held::Changed) {
        true => "a safety number has changed, see /verify",
        false => "siggy can't read who you verified, see /verify",
    };
    Missed::Everyone(SendFailure {
        error: Some(text.to_string()),
        undelivered,
    })
}

/// Whether nobody got it because it is held for someone.
pub(super) fn is_held(sent: &Result<(), Missed>) -> bool {
    let holds = |missed: &Undelivered| {
        matches!(missed.problem, SendProblem::Identity | SendProblem::Unknown)
    };
    matches!(sent, Err(Missed::Everyone(why)) if why.undelivered.iter().any(holds))
}

/// How sending to the person with the conversation key `person` ended.
pub(super) fn to_person<T>(sent: Result<T, SendError>, person: &str) -> Result<(), Missed> {
    match sent {
        Ok(_) => Ok(()),
        Err(error) => Err(Missed::Everyone(failure(&error, Some(person.to_string())))),
    }
}

/// How sending to a group ended.
pub(super) async fn to_group<T>(
    store: &SqliteStore,
    sent: Result<Results<T>, SendError>,
) -> Result<(), Missed> {
    let results = match sent {
        Ok(results) => results,
        Err(error) => {
            let mut why = failure(&error, culprit(&error));
            name_by_key(store, &mut why.undelivered).await;
            return Err(Missed::Everyone(why));
        }
    };
    let total = results.len();
    let mut undelivered = Vec::new();
    for (id, result) in results {
        let Err(error) = result else { continue };
        let problem = problem(&error);
        if problem == SendProblem::Other {
            let text = without_ids(&error.to_string());
            debug_log::logf(format_args!("native group send: missed someone: {text}"));
        }
        let person = Some(id.service_id_string());
        undelivered.push(Undelivered { person, problem });
    }
    let everyone = total > 0 && undelivered.len() == total;
    if !everyone {
        // Groups keep members who left Signal. Every message would say so.
        undelivered.retain(|missed| missed.problem != SendProblem::Unregistered);
    }
    if undelivered.is_empty() {
        return Ok(());
    }
    name_by_key(store, &mut undelivered).await;
    if everyone {
        let error = Some("nobody else in the group could be reached".to_string());
        return Err(Missed::Everyone(SendFailure { error, undelivered }));
    }
    Err(Missed::Some { undelivered, total })
}

/// Turn uuids into conversation keys: the number, if the store knows it.
async fn name_by_key(store: &SqliteStore, undelivered: &mut [Undelivered]) {
    for missed in undelivered {
        let Some(id) = &missed.person else { continue };
        let Some(id) = ServiceId::parse_from_service_id_string(id) else {
            continue;
        };
        match store.contact_by_id(&id).await {
            Ok(contact) => {
                let number = contact.as_ref().and_then(contact_e164);
                missed.person = number.or(missed.person.take());
            }
            Err(e) => {
                let text = without_ids(&e.to_string());
                debug_log::logf(format_args!(
                    "native group send: contact read failed: {text}"
                ));
            }
        }
    }
}

/// For what counts as done once anyone has it, as with signal-cli.
pub(super) fn to_anyone(outcome: Result<(), Missed>) -> Result<(), String> {
    match outcome {
        Ok(()) | Err(Missed::Some { .. }) => Ok(()),
        Err(Missed::Everyone(why)) => Err(why.error.unwrap_or_default()),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::io;

    use presage::libsignal_service::protocol::Aci;
    use presage::libsignal_service::push_service::ProofRequired;

    use super::super::profiles::fixtures as fx;
    use super::super::receive_parity_tests::Who::{self, Alice, Carol};
    use super::*;

    pub(in super::super) fn id(who: Who) -> ServiceId {
        Aci::from(who.aci().parse::<Uuid>().unwrap()).into()
    }

    /// What the engine makes of `sent`, in a store that knows Alice's number.
    pub(in super::super) async fn outcome(
        sent: Result<Results<()>, SendError>,
    ) -> Result<(), Missed> {
        let dir = tempfile::tempdir().unwrap();
        let mut store = fx::open_store(dir.path()).await;
        let alice = fx::contact(Alice.aci(), Alice.number(), "Alice", None);
        fx::save_contact(&mut store, alice).await;
        to_group(&store, sent).await
    }

    pub(in super::super) fn offline() -> MessageSenderError {
        let reason = "closing";
        MessageSenderError::ServiceError(ServiceError::WsClosing { reason })
    }

    pub(in super::super) fn gone(who: Who) -> MessageSenderError {
        let service_id = id(who);
        MessageSenderError::NotFound { service_id }
    }

    fn untrusted(who: Who) -> MessageSenderError {
        let address = id(who);
        MessageSenderError::UntrustedIdentity { address }
    }

    fn captcha() -> MessageSenderError {
        MessageSenderError::ProofRequired {
            token: "the-token".to_string(),
            options: vec!["captcha".to_string()],
        }
    }

    fn missed(who: Who, problem: SendProblem) -> Undelivered {
        let person = Some(who.key().to_string());
        Undelivered { person, problem }
    }

    #[test]
    fn an_error_has_the_problem_signal_cli_would_name() {
        use ServiceError as Service;
        let limited = || Service::RateLimitExceeded { retry_after: None };
        let broken = || io::Error::from(io::ErrorKind::BrokenPipe);
        let proof = ProofRequired {
            token: "the-token".to_string(),
            options: Vec::new(),
        };
        let address = presage::libsignal_service::protocol::ProtocolAddress::new(
            Alice.aci().to_string(),
            1u32.try_into().unwrap(),
        );
        for (error, expected) in [
            (untrusted(Alice), SendProblem::Identity),
            (
                SignalProtocolError::UntrustedIdentity(address.clone()).into(),
                SendProblem::Identity,
            ),
            (
                Service::from(SignalProtocolError::UntrustedIdentity(address)).into(),
                SendProblem::Identity,
            ),
            (captcha(), SendProblem::Captcha),
            (
                Service::ProofRequiredError(proof).into(),
                SendProblem::Captcha,
            ),
            (limited().into(), SendProblem::RateLimit),
            (gone(Alice), SendProblem::Unregistered),
            (
                Service::UnregisteredRecipient.into(),
                SendProblem::Unregistered,
            ),
            (offline(), SendProblem::Network),
            (Service::IO(broken()).into(), SendProblem::Network),
            (
                Service::Timeout { reason: "slow" }.into(),
                SendProblem::Network,
            ),
            (
                Service::SendError {
                    reason: "closed".to_string(),
                }
                .into(),
                SendProblem::Network,
            ),
            // How sends fail offline: they go over gRPC.
            (
                Service::Grpc(Box::new(broken().into())).into(),
                SendProblem::Network,
            ),
            // One of their devices, not they.
            (Service::NotFoundError.into(), SendProblem::Other),
            (
                MessageSenderError::MaximumRetriesLimitExceeded,
                SendProblem::Other,
            ),
        ] {
            assert_eq!(problem(&error), expected, "{error}");
        }
    }

    #[tokio::test]
    async fn a_group_message_everyone_got_is_sent() {
        let everyone = vec![(id(Alice), Ok(())), (id(Carol), Ok(()))];
        assert_eq!(outcome(Ok(everyone)).await, Ok(()));
        // We are alone in it.
        assert_eq!(outcome(Ok(Vec::new())).await, Ok(()));
    }

    /// People go by number if it is known, else by uuid.
    #[tokio::test]
    async fn a_group_message_names_whom_it_missed() {
        for (who, error, problem) in [
            (Alice, offline(), SendProblem::Network),
            (Carol, untrusted(Carol), SendProblem::Identity),
            (
                Alice,
                MessageSenderError::NoMessagesToSend,
                SendProblem::Other,
            ),
        ] {
            let other = if who == Alice { Carol } else { Alice };
            let results = vec![(id(who), Err(error)), (id(other), Ok(()))];
            let expected = Missed::Some {
                undelivered: vec![missed(who, problem)],
                total: 2,
            };
            assert_eq!(outcome(Ok(results)).await, Err(expected));
        }
    }

    /// Groups keep members who left Signal. As with signal-cli, they count
    /// as members but aren't worth a warning at every message.
    #[tokio::test]
    async fn someone_who_left_signal_is_not_missed() {
        let results = vec![(id(Alice), Ok(())), (id(Carol), Err(gone(Carol)))];
        assert_eq!(outcome(Ok(results)).await, Ok(()));
        let results = vec![
            (id(Alice), Err(offline())),
            (id(Carol), Err(gone(Carol))),
            (id(Who::Me), Ok(())),
        ];
        let expected = Missed::Some {
            undelivered: vec![missed(Alice, SendProblem::Network)],
            total: 3,
        };
        assert_eq!(outcome(Ok(results)).await, Err(expected));
    }

    #[tokio::test]
    async fn a_group_message_nobody_got_has_failed() {
        // Nobody but us is on Signal any more: presage has no error for it.
        let results = vec![(id(Alice), Err(gone(Alice))), (id(Carol), Err(gone(Carol)))];
        let Err(Missed::Everyone(why)) = outcome(Ok(results)).await else {
            panic!("nobody has it");
        };
        let everyone = [Alice, Carol].map(|who| missed(who, SendProblem::Unregistered));
        assert_eq!(why.undelivered, everyone);
        assert!(why.error.is_some());

        // presage only returns the first error, which may say whose it is.
        for (error, person, problem) in [
            (
                untrusted(Alice),
                Some(Alice.key().to_string()),
                SendProblem::Identity,
            ),
            (offline(), None, SendProblem::Network),
        ] {
            let Err(Missed::Everyone(why)) = outcome(Err(error.into())).await else {
                panic!("nobody has it");
            };
            assert_eq!(why.undelivered, [Undelivered { person, problem }]);
            assert!(why.error.is_some());
        }
    }

    #[test]
    fn a_direct_message_says_why_it_failed() {
        assert_eq!(to_person(Ok("the content"), Alice.key()), Ok(()));
        for (error, problem) in [
            (offline(), SendProblem::Network),
            (gone(Alice), SendProblem::Unregistered),
            (captcha(), SendProblem::Captcha),
        ] {
            let Err(Missed::Everyone(why)) = to_person::<()>(Err(error.into()), Alice.key()) else {
                panic!("it failed");
            };
            assert_eq!(why.undelivered, [missed(Alice, problem)]);
        }
        // No connection to send it over.
        let error = SendError::ServiceError(ServiceError::WsClosing { reason: "closing" });
        let Err(Missed::Everyone(why)) = to_person::<()>(Err(error), Alice.key()) else {
            panic!("it failed");
        };
        assert_eq!(why.undelivered, [missed(Alice, SendProblem::Network)]);
    }

    /// The error's own text says more than "could not send it".
    #[tokio::test]
    async fn an_unknown_problem_keeps_the_errors_text() {
        let error = || SendError::from(MessageSenderError::MaximumRetriesLimitExceeded);
        let person = to_person::<()>(Err(error()), Alice.key());
        for failed in [person, outcome(Err(error())).await] {
            let Err(Missed::Everyone(why)) = failed else {
                panic!("it failed");
            };
            assert_eq!(why.undelivered, []);
            let text = why.error.unwrap();
            assert!(text.contains("maximum number of retries"), "{text}");
        }
    }

    /// They end up in the debug log.
    #[test]
    fn a_reason_has_no_ids_and_no_token() {
        for error in [untrusted(Carol), gone(Carol), captcha()] {
            let Err(Missed::Everyone(why)) = to_person::<()>(Err(error.into()), Carol.key()) else {
                panic!("it failed");
            };
            let text = why.error.unwrap();
            assert!(!text.is_empty());
            assert!(!text.contains(Carol.aci()), "{text}");
            assert!(!text.contains("the-token"), "{text}");
        }
    }

    #[test]
    fn what_anyone_got_is_done() {
        let undelivered = vec![missed(Alice, SendProblem::Network)];
        let total = 2;
        assert_eq!(to_anyone(Ok(())), Ok(()));
        assert_eq!(to_anyone(Err(Missed::Some { undelivered, total })), Ok(()));
        let why = SendFailure {
            error: Some("offline".to_string()),
            ..Default::default()
        };
        let failed = to_anyone(Err(Missed::Everyone(why)));
        assert_eq!(failed, Err("offline".to_string()));
    }
}
