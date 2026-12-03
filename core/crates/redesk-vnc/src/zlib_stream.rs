//! Persistent zlib inflate stream with a hard output bound (ZRLE: one stream per session; Tight:
//! four, each with its own reset bit). Pure Rust (flate2 with the miniz_oxide backend).
//!
//! Servers flush each rectangle with a sync flush, so the dictionary and bit state carry on to the
//! next rectangle. A decode error leaves the stream in an unknown state: callers treat every error
//! as fatal for the session (no resync).
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use flate2::{Decompress, FlushDecompress, Status};

use crate::error::{Result, VncError};

/// First growth step of the output buffer (it then doubles, capped by the caller's limit).
const MIN_GROW: usize = 64 * 1024;
/// A retained output buffer above this is released after use so one huge rect does not pin memory.
const RETAIN_MAX: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct ZlibStream {
    inflater: Decompress,
    /// Output scratch, reused between rectangles. `len()` is capacity-in-use, not the data size.
    out: Vec<u8>,
}

impl Default for ZlibStream {
    fn default() -> Self {
        Self::new()
    }
}

impl ZlibStream {
    pub fn new() -> Self {
        Self {
            inflater: Decompress::new(true),
            out: Vec::new(),
        }
    }

    /// Starts a fresh zlib stream (Tight reset bits).
    pub fn reset(&mut self) {
        self.inflater.reset(true);
    }

    /// Releases the output scratch when it grew past `RETAIN_MAX`. Decoders call this once they
    /// are done with the slice returned by `inflate`, so a huge rect does not pin memory (Tight
    /// has four streams) until the next rect.
    pub fn trim(&mut self) {
        if self.out.capacity() > RETAIN_MAX {
            self.out = Vec::new();
        }
    }

    /// Bytes currently allocated for output scratch.
    #[cfg(test)]
    pub(crate) fn scratch_capacity(&self) -> usize {
        self.out.capacity()
    }

    /// Inflates one sync-flushed chunk. The whole `input` is consumed, the output must not exceed
    /// `limit` bytes (`Limit` error: zlib bomb / lying server). Returns the inflated bytes.
    pub fn inflate(&mut self, input: &[u8], limit: usize) -> Result<&[u8]> {
        self.trim();
        let filled = self.run(input, limit)?;
        self.out
            .get(..filled)
            .ok_or_else(|| VncError::protocol("zlib output bookkeeping"))
    }

    /// Like [`Self::inflate`] but the output must be exactly `expected` bytes.
    pub fn inflate_exact(&mut self, input: &[u8], expected: usize) -> Result<&[u8]> {
        let out = self.inflate(input, expected)?;
        if out.len() != expected {
            return Err(VncError::protocol(format!(
                "zlib data inflated to {} bytes, expected {expected}",
                out.len()
            )));
        }
        Ok(out)
    }

    fn run(&mut self, input: &[u8], limit: usize) -> Result<usize> {
        let mut in_pos = 0usize;
        let mut filled = 0usize;
        loop {
            if filled == self.out.len() && self.out.len() < limit {
                let grown = self.out.len().saturating_mul(2).max(MIN_GROW).min(limit);
                self.out.resize(grown, 0);
            }
            let cap_end = self.out.len().min(limit);
            let at_limit = filled >= limit;
            let before_in = self.inflater.total_in();
            let before_out = self.inflater.total_out();
            let rest = input.get(in_pos..).unwrap_or_default();
            let status = if at_limit {
                // Probe: any further output byte is excess. One byte of scratch is enough.
                let mut probe = [0u8; 1];
                let status = self
                    .inflater
                    .decompress(rest, &mut probe, FlushDecompress::Sync);
                let produced = self.inflater.total_out() - before_out;
                if produced > 0 {
                    return Err(VncError::limit(format!("zlib output above limit {limit}")));
                }
                status
            } else {
                let dst = self.out.get_mut(filled..cap_end).unwrap_or_default();
                let status = self.inflater.decompress(rest, dst, FlushDecompress::Sync);
                filled += (self.inflater.total_out() - before_out) as usize;
                status
            };
            let consumed = (self.inflater.total_in() - before_in) as usize;
            in_pos += consumed;
            let status = status.map_err(|e| VncError::protocol(format!("zlib: {e}")))?;
            if status == Status::StreamEnd {
                return Err(VncError::protocol("zlib stream ended inside a rectangle"));
            }
            let produced_now = self.inflater.total_out() - before_out;
            if in_pos >= input.len() && (at_limit || filled < cap_end) {
                // Input drained and the output buffer had room left: nothing is pending.
                return Ok(filled);
            }
            if consumed == 0 && produced_now == 0 {
                return Err(VncError::protocol("zlib: no progress (trailing garbage)"));
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) mod tests {
    use flate2::{Compress, Compression, FlushCompress};

    use super::*;

    /// Test-side persistent compressor producing sync-flushed chunks like a VNC server.
    pub(crate) struct Deflater(Compress);

    impl Deflater {
        pub(crate) fn new() -> Self {
            Self(Compress::new(Compression::default(), true))
        }

        pub(crate) fn chunk(&mut self, data: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(data.len() + 64);
            let start = self.0.total_in();
            loop {
                let done = (self.0.total_in() - start) as usize;
                self.0
                    .compress_vec(&data[done..], &mut out, FlushCompress::Sync)
                    .unwrap();
                if (self.0.total_in() - start) as usize == data.len() && out.len() < out.capacity()
                {
                    break;
                }
                out.reserve(1024);
            }
            out
        }
    }

    #[test]
    fn exact_roundtrip_with_persistent_dictionary() {
        let mut enc = Deflater::new();
        let mut dec = ZlibStream::new();
        let a: Vec<u8> = (0..5000u32).map(|i| (i % 7) as u8).collect();
        let b: Vec<u8> = (0..3000u32).map(|i| (i % 5) as u8).collect();
        let ca = enc.chunk(&a);
        let cb = enc.chunk(&b);
        assert_eq!(dec.inflate_exact(&ca, a.len()).unwrap(), &a[..]);
        assert_eq!(dec.inflate_exact(&cb, b.len()).unwrap(), &b[..]);
    }

    #[test]
    fn large_output_grows_past_first_step() {
        let mut enc = Deflater::new();
        let mut dec = ZlibStream::new();
        let data: Vec<u8> = (0..1_000_000u32)
            .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
            .collect();
        let c = enc.chunk(&data);
        assert_eq!(dec.inflate_exact(&c, data.len()).unwrap(), &data[..]);
    }

    #[test]
    fn empty_chunk_gives_empty_output() {
        let mut dec = ZlibStream::new();
        assert!(dec.inflate(&[], 10).unwrap().is_empty());
        assert!(dec.inflate_exact(&[], 1).is_err());
    }

    #[test]
    fn excess_output_is_a_limit_error() {
        let mut enc = Deflater::new();
        let mut dec = ZlibStream::new();
        let c = enc.chunk(&[1u8; 100]);
        assert!(matches!(dec.inflate_exact(&c, 99), Err(VncError::Limit(_))));
    }

    #[test]
    fn short_output_is_a_protocol_error() {
        let mut enc = Deflater::new();
        let mut dec = ZlibStream::new();
        let c = enc.chunk(&[1u8; 100]);
        assert!(matches!(
            dec.inflate_exact(&c, 101),
            Err(VncError::Protocol(_))
        ));
    }

    #[test]
    fn zlib_bomb_is_stopped_at_the_limit() {
        let mut enc = Deflater::new();
        let mut dec = ZlibStream::new();
        // 64 MiB of zeros compresses to ~64 KiB.
        let bomb = enc.chunk(&vec![0u8; 64 * 1024 * 1024]);
        assert!(bomb.len() < 200_000);
        assert!(matches!(
            dec.inflate(&bomb, 1024 * 1024),
            Err(VncError::Limit(_))
        ));
    }

    #[test]
    fn trim_releases_oversized_scratch() {
        let mut enc = Deflater::new();
        let mut dec = ZlibStream::new();
        let big = RETAIN_MAX + 1024;
        let c = enc.chunk(&vec![0u8; big]);
        assert_eq!(dec.inflate_exact(&c, big).unwrap().len(), big);
        assert!(dec.scratch_capacity() > RETAIN_MAX);
        dec.trim();
        assert_eq!(dec.scratch_capacity(), 0);
        // Small scratch is kept for reuse.
        let c = enc.chunk(&[1u8; 100]);
        dec.inflate_exact(&c, 100).unwrap();
        let cap = dec.scratch_capacity();
        dec.trim();
        assert_eq!(dec.scratch_capacity(), cap);
    }

    #[test]
    fn garbage_is_an_error() {
        let mut dec = ZlibStream::new();
        assert!(dec.inflate(&[0xFF; 32], 100).is_err());
    }

    #[test]
    fn reset_starts_a_new_stream() {
        let mut enc1 = Deflater::new();
        let mut dec = ZlibStream::new();
        let c1 = enc1.chunk(b"hello hello hello hello");
        assert_eq!(
            dec.inflate_exact(&c1, 23).unwrap(),
            b"hello hello hello hello"
        );
        let mut enc2 = Deflater::new();
        let c2 = enc2.chunk(b"second stream");
        dec.reset();
        assert_eq!(dec.inflate_exact(&c2, 13).unwrap(), b"second stream");
    }

    #[test]
    fn trailing_bytes_after_limit_are_consumed_or_rejected() {
        let mut enc = Deflater::new();
        let mut dec = ZlibStream::new();
        // The sync marker after the data must be consumed so the next chunk stays aligned.
        let a = enc.chunk(b"abc");
        let b = enc.chunk(b"defg");
        assert_eq!(dec.inflate_exact(&a, 3).unwrap(), b"abc");
        assert_eq!(dec.inflate_exact(&b, 4).unwrap(), b"defg");
    }
}
