//! Panic containment for code that the foreign side or the OS calls into.
//!
//! Rule (ADR 0002): a panic must never unwind across an `extern "system"` boundary, out of a
//! COM method, or silently kill a worker thread. Wrap such entry points in [`guard`] (returns a
//! fallback value) or spawn workers with [`spawn_guarded`] (reports the panic to the caller).

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread::{Builder, JoinHandle};

/// Renders a panic payload as text for logs. Never includes secrets: payloads are our own messages.
pub fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// Runs `f`; on panic logs it under `context` and returns `fallback`.
///
/// `AssertUnwindSafe` is deliberate: callers return `fallback` and treat their state as faulted.
pub fn guard<R>(context: &str, fallback: R, f: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            tracing::error!(context, panic = %panic_message(payload.as_ref()), "panic contained");
            fallback
        }
    }
}

/// Spawns a named thread whose body runs under [`catch_unwind`]; `on_panic` runs on that thread
/// with the panic message (e.g. to mark a presenter as faulted). Joining never re-panics.
pub fn spawn_guarded<F, P>(name: &str, body: F, on_panic: P) -> std::io::Result<JoinHandle<()>>
where
    F: FnOnce() + Send + 'static,
    P: FnOnce(String) + Send + 'static,
{
    let thread_name = name.to_owned();
    Builder::new().name(thread_name.clone()).spawn(move || {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(body)) {
            let message = panic_message(payload.as_ref());
            tracing::error!(thread = %thread_name, panic = %message, "thread panic contained");
            // The reporter itself must not take the thread down.
            let _ = catch_unwind(AssertUnwindSafe(|| on_panic(message)));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn guard_returns_value_or_fallback() {
        assert_eq!(guard("ok", 0, || 7), 7);
        assert_eq!(guard("boom", -1, || panic!("expected test panic")), -1);
    }

    #[test]
    fn spawn_guarded_reports_panic_message() {
        let (tx, rx) = mpsc::channel();
        let handle = spawn_guarded(
            "guard-test",
            || panic!("worker died"),
            move |m| {
                tx.send(m).unwrap();
            },
        )
        .unwrap();
        handle.join().expect("join must not re-panic");
        assert_eq!(rx.recv().unwrap(), "worker died");
    }
}
