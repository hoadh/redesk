//! Raw encoding: `width * height` server pixels, 4 bytes each (BGRX in our pixel format).
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use redesk_core::session::Rect;
use tokio::io::AsyncRead;

use crate::error::Result;
use crate::framebuffer::Framebuffer;
use crate::wire::WireReader;

/// Rows are streamed in batches of about this many bytes: no allocation from rect size.
const BATCH: usize = 256 * 1024;

pub async fn decode<R: AsyncRead + Unpin>(
    r: &mut WireReader<R>,
    rect: Rect,
    fb: &mut Framebuffer,
    scratch: &mut Vec<u8>,
) -> Result<()> {
    let row_bytes = rect.width as usize * 4;
    if row_bytes == 0 || rect.height == 0 {
        return Ok(());
    }
    let rows_per_batch = (BATCH / row_bytes).max(1) as u32;
    let mut done = 0u32;
    while done < rect.height {
        let rows = rows_per_batch.min(rect.height - done);
        scratch.resize(row_bytes * rows as usize, 0);
        r.read_exact(scratch).await?;
        let part = Rect {
            x: rect.x,
            y: rect.y + done,
            width: rect.width,
            height: rows,
        };
        fb.put_pixels_bgrx(part, scratch)?;
        done += rows;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::limits::Limits;

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[tokio::test]
    async fn draws_pixels_and_forces_opaque() {
        let mut fb = Framebuffer::new(4, 4, &Limits::default()).unwrap();
        let data: &[u8] = &[1, 2, 3, 0, 4, 5, 6, 9, 7, 8, 9, 0, 10, 11, 12, 0];
        let mut r = WireReader::new(data);
        decode(&mut r, rect(1, 1, 2, 2), &mut fb, &mut Vec::new())
            .await
            .unwrap();
        assert_eq!(fb.pixel(1, 1), Some([1, 2, 3, 0xFF]));
        assert_eq!(fb.pixel(2, 1), Some([4, 5, 6, 0xFF]));
        assert_eq!(fb.pixel(1, 2), Some([7, 8, 9, 0xFF]));
        assert_eq!(fb.pixel(2, 2), Some([10, 11, 12, 0xFF]));
        assert_eq!(fb.pixel(0, 0), Some([0, 0, 0, 0xFF]));
    }

    #[tokio::test]
    async fn multi_batch_rect_and_short_stream() {
        // 3000 px wide rows: several rows per batch boundary exercised with 100 rows.
        let mut fb = Framebuffer::new(3000, 100, &Limits::default()).unwrap();
        let data: Vec<u8> = (0..3000 * 100 * 4).map(|i| (i % 251) as u8).collect();
        let mut r = WireReader::new(&data[..]);
        decode(&mut r, rect(0, 0, 3000, 100), &mut fb, &mut Vec::new())
            .await
            .unwrap();
        assert_eq!(fb.pixel(0, 99).unwrap()[0], data[99 * 3000 * 4]);
        let mut r = WireReader::new(&data[..data.len() - 1]);
        let err = decode(&mut r, rect(0, 0, 3000, 100), &mut fb, &mut Vec::new()).await;
        assert!(err.is_err());
    }

    #[tokio::test]
    async fn empty_rect_reads_nothing() {
        let mut fb = Framebuffer::new(2, 2, &Limits::default()).unwrap();
        let mut r = WireReader::new(&[][..]);
        decode(&mut r, rect(0, 0, 0, 2), &mut fb, &mut Vec::new())
            .await
            .unwrap();
    }
}
