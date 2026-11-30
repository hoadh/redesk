//! Process-wide Tokio runtime shared by all sessions.

use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};

use tokio::runtime::{Builder, Runtime};
use tokio::task::{JoinError, JoinHandle};

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// Returns the shared multi-threaded runtime, creating it on first use.
///
/// # Panics
/// Only if the OS refuses to create worker threads at startup (unrecoverable).
pub fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .thread_name("redesk-tokio")
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("failed to start the redesk Tokio runtime")
    })
}

/// A spawned task that is aborted when this handle is dropped before completion. Exported async
/// functions await it, so a foreign caller dropping the future also stops the work.
#[derive(Debug)]
pub struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort(); // no-op if already finished
    }
}

impl<T> Future for AbortOnDrop<T> {
    type Output = Result<T, JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx)
    }
}

/// Spawns `fut` on the shared runtime; see [`AbortOnDrop`].
pub fn spawn_abort_on_drop<F>(fut: F) -> AbortOnDrop<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    AbortOnDrop(runtime().spawn(fut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn dropping_the_handle_aborts_the_task() {
        let finished = Arc::new(AtomicBool::new(false));
        let f = finished.clone();
        let handle = spawn_abort_on_drop(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            f.store(true, Ordering::SeqCst);
        });
        drop(handle);
        std::thread::sleep(Duration::from_millis(400));
        assert!(!finished.load(Ordering::SeqCst));
    }
}
