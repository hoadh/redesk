//! Runs file or lock-heavy work off the caller's thread so no exported call blocks the UI.

use redesk_core::RedeskError;

use crate::errors::CoreError;
use crate::runtime::runtime;

/// Runs `work` on Tokio's blocking pool and awaits it. Used by every exported `async fn` that
/// touches disk or a store lock held across disk writes. A foreign caller that abandons the
/// returned future does not cancel `work` (blocking tasks cannot be aborted): it completes and
/// its result is dropped.
pub async fn run_blocking<T, F>(work: F) -> Result<T, CoreError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, RedeskError> + Send + 'static,
{
    match runtime().spawn_blocking(work).await {
        Ok(result) => result.map_err(CoreError::from),
        Err(join) if join.is_panic() => Err(CoreError::internal("background task panicked")),
        Err(_) => Err(CoreError::from(RedeskError::Cancelled)),
    }
}
