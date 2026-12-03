//! The connection during the handshake: a buffered reader and the write half of one stream.
//! Split from the start so the session loop can take both halves without losing buffered bytes;
//! a TLS upgrade (VeNCrypt) re-joins them, wraps the stream and splits it again.
//!
//! Every network wait of the handshake goes through the deadline methods of [`Io`]
//! ([`STEP_TIMEOUT`] per step): a server that accepts the connection and then never speaks must
//! end the attempt with `Timeout` instead of hanging. Waits for the user (trust, credentials)
//! are not network waits and never go through here.

use std::future::Future;
use std::io;
use std::time::Duration;

use redesk_core::session::Transport;
use tokio::io::{AsyncWriteExt, ReadHalf, WriteHalf, split};

use crate::error::{Result, VncError};
use crate::wire::WireReader;

pub type Stream = Box<dyn Transport>;
pub type StreamReader = WireReader<ReadHalf<Stream>>;
pub type StreamWriter = WriteHalf<Stream>;

/// Deadline of one network step of the handshake.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(20);

/// Runs a network step under `limit`; expiry is an `Io(TimedOut)` error (mapped to `Timeout`).
pub async fn within<T>(limit: Duration, step: impl Future<Output = Result<T>>) -> Result<T> {
    match tokio::time::timeout(limit, step).await {
        Ok(r) => r,
        Err(_) => Err(VncError::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            "the server did not answer in time",
        ))),
    }
}

pub struct Io {
    pub r: StreamReader,
    pub w: StreamWriter,
    /// Deadline per network step.
    pub step_timeout: Duration,
}

impl std::fmt::Debug for Io {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Io").finish_non_exhaustive()
    }
}

impl Io {
    pub fn new(stream: Stream) -> Self {
        Self::with_timeout(stream, STEP_TIMEOUT)
    }

    pub fn with_timeout(stream: Stream, step_timeout: Duration) -> Self {
        let (r, w) = split(stream);
        Self {
            r: WireReader::new(r),
            w,
            step_timeout,
        }
    }

    pub async fn u8(&mut self) -> Result<u8> {
        within(self.step_timeout, self.r.u8()).await
    }

    pub async fn u16(&mut self) -> Result<u16> {
        within(self.step_timeout, self.r.u16()).await
    }

    pub async fn u32(&mut self) -> Result<u32> {
        within(self.step_timeout, self.r.u32()).await
    }

    pub async fn read_exact(&mut self, buf: &mut [u8]) -> Result<()> {
        within(self.step_timeout, self.r.read_exact(buf)).await
    }

    pub async fn bytes(&mut self, len: usize, cap: usize, what: &str) -> Result<Vec<u8>> {
        within(self.step_timeout, self.r.bytes(len, cap, what)).await
    }

    pub async fn skip(&mut self, n: usize) -> Result<()> {
        within(self.step_timeout, self.r.skip(n)).await
    }

    /// Writes `bytes` and flushes (handshake messages are small and the peer waits for them).
    pub async fn send(&mut self, bytes: &[u8]) -> Result<()> {
        let w = &mut self.w;
        within(self.step_timeout, async {
            w.write_all(bytes).await?;
            w.flush().await?;
            Ok(())
        })
        .await
    }

    /// Takes the whole stream back for a TLS upgrade. Fails when the server already sent bytes
    /// the reader holds (they would be lost).
    pub fn into_stream(self) -> Result<Stream> {
        let read = self.r.into_inner_checked()?;
        Ok(read.unsplit(self.w))
    }
}
