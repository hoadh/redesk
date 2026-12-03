//! CopyRect: the payload is the source position; the copy may overlap its destination.
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use redesk_core::session::Rect;
use tokio::io::AsyncRead;

use crate::error::Result;
use crate::framebuffer::Framebuffer;
use crate::wire::WireReader;

pub async fn decode<R: AsyncRead + Unpin>(
    r: &mut WireReader<R>,
    rect: Rect,
    fb: &mut Framebuffer,
) -> Result<()> {
    let src_x = u32::from(r.u16().await?);
    let src_y = u32::from(r.u16().await?);
    fb.copy_rect(src_x, src_y, rect)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::limits::Limits;

    #[tokio::test]
    async fn copies_overlapping_and_rejects_bad_source() {
        let mut fb = Framebuffer::new(4, 1, &Limits::default()).unwrap();
        fb.put_pixels_bgrx(
            Rect {
                x: 0,
                y: 0,
                width: 4,
                height: 1,
            },
            &[1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0],
        )
        .unwrap();
        let rect = Rect {
            x: 1,
            y: 0,
            width: 3,
            height: 1,
        };
        let mut r = WireReader::new(&[0u8, 0, 0, 0][..]);
        decode(&mut r, rect, &mut fb).await.unwrap();
        let got: Vec<u8> = (0..4).map(|x| fb.pixel(x, 0).unwrap()[0]).collect();
        assert_eq!(got, vec![1, 1, 2, 3]);

        let mut r = WireReader::new(&[0u8, 2, 0, 0][..]);
        assert!(
            decode(&mut r, rect, &mut fb).await.is_err(),
            "source runs past the edge"
        );
        let mut r = WireReader::new(&[0u8, 0][..]);
        assert!(
            decode(&mut r, rect, &mut fb).await.is_err(),
            "truncated payload"
        );
    }
}
