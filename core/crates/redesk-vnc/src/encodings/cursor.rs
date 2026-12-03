//! Cursor pseudo-encoding (-239). The rect's x/y are the hotspot, width/height the cursor size.
//! Payload: `width * height` server pixels (4 bytes, BGRX) then a bitmask of `ceil(width/8)`
//! bytes per row (MSB first, 1 = opaque). Output is BGRA with premultiplied alpha; because the
//! mask is binary, transparent pixels become all zero and opaque ones keep their colour.
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use std::sync::Arc;

use redesk_core::session::PointerUpdate;
use tokio::io::AsyncRead;

use super::RectHeader;
use crate::error::{Result, VncError};
use crate::limits::Limits;
use crate::wire::WireReader;

pub async fn decode<R: AsyncRead + Unpin>(
    r: &mut WireReader<R>,
    header: RectHeader,
    limits: &Limits,
) -> Result<PointerUpdate> {
    let (width, height) = (u32::from(header.width), u32::from(header.height));
    if width == 0 || height == 0 {
        // Servers hide the cursor with an empty one; there is no payload.
        return Ok(PointerUpdate::Hidden);
    }
    if width > limits.max_cursor_side || height > limits.max_cursor_side {
        return Err(VncError::limit(format!(
            "cursor {width}x{height} above cap {}",
            limits.max_cursor_side
        )));
    }
    let (w, h) = (width as usize, height as usize);
    let mut pixels = vec![0u8; w * h * 4];
    r.read_exact(&mut pixels).await?;
    let mask_row = w.div_ceil(8);
    let mut mask = vec![0u8; mask_row * h];
    r.read_exact(&mut mask).await?;

    for (row_px, row_mask) in pixels
        .chunks_exact_mut(w * 4)
        .zip(mask.chunks_exact(mask_row))
    {
        for (x, px) in row_px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let opaque = row_mask
                .get(x / 8)
                .is_some_and(|b| (b >> (7 - x % 8)) & 1 != 0);
            let [b, g, red, _] = *px;
            *px = if opaque { [b, g, red, 0xFF] } else { [0; 4] };
        }
    }
    Ok(PointerUpdate::Bitmap {
        width,
        height,
        // A hotspot outside the image is clamped rather than fatal: servers do send those.
        hot_x: u32::from(header.x).min(width - 1),
        hot_y: u32::from(header.y).min(height - 1),
        bgra: Arc::from(pixels),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::encodings::ids;

    fn header(x: u16, y: u16, w: u16, h: u16) -> RectHeader {
        RectHeader {
            x,
            y,
            width: w,
            height: h,
            encoding: ids::CURSOR,
        }
    }

    #[tokio::test]
    async fn mask_selects_opaque_pixels() {
        // 3x2: pixels (1..), mask row0 = 101, row1 = 010.
        let mut data = Vec::new();
        for i in 1..=6u8 {
            data.extend_from_slice(&[i, i + 10, i + 20, 0]);
        }
        data.extend_from_slice(&[0b1010_0000, 0b0100_0000]);
        let mut r = WireReader::new(&data[..]);
        let got = decode(&mut r, header(1, 1, 3, 2), &Limits::default())
            .await
            .unwrap();
        let PointerUpdate::Bitmap {
            width,
            height,
            hot_x,
            hot_y,
            bgra,
        } = got
        else {
            panic!("{got:?}")
        };
        assert_eq!((width, height, hot_x, hot_y), (3, 2, 1, 1));
        let px: Vec<&[u8]> = bgra.chunks(4).collect();
        assert_eq!(px[0], &[1, 11, 21, 255]);
        assert_eq!(px[1], &[0, 0, 0, 0]);
        assert_eq!(px[2], &[3, 13, 23, 255]);
        assert_eq!(px[3], &[0, 0, 0, 0]);
        assert_eq!(px[4], &[5, 15, 25, 255]);
        assert_eq!(px[5], &[0, 0, 0, 0]);
    }

    #[tokio::test]
    async fn empty_cursor_hides_and_reads_nothing() {
        let mut r = WireReader::new(&[][..]);
        assert_eq!(
            decode(&mut r, header(0, 0, 0, 0), &Limits::default())
                .await
                .unwrap(),
            PointerUpdate::Hidden
        );
        assert_eq!(
            decode(&mut r, header(0, 0, 5, 0), &Limits::default())
                .await
                .unwrap(),
            PointerUpdate::Hidden
        );
    }

    #[tokio::test]
    async fn width_not_multiple_of_8_and_hotspot_clamp() {
        let w = 9usize;
        let mut data = vec![7u8; w * 4];
        data.extend_from_slice(&[0xFF, 0x80]); // 2 mask bytes per row
        let mut r = WireReader::new(&data[..]);
        let got = decode(&mut r, header(500, 500, 9, 1), &Limits::default())
            .await
            .unwrap();
        let PointerUpdate::Bitmap {
            hot_x, hot_y, bgra, ..
        } = got
        else {
            panic!()
        };
        assert_eq!((hot_x, hot_y), (8, 0));
        assert!(bgra.chunks(4).all(|p| p == [7, 7, 7, 255]));
    }

    #[tokio::test]
    async fn limits_and_truncation() {
        let limits = Limits {
            max_cursor_side: 16,
            ..Limits::default()
        };
        let mut r = WireReader::new(&[][..]);
        assert!(matches!(
            decode(&mut r, header(0, 0, 17, 1), &limits).await,
            Err(VncError::Limit(_))
        ));
        let mut r = WireReader::new(&[0u8; 7][..]);
        assert!(decode(&mut r, header(0, 0, 2, 1), &limits).await.is_err());
        let mut r = WireReader::new(&[0u8; 8][..]);
        assert!(
            decode(&mut r, header(0, 0, 2, 1), &limits).await.is_err(),
            "mask missing"
        );
    }
}
