//! Text round trips through the real Windows clipboard.
//!
//! These tests write to the machine clipboard. They are serialised by `ClipboardSession` (a
//! global mutex) and restore the user's previous text afterwards.
#![cfg(windows)]

mod clipboard_support;

use std::sync::Arc;

use clipboard_support::{
    ClipboardSession, CountingSink, clear_clipboard, read_text, wait_until, write_other_app,
};
use platform_windows::clipboard::{ClipboardBridge, ClipboardConfig, ClipboardError};
use redesk_core::ids::SessionId;
use redesk_secrets::SecretString;

fn secret(text: &str) -> SecretString {
    SecretString::from(text.to_owned())
}

fn start(max_text_chars: usize) -> ClipboardBridge {
    clear_clipboard();
    ClipboardBridge::start(ClipboardConfig { max_text_chars }).expect("bridge starts")
}

#[test]
fn remote_text_lands_on_local_clipboard_unicode_intact() {
    let _cb = ClipboardSession::begin();
    let bridge = start(ClipboardConfig::default().max_text_chars);
    let session = SessionId::next();
    bridge.attach_session(session, Arc::new(CountingSink::default()));
    bridge.set_focused(Some(session));

    for text in [
        "plain ascii",
        "line one\r\nline two\r\n",
        "h\u{e9}llo \u{4e16}\u{754c} \u{3053}\u{3093}\u{306b}\u{3061}\u{306f}",
        "emoji \u{1F642} family \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} flag \u{1F1EF}\u{1F1F5}",
    ] {
        bridge
            .set_text_from_session(session, &secret(text))
            .expect("focused write accepted");
        assert_eq!(read_text().as_deref(), Some(text));
    }
}

#[test]
fn unfocused_session_cannot_write_local_clipboard() {
    let _cb = ClipboardSession::begin();
    let bridge = start(1024);
    let (focused, background) = (SessionId::next(), SessionId::next());
    bridge.attach_session(focused, Arc::new(CountingSink::default()));
    bridge.attach_session(background, Arc::new(CountingSink::default()));
    bridge.set_focused(Some(focused));
    write_other_app("untouched", &[]);

    let err = bridge
        .set_text_from_session(background, &secret("evil"))
        .unwrap_err();
    assert!(matches!(err, ClipboardError::NotFocused), "{err}");
    bridge.set_focused(None);
    let err = bridge
        .set_text_from_session(focused, &secret("evil"))
        .unwrap_err();
    assert!(matches!(err, ClipboardError::NotFocused), "{err}");
    assert_eq!(read_text().as_deref(), Some("untouched"));
}

#[test]
fn size_cap_applies_in_both_directions() {
    let _cb = ClipboardSession::begin();
    let bridge = start(16);
    let sink = Arc::new(CountingSink::default());
    let session = SessionId::next();
    bridge.attach_session(session, sink.clone());
    bridge.set_focused(Some(session));

    // Remote -> local: exactly at the cap passes, one over is refused and not written.
    let at_cap = "a".repeat(16);
    bridge
        .set_text_from_session(session, &secret(&at_cap))
        .expect("at cap");
    assert_eq!(read_text().as_deref(), Some(at_cap.as_str()));
    let err = bridge
        .set_text_from_session(session, &secret(&"b".repeat(17)))
        .unwrap_err();
    assert!(
        matches!(err, ClipboardError::TooLarge { chars: 17, max: 16 }),
        "{err}"
    );
    assert_eq!(read_text().as_deref(), Some(at_cap.as_str()));

    // Local -> remote: oversized text is never announced or answered (not truncated).
    let before = bridge.updates_processed();
    write_other_app(&"c".repeat(17), &[]);
    wait_until("oversized change processed", || {
        bridge.updates_processed() > before
    });
    assert_eq!(sink.count(), 0);
    assert!(bridge.text_for_session(session).is_none());

    write_other_app(&"d".repeat(16), &[]);
    wait_until("at-cap text announced", || sink.count() == 1);
    let text = bridge
        .text_for_session(session)
        .expect("answered to focused session");
    assert_eq!(text.expose(), &"d".repeat(16));
}

#[test]
fn local_text_round_trips_to_the_focused_session() {
    let _cb = ClipboardSession::begin();
    let bridge = start(1024);
    let sink = Arc::new(CountingSink::default());
    let session = SessionId::next();
    bridge.attach_session(session, sink.clone());
    bridge.set_focused(Some(session));

    let text = "copy \u{1F680} \u{4e2d}\u{6587}";
    write_other_app(text, &[]);
    wait_until("announcement", || sink.count() == 1);
    assert_eq!(
        bridge.text_for_session(session).expect("text").expose(),
        text
    );
}

#[test]
fn core_clipboard_adapter_is_focus_bound() {
    let _cb = ClipboardSession::begin();
    let bridge = start(1024);
    let (a, b) = (SessionId::next(), SessionId::next());
    let (clip_a, clip_b) = (bridge.session_clipboard(a), bridge.session_clipboard(b));
    bridge.attach_session(a, Arc::new(CountingSink::default()));
    bridge.attach_session(b, Arc::new(CountingSink::default()));
    bridge.set_focused(Some(a));

    clip_a.set_text(secret("from a"));
    assert_eq!(read_text().as_deref(), Some("from a"));
    clip_b.set_text(secret("from b"));
    assert_eq!(
        read_text().as_deref(),
        Some("from a"),
        "background write ignored"
    );

    let before = bridge.updates_processed();
    write_other_app("local", &[]);
    wait_until("change processed", || bridge.updates_processed() > before);
    assert_eq!(clip_a.get_text().expect("focused answer").expose(), "local");
    assert!(clip_b.get_text().is_none(), "background gets no data");
}
