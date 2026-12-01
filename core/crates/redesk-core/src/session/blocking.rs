//! Runs synchronous disk / OS-vault work off the shared Tokio workers.
//!
//! Credential Manager calls and trust-store writes (fsync, rename retries) can take milliseconds
//! to hundreds of milliseconds. Session tasks share a few runtime workers, so such calls must
//! never run inline: one slow write would stall the I/O of every other session (ADR 0002: disk
//! work goes to the blocking pool). If the awaiting session is cancelled the work still
//! completes (blocking tasks cannot be aborted) and its result is dropped; secrets inside it are
//! zeroized on drop.

use super::state::SessionError;

/// Runs `work` on the blocking pool and awaits it. A panic inside `work` becomes an internal
/// session error instead of unwinding into the driver.
///
/// `inline` (= `SessionManagerConfig::inline_blocking`, tests only) runs `work` on the calling
/// task instead. Paused-clock tests need it: Tokio auto-advances a paused clock whenever the
/// runtime looks idle and does not count pending `spawn_blocking` work, so virtual timers would
/// fire while the real blocking call is still running.
pub(super) async fn off_thread<T, F>(inline: bool, work: F) -> Result<T, SessionError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    if inline {
        return std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
            .map_err(|_| SessionError::internal("blocking task panicked"));
    }
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| SessionError::internal(format!("blocking task failed: {e}")))
}
