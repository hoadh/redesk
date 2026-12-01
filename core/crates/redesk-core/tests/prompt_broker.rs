//! Prompt broker: validation, cancellation, timeouts and concurrency.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use redesk_core::ErrorCode;
use redesk_core::ids::{PromptId, SessionId};
use redesk_core::prompt::{
    CredentialField, CredentialsPrompt, CredentialsReason, KeyboardInteractiveItem,
    KeyboardInteractivePrompt, Prompt, PromptBroker, PromptRequest, PromptResponse, PromptSink,
    ServerText,
};
use redesk_core::trust::UserChoice;
use redesk_secrets::SecretString;

#[derive(Default)]
struct Recorder {
    raised: Mutex<Vec<PromptRequest>>,
    closed: Mutex<Vec<PromptId>>,
}

impl PromptSink for Recorder {
    fn prompt_raised(&self, request: PromptRequest) {
        self.raised.lock().unwrap().push(request);
    }
    fn prompt_closed(&self, _session: SessionId, id: PromptId) {
        self.closed.lock().unwrap().push(id);
    }
}

fn setup() -> (PromptBroker, Arc<Recorder>) {
    let rec = Arc::new(Recorder::default());
    (PromptBroker::new(rec.clone()), rec)
}

fn creds() -> Prompt {
    Prompt::Credentials(CredentialsPrompt {
        username: "alice".into(),
        fields: vec![CredentialField::Password],
        reason: CredentialsReason::Missing,
    })
}

fn kbd(n: usize) -> Prompt {
    Prompt::KeyboardInteractive(KeyboardInteractivePrompt {
        instructions: ServerText::sanitize("Use your token"),
        prompts: (0..n)
            .map(|i| KeyboardInteractiveItem {
                text: ServerText::sanitize(&format!("Q{i}")),
                echo: false,
            })
            .collect(),
    })
}

fn password(text: &str) -> PromptResponse {
    PromptResponse::Credentials {
        username: "alice".into(),
        password: Some(SecretString::from(text.to_owned())),
        domain: None,
        save: false,
    }
}

/// Waits (bounded) until the sink saw `n` prompts, returns the last request.
async fn wait_raised(rec: &Recorder, n: usize) -> PromptRequest {
    for _ in 0..200 {
        {
            let raised = rec.raised.lock().unwrap();
            if raised.len() >= n {
                return raised[n - 1].clone();
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("prompt {n} never raised");
}

#[tokio::test]
async fn ask_and_respond_round_trip() {
    let (broker, rec) = setup();
    let session = SessionId::next();
    let b = broker.clone();
    let task = tokio::spawn(async move { b.ask(session, creds()).await });
    let req = wait_raised(&rec, 1).await;
    assert_eq!(req.session, session);
    assert_eq!(broker.pending_count(), 1);

    broker
        .respond(req.id, session, password("CANARY-pw"))
        .unwrap();
    let PromptResponse::Credentials { password, .. } = task.await.unwrap().unwrap() else {
        panic!("wrong response")
    };
    assert_eq!(password.unwrap().expose(), "CANARY-pw");
    assert_eq!(broker.pending_count(), 0);
    assert!(
        rec.closed.lock().unwrap().is_empty(),
        "answered prompts are not 'closed'"
    );
}

#[tokio::test]
async fn wrong_session_is_rejected_and_prompt_stays_pending() {
    let (broker, rec) = setup();
    let (owner, intruder) = (SessionId::next(), SessionId::next());
    let b = broker.clone();
    let task = tokio::spawn(async move { b.ask(owner, creds()).await });
    let req = wait_raised(&rec, 1).await;

    let err = broker.respond(req.id, intruder, password("x")).unwrap_err();
    assert_eq!(err.code(), ErrorCode::InvalidInput);
    assert_eq!(broker.pending_count(), 1);
    assert!(!task.is_finished());

    broker.respond(req.id, owner, password("ok")).unwrap();
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn wrong_kind_and_wrong_shape_are_rejected_but_stay_pending() {
    let (broker, rec) = setup();
    let session = SessionId::next();
    let b = broker.clone();
    let task = tokio::spawn(async move { b.ask(session, kbd(2)).await });
    let req = wait_raised(&rec, 1).await;

    for bad in [
        password("x"),
        PromptResponse::Trust(UserChoice::Accept),
        PromptResponse::Ack,
        PromptResponse::KeyboardInteractive(vec![SecretString::from("one".to_owned())]),
    ] {
        let err = broker.respond(req.id, session, bad).unwrap_err();
        assert_eq!(err.code(), ErrorCode::InvalidInput);
    }
    assert_eq!(broker.pending_count(), 1);

    let ok = PromptResponse::KeyboardInteractive(vec![
        SecretString::from("a".to_owned()),
        SecretString::from("b".to_owned()),
    ]);
    broker.respond(req.id, session, ok).unwrap();
    assert!(
        matches!(task.await.unwrap().unwrap(), PromptResponse::KeyboardInteractive(v) if v.len() == 2)
    );
}

#[tokio::test]
async fn unknown_and_already_answered_ids_are_not_found() {
    let (broker, rec) = setup();
    let session = SessionId::next();
    let err = broker
        .respond(PromptId::from_raw(999_999), session, PromptResponse::Ack)
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::NotFound);

    let b = broker.clone();
    let task = tokio::spawn(async move {
        b.ask(session, Prompt::Message(ServerText::sanitize("hi")))
            .await
    });
    let req = wait_raised(&rec, 1).await;
    broker
        .respond(req.id, session, PromptResponse::Ack)
        .unwrap();
    task.await.unwrap().unwrap();
    let again = broker
        .respond(req.id, session, PromptResponse::Ack)
        .unwrap_err();
    assert_eq!(again.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn declined_is_valid_for_every_prompt_kind() {
    let (broker, rec) = setup();
    let session = SessionId::next();
    let b = broker.clone();
    let task = tokio::spawn(async move { b.ask(session, kbd(1)).await });
    let req = wait_raised(&rec, 1).await;
    broker
        .respond(req.id, session, PromptResponse::Declined)
        .unwrap();
    assert!(matches!(
        task.await.unwrap().unwrap(),
        PromptResponse::Declined
    ));
}

#[tokio::test]
async fn cancel_session_cancels_only_its_prompts() {
    let (broker, rec) = setup();
    let (a, b_sess) = (SessionId::next(), SessionId::next());
    let (b1, b2, b3) = (broker.clone(), broker.clone(), broker.clone());
    let t1 = tokio::spawn(async move { b1.ask(a, creds()).await });
    let t2 = tokio::spawn(async move { b2.ask(a, kbd(1)).await });
    let t3 = tokio::spawn(async move { b3.ask(b_sess, creds()).await });
    wait_raised(&rec, 3).await;

    assert_eq!(broker.cancel_session(a), 2);
    assert_eq!(t1.await.unwrap().unwrap_err().code(), ErrorCode::Cancelled);
    assert_eq!(t2.await.unwrap().unwrap_err().code(), ErrorCode::Cancelled);
    assert!(!t3.is_finished());
    assert_eq!(broker.pending_count(), 1);
    assert_eq!(rec.closed.lock().unwrap().len(), 2);

    assert_eq!(broker.cancel_session(a), 0);
    broker.cancel_session(b_sess);
    assert_eq!(t3.await.unwrap().unwrap_err().code(), ErrorCode::Cancelled);
}

#[tokio::test]
async fn dropping_the_ask_future_removes_the_pending_entry() {
    let (broker, rec) = setup();
    let session = SessionId::next();
    let b = broker.clone();
    let task = tokio::spawn(async move { b.ask(session, creds()).await });
    let req = wait_raised(&rec, 1).await;
    task.abort();
    let _ = task.await;
    assert_eq!(broker.pending_count(), 0);
    assert_eq!(rec.closed.lock().unwrap().as_slice(), &[req.id]);
    // a late answer finds nothing
    assert_eq!(
        broker
            .respond(req.id, session, password("x"))
            .unwrap_err()
            .code(),
        ErrorCode::NotFound
    );
}

#[tokio::test(start_paused = true)]
async fn ask_timeout_times_out_and_cleans_up() {
    let (broker, rec) = setup();
    let session = SessionId::next();
    let err = broker
        .ask_timeout(session, creds(), Duration::from_secs(30))
        .await
        .unwrap_err();
    assert_eq!(err.code(), ErrorCode::Timeout);
    assert_eq!(broker.pending_count(), 0);
    assert_eq!(rec.closed.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn ask_timeout_returns_answer_when_given_in_time() {
    let (broker, rec) = setup();
    let session = SessionId::next();
    let b = broker.clone();
    let task = tokio::spawn(async move {
        b.ask_timeout(session, creds(), Duration::from_secs(30))
            .await
    });
    let req = wait_raised(&rec, 1).await;
    broker.respond(req.id, session, password("p")).unwrap();
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn trust_prompts_expect_trust_choices() {
    use redesk_core::profile::model::Protocol;
    use redesk_core::trust::{Fingerprint, TrustDecision, TrustEndpoint};
    let (broker, rec) = setup();
    let session = SessionId::next();
    let decision = TrustDecision::ConfirmFirstConnect {
        endpoint: TrustEndpoint::new(Protocol::Rdp, "h", 3389),
        fingerprint: Fingerprint::of_der(b"x"),
    };
    let prompt = Prompt::from_decision(decision).unwrap();
    let b = broker.clone();
    let task = tokio::spawn(async move { b.ask(session, prompt).await });
    let req = wait_raised(&rec, 1).await;
    assert!(broker.respond(req.id, session, password("x")).is_err());
    broker
        .respond(req.id, session, PromptResponse::Trust(UserChoice::Accept))
        .unwrap();
    assert!(matches!(
        task.await.unwrap().unwrap(),
        PromptResponse::Trust(UserChoice::Accept)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_concurrent_prompts_each_get_their_own_answer() {
    let (broker, rec) = setup();
    const N: usize = 64;
    let mut tasks = Vec::new();
    let sessions: Vec<SessionId> = (0..N).map(|_| SessionId::next()).collect();
    for (i, s) in sessions.iter().copied().enumerate() {
        let b = broker.clone();
        let prompt = Prompt::Passphrase {
            key_label: format!("key{i}"),
        };
        tasks.push(tokio::spawn(async move { (i, b.ask(s, prompt).await) }));
    }
    wait_raised(&rec, N).await;
    let requests: Vec<PromptRequest> = rec.raised.lock().unwrap().clone();
    let mut handles = Vec::new();
    for req in requests {
        let b = broker.clone();
        handles.push(tokio::spawn(async move {
            let Prompt::Passphrase { key_label } = &req.prompt else {
                panic!()
            };
            let answer =
                PromptResponse::Passphrase(SecretString::from(format!("answer-{key_label}")));
            b.respond(req.id, req.session, answer).unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    for t in tasks {
        let (i, res) = t.await.unwrap();
        let PromptResponse::Passphrase(p) = res.unwrap() else {
            panic!()
        };
        assert_eq!(p.expose(), &format!("answer-key{i}"));
    }
    assert_eq!(broker.pending_count(), 0);
}
