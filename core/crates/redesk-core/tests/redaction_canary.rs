//! No canary may reach disk through logging. One test per process: the global tracing
//! subscriber and the panic hook can only be installed once.

use std::path::Path;

use redesk_core::logging::{self, LogConfig, PanicHookConfig, redact};
use redesk_core::settings::LogLevel;
use redesk_secrets::SecretString;
use uuid::Uuid;

#[derive(Debug)]
#[allow(dead_code)] // fields are read only through Debug, which is the point
struct Credentials {
    user: String,
    pw: SecretString,
    /// Keyboard-interactive answers.
    answers: Vec<SecretString>,
}

fn read_all(dir: &Path) -> String {
    let mut out = String::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        out.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    out
}

#[test]
fn canary_never_reaches_the_log_directory() {
    let canary = format!("CANARY-{}", Uuid::new_v4());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("logs");

    let guard = logging::init(&LogConfig::new(&dir, LogLevel::Info)).unwrap();
    // Fallback dir == log dir so a leak through either path is caught.
    logging::install_panic_hook(PanicHookConfig::new(&dir, dir.join("dumps")));

    // 1. Sensitive field names.
    tracing::info!(password = %canary, "field password");
    tracing::info!(passphrase = canary.as_str(), "field passphrase");
    tracing::warn!(token = ?canary, answer = canary.as_str(), clipboard = canary.as_str(), "other fields");
    tracing::info!(Cookie = canary.as_str(), "mixed case");
    // 2. key=value inside free text and inside a non-sensitive field.
    tracing::info!("retry with token={canary} now");
    tracing::info!(detail = format!("password: {canary}"), "detail");
    // 3. Value-level: Secret in a Debug struct, and the explicit wrapper.
    let creds = Credentials {
        user: "alice".into(),
        pw: SecretString::from(canary.clone()),
        answers: vec![
            SecretString::from(canary.clone()),
            SecretString::from(canary.clone()),
        ],
    };
    tracing::info!(?creds, "secret type");
    tracing::info!(note = ?redact(&canary), "wrapper");
    // 3b. Debug-escaped quoted values with spaces, tab separators (review M2 bypasses).
    let spaced = format!("password=\"{canary} TAILWORD\" end");
    tracing::info!(detail = ?spaced, "debug escaped");
    tracing::info!(detail = ?format!("{spaced:?}"), "double debug escaped");
    tracing::info!("tab separated password\t= {canary} end");
    tracing::info!(detail = format!("token\t:\t{canary}"), "tab detail");
    // 4. Panic payload in a spawned thread.
    let payload = format!("login failed password=\"{canary} TAILWORD\"");
    let handle = std::thread::Builder::new()
        .name("canary-thread".into())
        .spawn(move || {
            let r = std::panic::catch_unwind(|| panic!("{payload}"));
            assert!(r.is_err());
        })
        .unwrap();
    handle.join().unwrap();

    // Prove the pipeline ran, then flush and scan.
    tracing::info!(marker = "alive", "done");
    drop(guard);
    let text = read_all(&dir);
    assert!(
        text.contains("alive"),
        "log pipeline wrote nothing: {text:?}"
    );
    assert!(text.contains("panic"), "panic was not logged: {text:?}");
    assert!(
        text.contains("canary-thread"),
        "thread name missing: {text:?}"
    );
    assert!(text.contains("[REDACTED]"));
    assert!(!text.contains(&canary), "canary leaked:\n{text}");
    assert!(!text.contains("CANARY-"), "canary prefix leaked:\n{text}");
    assert!(!text.contains("TAILWORD"), "secret tail leaked:\n{text}");
}

/// Child half of the stderr test: installs the hook and panics with a canary payload.
/// Ignored so it only runs when the parent test launches it explicitly.
#[test]
#[ignore = "child process of panic_hook_never_prints_the_canary_to_stderr"]
fn stderr_child_panics_with_canary() {
    // `--include-ignored` (CI integration job) also runs this directly: only act when the parent
    // test launched it with the env set.
    let (Ok(canary), Ok(dir)) = (
        std::env::var("REDESK_TEST_CANARY"),
        std::env::var("REDESK_TEST_DIR"),
    ) else {
        return;
    };
    logging::install_panic_hook(PanicHookConfig::new(&dir, Path::new(&dir).join("dumps")));
    let payload = format!("login failed password=\"{canary} TAILWORD\"");
    let r = std::panic::catch_unwind(|| panic!("{payload}"));
    assert!(r.is_err());
}

/// M3: the std default hook prints the raw payload to stderr; ours must not be chained.
#[test]
fn panic_hook_never_prints_the_canary_to_stderr() {
    let canary = format!("CANARY-{}", Uuid::new_v4());
    let tmp = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "stderr_child_panics_with_canary",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("REDESK_TEST_CANARY", &canary)
        .env("REDESK_TEST_DIR", tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "child failed: {out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stderr.contains("panic at"),
        "no redacted line on stderr: {stderr}"
    );
    assert!(stderr.contains("[REDACTED]"), "{stderr}");
    for stream in [&stderr, &stdout] {
        assert!(
            !stream.contains(&canary),
            "canary on a console stream:\n{stream}"
        );
        assert!(
            !stream.contains("TAILWORD"),
            "secret tail on a console stream:\n{stream}"
        );
    }
    let log = read_all(tmp.path());
    assert!(log.contains("[REDACTED]") && !log.contains(&canary) && !log.contains("TAILWORD"));
}
