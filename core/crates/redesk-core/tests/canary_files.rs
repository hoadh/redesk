//! Extended canary: secrets that flow through a full loopback session (saved password, typed
//! password, key passphrase, keyboard-interactive answer, token, clipboard text) must not appear
//! in any file the app writes: profiles, trusted-certs, settings, state, logs.
//! One test per process: the global tracing subscriber can only be installed once.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use redesk_core::events::Critical;
use redesk_core::ids::SessionId;
use redesk_core::local_state::LocalState;
use redesk_core::logging::{self, LogConfig};
use redesk_core::profile::{Profile, Protocol};
use redesk_core::prompt::{Prompt, PromptResponse};
use redesk_core::session::loopback::{
    AskStep, Event, Harness, HarnessOptions, LoopbackConfig, LoopbackConnector,
};
use redesk_core::session::{Clipboard, SavePolicy, SessionState};
use redesk_core::settings::{AppSettings, LogLevel};
use redesk_core::trust::UserChoice;
use redesk_secrets::{HostBinding, SecretField, SecretKey, SecretStore, SecretString};
use uuid::Uuid;

struct Canaries {
    saved_password: String,
    typed_password: String,
    passphrase: String,
    kbd_answer: String,
    token: String,
    clipboard: String,
}

fn canary() -> String {
    format!("CANARY-{}", Uuid::new_v4())
}

fn secret(text: &str) -> SecretString {
    SecretString::from(text.to_owned())
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// Answers every prompt of `id` with canaries until the session is connected.
async fn connect_answering(h: &mut Harness, id: SessionId, c: &Canaries) {
    loop {
        match h.next_event().await {
            Event::Critical(s, Critical::PromptRaised(req)) if s == id => {
                let response = match &req.prompt {
                    Prompt::Credentials(_) => PromptResponse::Credentials {
                        username: "alice".into(),
                        password: Some(secret(&c.typed_password)),
                        domain: None,
                        save: false,
                    },
                    Prompt::Passphrase { .. } => PromptResponse::Passphrase(secret(&c.passphrase)),
                    Prompt::KeyboardInteractive(k) => PromptResponse::KeyboardInteractive(
                        k.prompts.iter().map(|_| secret(&c.kbd_answer)).collect(),
                    ),
                    Prompt::Trust(_) | Prompt::ConfirmFirstConnect(_) => {
                        PromptResponse::Trust(UserChoice::Accept)
                    }
                    Prompt::Message(_) => PromptResponse::Ack,
                };
                h.manager.prompts().respond(req.id, id, response).unwrap();
            }
            Event::State(s, snap) if s == id && snap.state == SessionState::Connected => return,
            _ => {}
        }
    }
}

#[tokio::test]
async fn canaries_never_reach_any_file() {
    let c = Canaries {
        saved_password: canary(),
        typed_password: canary(),
        passphrase: canary(),
        kbd_answer: canary(),
        token: canary(),
        clipboard: canary(),
    };
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new(
        dir.path(),
        HarnessOptions {
            save_policy: SavePolicy::WhenPrompted,
            ..HarnessOptions::default()
        },
    );
    let guard = logging::init(&LogConfig::new(h.paths.logs_dir(), LogLevel::Debug)).unwrap();

    let mut cfg = LoopbackConfig::new(Protocol::Rdp);
    cfg.ask = vec![
        AskStep::Passphrase,
        AskStep::KeyboardInteractive { items: 2 },
    ];
    let connector = Arc::new(LoopbackConnector::new(cfg));
    let probe = connector.probe();
    h.manager.register_connector(connector);
    h.clipboard.set_text(secret(&c.clipboard));

    // Session 1: password comes from the vault. Session 2: typed at the prompt and saved.
    let saved: Profile = h.add_profile(Protocol::Rdp, "saved.test", "alice");
    let typed: Profile = h.add_profile(Protocol::Rdp, "typed.test", "alice");
    let binding = HostBinding::new(&saved.host, saved.port, &saved.username);
    let key = SecretKey::new(&saved.id.to_string(), SecretField::Password, &binding).unwrap();
    h.secrets
        .save_bound(&key, &secret(&c.saved_password))
        .unwrap();
    let token_key = SecretKey::new(&saved.id.to_string(), SecretField::Token, &binding).unwrap();
    h.secrets.set(&token_key, &secret(&c.token)).unwrap();
    tracing::info!(token = %c.token, "token in a log field");

    for profile in [&saved, &typed] {
        let id = h.manager.open(profile.id, h.frames.clone()).unwrap();
        connect_answering(&mut h, id, &c).await;
        h.manager.close(id).unwrap();
        h.finish(id).await;
    }

    // Prove the canaries really flowed through the session.
    let seen = probe.attempts();
    assert_eq!(seen[0].password.as_deref(), Some(c.saved_password.as_str()));
    assert_eq!(seen[1].password.as_deref(), Some(c.typed_password.as_str()));
    assert!(
        seen.iter()
            .all(|a| a.clipboard.as_deref() == Some(c.clipboard.as_str()))
    );
    assert_eq!(
        seen[0].answers,
        [
            c.passphrase.as_str(),
            c.kbd_answer.as_str(),
            c.kbd_answer.as_str()
        ]
    );
    // The typed password was saved to the vault (never to a file).
    let typed_binding = HostBinding::new(&typed.host, typed.port, &typed.username);
    let typed_key = SecretKey::new(&typed.id.to_string(), SecretField::Password, &typed_binding);
    let stored = h.secrets.get(&typed_key.unwrap()).unwrap().unwrap();
    assert_eq!(stored.expose(), &c.typed_password);

    // Make sure every kind of file exists before scanning.
    let (mut state, _) = LocalState::load_or_default(&h.paths.state_file()).unwrap();
    state.touch_connected(saved.id, 1);
    state.save(&h.paths.state_file()).unwrap();
    let (settings, _) = AppSettings::load_or_default(&h.paths.settings_file()).unwrap();
    settings.save(&h.paths.settings_file()).unwrap();

    let roaming = h.paths.roaming_dir().to_path_buf();
    let local = h.paths.local_dir().to_path_buf();
    let logs = h.paths.logs_dir();
    drop(h);
    drop(guard);

    let mut files = Vec::new();
    files_under(&roaming, &mut files);
    files_under(&local, &mut files);
    let names: Vec<String> = files
        .iter()
        .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    for expected in ["trusted-certs.toml", "settings.toml", "state.toml"] {
        // trusted-certs.toml only exists once something was pinned; the others were just written.
        if expected != "trusted-certs.toml" {
            assert!(
                names.iter().any(|n| n == expected),
                "{expected} missing in {names:?}"
            );
        }
    }
    assert!(
        files.iter().any(|f| f.starts_with(&logs)),
        "no log file written"
    );

    let mut log_text = String::new();
    for file in &files {
        let text = String::from_utf8_lossy(&std::fs::read(file).unwrap()).into_owned();
        assert!(
            !text.contains("CANARY-"),
            "canary leaked into {}:\n{text}",
            file.display()
        );
        if file.starts_with(&logs) {
            log_text.push_str(&text);
        }
    }
    assert!(
        log_text.contains("loopback connect"),
        "log pipeline wrote nothing: {log_text}"
    );
    assert!(log_text.contains("[REDACTED]"), "{log_text}");
}
