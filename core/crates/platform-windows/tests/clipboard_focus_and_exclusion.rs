//! Focus-only routing, exclusion markers, echo guard and shutdown ownership on the real
//! clipboard. Serialised and restored by `ClipboardSession`.
#![cfg(windows)]

mod clipboard_support;

use std::sync::Arc;
use std::time::Duration;

use clipboard_support::{
    ClipboardSession, CountingSink, Extra, clear_clipboard, every_format_has_data,
    owned_by_this_process, read_text, wait_until, write_other_app,
};
use platform_windows::clipboard::{ClipboardBridge, ClipboardConfig};
use redesk_core::ids::SessionId;
use redesk_secrets::SecretString;

const EXCLUDE_MONITOR: &str = "ExcludeClipboardContentFromMonitorProcessing";
const HISTORY: &str = "CanIncludeInClipboardHistory";
const VIEWER_IGNORE: &str = "Clipboard Viewer Ignore";

struct Rig {
    bridge: ClipboardBridge,
    a: SessionId,
    b: SessionId,
    sink_a: Arc<CountingSink>,
    sink_b: Arc<CountingSink>,
}

/// Bridge on an emptied clipboard with sessions `a` (focused) and `b` (background).
fn rig() -> Rig {
    clear_clipboard();
    let bridge = ClipboardBridge::start(ClipboardConfig::default()).expect("bridge starts");
    let (a, b) = (SessionId::next(), SessionId::next());
    let (sink_a, sink_b) = (
        Arc::new(CountingSink::default()),
        Arc::new(CountingSink::default()),
    );
    bridge.attach_session(a, sink_a.clone());
    bridge.attach_session(b, sink_b.clone());
    bridge.set_focused(Some(a));
    Rig {
        bridge,
        a,
        b,
        sink_a,
        sink_b,
    }
}

impl Rig {
    /// Writes as another app and waits until the bridge has fully processed the change.
    fn other_app_writes(&self, text: &str, extras: &[Extra<'_>]) {
        let before = self.bridge.updates_processed();
        write_other_app(text, extras);
        wait_until("change processed", || {
            self.bridge.updates_processed() > before
        });
    }
}

#[test]
fn only_the_focused_session_receives_announcements_and_data() {
    let _cb = ClipboardSession::begin();
    let r = rig();

    r.other_app_writes("first", &[]);
    assert_eq!((r.sink_a.count(), r.sink_b.count()), (1, 0));
    assert_eq!(
        r.bridge.text_for_session(r.a).expect("focused").expose(),
        "first"
    );
    assert!(
        r.bridge.text_for_session(r.b).is_none(),
        "background answered nothing"
    );

    // Focus change offers the last eligible text to the new session only.
    r.bridge.set_focused(Some(r.b));
    assert_eq!((r.sink_a.count(), r.sink_b.count()), (1, 1));
    assert!(r.bridge.text_for_session(r.a).is_none());
    assert_eq!(
        r.bridge
            .text_for_session(r.b)
            .expect("now focused")
            .expose(),
        "first"
    );

    r.other_app_writes("second", &[]);
    assert_eq!((r.sink_a.count(), r.sink_b.count()), (1, 2));

    // Nobody focused: nobody is told, nobody can read.
    r.bridge.set_focused(None);
    r.other_app_writes("third", &[]);
    assert_eq!((r.sink_a.count(), r.sink_b.count()), (1, 2));
    assert!(r.bridge.text_for_session(r.a).is_none() && r.bridge.text_for_session(r.b).is_none());

    // Detaching the focused session drops focus.
    r.bridge.set_focused(Some(r.a));
    assert_eq!(r.sink_a.count(), 2, "offered the unannounced third text");
    r.bridge.detach_session(r.a);
    r.other_app_writes("fourth", &[]);
    assert_eq!((r.sink_a.count(), r.sink_b.count()), (2, 2));
}

#[test]
fn excluded_content_is_never_forwarded() {
    let _cb = ClipboardSession::begin();
    let r = rig();
    r.other_app_writes("baseline", &[]);
    assert_eq!(r.sink_a.count(), 1);

    let cases: [(&str, Vec<Extra<'_>>); 4] = [
        ("monitor-excluded", vec![Extra::Marker(EXCLUDE_MONITOR)]),
        ("history-zero", vec![Extra::Dword(HISTORY, 0)]),
        ("viewer-ignore", vec![Extra::Marker(VIEWER_IGNORE)]),
        (
            "all-three",
            vec![
                Extra::Marker(EXCLUDE_MONITOR),
                Extra::Dword(HISTORY, 0),
                Extra::Marker(VIEWER_IGNORE),
            ],
        ),
    ];
    for (text, extras) in &cases {
        r.other_app_writes(text, extras);
        assert_eq!(r.sink_a.count(), 1, "{text}: announced");
        assert!(r.bridge.text_for_session(r.a).is_none(), "{text}: answered");
        // The excluded change also invalidates the older text, so focus changes offer nothing.
        r.bridge.set_focused(Some(r.b));
        r.bridge.set_focused(Some(r.a));
        assert_eq!(
            (r.sink_a.count(), r.sink_b.count()),
            (1, 0),
            "{text}: offered"
        );
    }

    // Controls: history DWORD of 1 is allowed, and plain text flows again afterwards.
    r.other_app_writes("history-one", &[Extra::Dword(HISTORY, 1)]);
    assert_eq!(r.sink_a.count(), 2);
    assert_eq!(
        r.bridge.text_for_session(r.a).expect("allowed").expose(),
        "history-one"
    );
}

#[test]
fn own_write_is_not_echoed_back() {
    let _cb = ClipboardSession::begin();
    let r = rig();
    r.other_app_writes("local original", &[]);
    assert_eq!(r.sink_a.count(), 1);

    let before = r.bridge.updates_processed();
    r.bridge
        .set_text_from_session(r.a, &SecretString::from("from remote".to_owned()))
        .expect("write accepted");
    wait_until("own change seen", || r.bridge.updates_processed() > before);
    std::thread::sleep(Duration::from_millis(200));

    assert_eq!(read_text().as_deref(), Some("from remote"));
    assert_eq!(r.sink_a.count(), 1, "echoed to the originating session");
    assert!(
        r.bridge.text_for_session(r.a).is_none(),
        "remote text re-exposed as local"
    );
    // Remote-origin text is not offered to another session on focus change either.
    r.bridge.set_focused(Some(r.b));
    assert_eq!(r.sink_b.count(), 0);
}

#[test]
fn shutdown_leaves_no_redesk_owned_clipboard_state() {
    let _cb = ClipboardSession::begin();
    let r = rig();
    r.bridge
        .set_text_from_session(r.a, &SecretString::from("owned by us".to_owned()))
        .expect("write accepted");
    assert!(
        owned_by_this_process(),
        "bridge window owns the clipboard while running"
    );
    assert!(
        every_format_has_data(),
        "remote text must be written as immediate data, never as a delayed-render format"
    );

    r.bridge.shutdown();
    assert!(
        !owned_by_this_process(),
        "owner window must be gone after shutdown"
    );
    // Immediate-render data stays usable for the user, with no delayed formats to dangle.
    assert_eq!(read_text().as_deref(), Some("owned by us"));

    // The listener is gone: later changes reach nobody, and a second shutdown is harmless.
    write_other_app("after shutdown", &[]);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(r.sink_a.count(), 0);
    assert_eq!(read_text().as_deref(), Some("after shutdown"));
    r.bridge.shutdown();
    assert!(
        r.bridge
            .set_text_from_session(r.a, &SecretString::from("x".to_owned()))
            .is_err()
    );
}

#[test]
fn platform_clipboard_scopes_each_session_and_notifies_only_the_focused_one() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let _cb = ClipboardSession::begin();
    clear_clipboard();
    let bridge = ClipboardBridge::start(ClipboardConfig::default()).expect("bridge starts");
    let platform = bridge.platform_clipboard();
    assert!(
        platform.get_text().is_none(),
        "the shared handle holds nothing"
    );

    let (focused, background) = (SessionId::next(), SessionId::next());
    let scoped = |id| platform.for_session(id).expect("per-session clipboard");
    let (a, b) = (scoped(focused), scoped(background));
    let counts = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
    for (clip, count) in [&a, &b].into_iter().zip(&counts) {
        let count = Arc::clone(count);
        clip.on_local_change(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
    }
    bridge.set_focused(Some(focused));
    write_other_app("copied locally", &[]);
    wait_until("focused session is notified", || {
        counts[0].load(Ordering::SeqCst) >= 1
    });
    assert_eq!(
        counts[1].load(Ordering::SeqCst),
        0,
        "background stays blind"
    );
    assert_eq!(
        a.get_text().map(|t| t.expose().clone()).as_deref(),
        Some("copied locally")
    );
    assert!(b.get_text().is_none());

    // Focus moves: the newly focused session is offered the last text.
    bridge.set_focused(Some(background));
    wait_until("newly focused session is notified", || {
        counts[1].load(Ordering::SeqCst) >= 1
    });

    // A reconnect replaces the clipboard of a session; dropping the old one must not unhook
    // the new one.
    let newer = scoped(background);
    let fresh = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&fresh);
    newer.on_local_change(Arc::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    }));
    drop(b);
    bridge.set_focused(Some(focused));
    bridge.set_focused(Some(background));
    wait_until("replacement clipboard keeps its subscription", || {
        fresh.load(Ordering::SeqCst) >= 1
    });
}
