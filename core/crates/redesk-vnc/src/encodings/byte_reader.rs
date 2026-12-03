//! Bounds-checked cursor over an already inflated (or already read) byte block. Decoders pull
//! everything through [`ByteReader::take`], so a lying length can only produce an error.
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use crate::error::{Result, VncError};

#[derive(Debug)]
pub struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    /// Next `n` bytes, or a `Protocol` error when the block ends first.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or_else(short)?;
        let out = self.buf.get(self.pos..end).ok_or_else(short)?;
        self.pos = end;
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8> {
        self.take(1)?.first().copied().ok_or_else(short)
    }

    /// A 3-byte pixel (ZRLE CPIXEL `[b, g, r]`, Tight TPIXEL `[r, g, b]`).
    pub fn px3(&mut self) -> Result<[u8; 3]> {
        self.take(3)?.try_into().map_err(|_| short())
    }

    /// Fails unless every byte was consumed.
    pub fn finish(&self) -> Result<()> {
        match self.remaining() {
            0 => Ok(()),
            n => Err(VncError::protocol(format!(
                "{n} unexpected trailing bytes in rect data"
            ))),
        }
    }
}

fn short() -> VncError {
    VncError::protocol("rect data ended early")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn takes_and_bounds() {
        let mut r = ByteReader::new(&[1, 2, 3, 4, 5]);
        assert_eq!(r.u8().unwrap(), 1);
        assert_eq!(r.px3().unwrap(), [2, 3, 4]);
        assert_eq!(r.remaining(), 1);
        assert!(r.finish().is_err());
        assert!(r.take(2).is_err());
        assert!(r.take(usize::MAX).is_err());
        assert_eq!(r.take(1).unwrap(), &[5]);
        r.finish().unwrap();
        assert!(r.u8().is_err());
    }
}
