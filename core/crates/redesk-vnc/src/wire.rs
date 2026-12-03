//! Buffered big-endian reader over the server stream. Every RFB integer is big-endian.
//!
//! Length-checked reads only: [`WireReader::bytes`] refuses a length above its cap *before*
//! allocating, so a hostile length field cannot trigger a huge allocation.

use tokio::io::{AsyncRead, AsyncReadExt, BufReader};

use crate::error::{Result, VncError};

/// Read buffer size. Large enough that a 4K Raw row is a handful of syscalls.
const BUFFER: usize = 64 * 1024;

#[derive(Debug)]
pub struct WireReader<R> {
    inner: BufReader<R>,
}

impl<R: AsyncRead + Unpin> WireReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            inner: BufReader::with_capacity(BUFFER, reader),
        }
    }

    pub async fn u8(&mut self) -> Result<u8> {
        Ok(self.inner.read_u8().await?)
    }

    pub async fn u16(&mut self) -> Result<u16> {
        Ok(self.inner.read_u16().await?)
    }

    pub async fn u32(&mut self) -> Result<u32> {
        Ok(self.inner.read_u32().await?)
    }

    pub async fn i32(&mut self) -> Result<i32> {
        Ok(self.inner.read_i32().await?)
    }

    pub async fn read_exact(&mut self, buf: &mut [u8]) -> Result<()> {
        self.inner.read_exact(buf).await?;
        Ok(())
    }

    /// Reads `len` bytes into a new buffer; fails with `Limit` when `len > cap`.
    pub async fn bytes(&mut self, len: usize, cap: usize, what: &str) -> Result<Vec<u8>> {
        if len > cap {
            return Err(VncError::limit(format!("{what}: {len} bytes > cap {cap}")));
        }
        let mut buf = vec![0; len];
        self.read_exact(&mut buf).await?;
        Ok(buf)
    }

    /// Discards `n` bytes (padding, ignored payloads) without allocating `n`.
    pub async fn skip(&mut self, mut n: usize) -> Result<()> {
        let mut scratch = [0u8; 4096];
        while n > 0 {
            let step = n.min(scratch.len());
            self.read_exact(&mut scratch[..step]).await?;
            n -= step;
        }
        Ok(())
    }

    /// Bytes already read from the stream but not consumed yet.
    pub fn buffered(&self) -> usize {
        self.inner.buffer().len()
    }

    /// Returns the stream for a TLS upgrade. Fails when the server already sent bytes past the
    /// point of the upgrade (they would be lost, and a server must wait for the ClientHello).
    pub fn into_inner_checked(self) -> Result<R> {
        if self.buffered() > 0 {
            return Err(VncError::protocol(
                "server sent data before the TLS handshake",
            ));
        }
        Ok(self.inner.into_inner())
    }

    pub fn get_mut(&mut self) -> &mut R {
        self.inner.get_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_big_endian_and_enforces_caps() {
        let data: &[u8] = &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 9, 9];
        let mut r = WireReader::new(data);
        assert_eq!(r.u8().await.unwrap(), 1);
        assert_eq!(r.u16().await.unwrap(), 0x0203);
        assert_eq!(r.u32().await.unwrap(), 0x0405_0607);
        assert!(matches!(r.bytes(5, 4, "x").await, Err(VncError::Limit(_))));
        assert_eq!(r.bytes(2, 4, "x").await.unwrap(), vec![9, 9]);
        assert!(matches!(r.u8().await, Err(VncError::Io(_))));
    }
}
