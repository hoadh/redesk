//! Hextile (RFC 6143 §7.7.4): the rect is cut into 16x16 tiles, row-major. Each tile starts with
//! a sub-encoding mask. Background and foreground colours carry over from tile to tile inside one
//! rectangle (never across rectangles).
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use redesk_core::session::Rect;
use tokio::io::AsyncRead;

use crate::error::{Result, VncError};
use crate::framebuffer::Framebuffer;
use crate::wire::WireReader;

const RAW: u8 = 1;
const BACKGROUND_SPECIFIED: u8 = 2;
const FOREGROUND_SPECIFIED: u8 = 4;
const ANY_SUBRECTS: u8 = 8;
const SUBRECTS_COLOURED: u8 = 16;
const TILE: u32 = 16;

/// Server pixel `[b, g, r, x]` to the `[b, g, r]` the framebuffer takes.
fn bgr(px: [u8; 4]) -> [u8; 3] {
    let [b, g, r, _] = px;
    [b, g, r]
}

async fn read_px<R: AsyncRead + Unpin>(r: &mut WireReader<R>) -> Result<[u8; 3]> {
    let mut px = [0u8; 4];
    r.read_exact(&mut px).await?;
    Ok(bgr(px))
}

pub async fn decode<R: AsyncRead + Unpin>(
    r: &mut WireReader<R>,
    rect: Rect,
    fb: &mut Framebuffer,
    scratch: &mut Vec<u8>,
) -> Result<()> {
    let mut background = [0u8; 3];
    let mut foreground = [0u8; 3];
    let mut ty = 0;
    while ty < rect.height {
        let th = TILE.min(rect.height - ty);
        let mut tx = 0;
        while tx < rect.width {
            let tw = TILE.min(rect.width - tx);
            let tile = Rect {
                x: rect.x + tx,
                y: rect.y + ty,
                width: tw,
                height: th,
            };
            let sub = r.u8().await?;
            if sub & RAW != 0 {
                scratch.resize((tw * th * 4) as usize, 0);
                r.read_exact(scratch).await?;
                fb.put_pixels_bgrx(tile, scratch)?;
            } else {
                if sub & BACKGROUND_SPECIFIED != 0 {
                    background = read_px(r).await?;
                }
                if sub & FOREGROUND_SPECIFIED != 0 {
                    foreground = read_px(r).await?;
                }
                fb.fill_rect(tile, background)?;
                if sub & ANY_SUBRECTS != 0 {
                    subrects(
                        r,
                        sub & SUBRECTS_COLOURED != 0,
                        foreground,
                        tile,
                        fb,
                        scratch,
                    )
                    .await?;
                }
            }
            tx += TILE;
        }
        ty += TILE;
    }
    Ok(())
}

async fn subrects<R: AsyncRead + Unpin>(
    r: &mut WireReader<R>,
    coloured: bool,
    foreground: [u8; 3],
    tile: Rect,
    fb: &mut Framebuffer,
    scratch: &mut Vec<u8>,
) -> Result<()> {
    let count = usize::from(r.u8().await?);
    let each = if coloured { 6 } else { 2 };
    scratch.resize(count * each, 0);
    r.read_exact(scratch).await?;
    for chunk in scratch.chunks_exact(each) {
        let (colour, geom) = if coloured {
            match chunk {
                [b, g, rr, _, xy, wh] => ([*b, *g, *rr], [*xy, *wh]),
                _ => return Err(VncError::protocol("hextile subrect bookkeeping")),
            }
        } else {
            match chunk {
                [xy, wh] => (foreground, [*xy, *wh]),
                _ => return Err(VncError::protocol("hextile subrect bookkeeping")),
            }
        };
        let [xy, wh] = geom;
        let (x, y) = (u32::from(xy >> 4), u32::from(xy & 15));
        let (w, h) = (u32::from(wh >> 4) + 1, u32::from(wh & 15) + 1);
        if x + w > tile.width || y + h > tile.height {
            return Err(VncError::protocol(format!(
                "hextile subrect {x},{y} {w}x{h} outside {}x{} tile",
                tile.width, tile.height
            )));
        }
        fb.fill_rect(
            Rect {
                x: tile.x + x,
                y: tile.y + y,
                width: w,
                height: h,
            },
            colour,
        )?;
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

    async fn run(fb: &mut Framebuffer, rc: Rect, data: &[u8]) -> Result<()> {
        let mut r = WireReader::new(data);
        decode(&mut r, rc, fb, &mut Vec::new()).await
    }

    #[tokio::test]
    async fn background_only_tile() {
        let mut fb = Framebuffer::new(16, 16, &Limits::default()).unwrap();
        run(
            &mut fb,
            rect(0, 0, 16, 16),
            &[BACKGROUND_SPECIFIED, 1, 2, 3, 0],
        )
        .await
        .unwrap();
        assert_eq!(fb.pixel(15, 15), Some([1, 2, 3, 0xFF]));
    }

    #[tokio::test]
    async fn foreground_subrects_and_carry_over() {
        let mut fb = Framebuffer::new(32, 16, &Limits::default()).unwrap();
        let data = [
            // tile 0: bg (1,1,1), fg (9,8,7), 2 subrects: (0,0) 1x1 and (15,15) 1x1.
            BACKGROUND_SPECIFIED | FOREGROUND_SPECIFIED | ANY_SUBRECTS,
            1,
            1,
            1,
            0,
            9,
            8,
            7,
            0,
            2,
            0x00,
            0x00,
            0xFF,
            0x00,
            // tile 1: nothing specified: bg and fg carry over; one subrect (2,3) 4x2.
            ANY_SUBRECTS,
            1,
            0x23,
            0x31,
        ];
        run(&mut fb, rect(0, 0, 32, 16), &data).await.unwrap();
        assert_eq!(fb.pixel(0, 0), Some([9, 8, 7, 0xFF]));
        assert_eq!(fb.pixel(1, 0), Some([1, 1, 1, 0xFF]));
        assert_eq!(fb.pixel(15, 15), Some([9, 8, 7, 0xFF]));
        assert_eq!(fb.pixel(16, 0), Some([1, 1, 1, 0xFF]));
        assert_eq!(fb.pixel(18, 3), Some([9, 8, 7, 0xFF]));
        assert_eq!(fb.pixel(21, 4), Some([9, 8, 7, 0xFF]));
        assert_eq!(fb.pixel(22, 4), Some([1, 1, 1, 0xFF]));
        assert_eq!(fb.pixel(18, 5), Some([1, 1, 1, 0xFF]));
    }

    #[tokio::test]
    async fn coloured_subrects_ignore_foreground() {
        let mut fb = Framebuffer::new(16, 16, &Limits::default()).unwrap();
        let data = [
            BACKGROUND_SPECIFIED | ANY_SUBRECTS | SUBRECTS_COLOURED,
            0,
            0,
            0,
            0,
            1,
            5,
            6,
            7,
            0,
            0x10,
            0x11,
        ];
        run(&mut fb, rect(0, 0, 16, 16), &data).await.unwrap();
        assert_eq!(fb.pixel(1, 0), Some([5, 6, 7, 0xFF]));
        assert_eq!(fb.pixel(2, 1), Some([5, 6, 7, 0xFF]));
        assert_eq!(fb.pixel(0, 0), Some([0, 0, 0, 0xFF]));
    }

    #[tokio::test]
    async fn raw_tile_after_background_and_carry_over() {
        // Tile 0 background (4,5,6), tile 1 raw, tile 2 empty mask: the raw tile must leave the
        // carried background untouched.
        let mut fb = Framebuffer::new(33, 1, &Limits::default()).unwrap();
        let mut data = vec![BACKGROUND_SPECIFIED, 4, 5, 6, 0, RAW];
        data.extend((0..16).flat_map(|_| [9u8, 9, 9, 0]));
        data.push(0);
        run(&mut fb, rect(0, 0, 33, 1), &data).await.unwrap();
        assert_eq!(fb.pixel(15, 0), Some([4, 5, 6, 0xFF]));
        assert_eq!(fb.pixel(16, 0), Some([9, 9, 9, 0xFF]));
        assert_eq!(fb.pixel(31, 0), Some([9, 9, 9, 0xFF]));
        assert_eq!(fb.pixel(32, 0), Some([4, 5, 6, 0xFF]));
    }

    #[tokio::test]
    async fn partial_edge_tiles_and_odd_sizes() {
        let mut fb = Framebuffer::new(40, 20, &Limits::default()).unwrap();
        // Rect 37x17 at (2,2): tiles 16,16,5 wide x 16,1 high -> 6 tiles, each bg only.
        let mut data = Vec::new();
        for i in 0..6u8 {
            data.extend_from_slice(&[BACKGROUND_SPECIFIED, i, i, i, 0]);
        }
        run(&mut fb, rect(2, 2, 37, 17), &data).await.unwrap();
        assert_eq!(fb.pixel(2, 2), Some([0, 0, 0, 0xFF]));
        assert_eq!(fb.pixel(34, 2), Some([2, 2, 2, 0xFF]));
        assert_eq!(fb.pixel(38, 18), Some([5, 5, 5, 0xFF]));
        assert_eq!(fb.pixel(1, 2), Some([0, 0, 0, 0xFF]));
    }

    #[tokio::test]
    async fn subrect_outside_tile_is_rejected() {
        let mut fb = Framebuffer::new(16, 16, &Limits::default()).unwrap();
        // 3x3 edge tile with a subrect 2x2 at (2,2).
        let mut small = Framebuffer::new(3, 3, &Limits::default()).unwrap();
        let bad = [ANY_SUBRECTS, 1, 0x22, 0x11];
        assert!(run(&mut small, rect(0, 0, 3, 3), &bad).await.is_err());
        // 16-wide subrect at x=1 overflows the tile.
        let bad = [ANY_SUBRECTS, 1, 0x10, 0xF0];
        assert!(run(&mut fb, rect(0, 0, 16, 16), &bad).await.is_err());
    }

    #[tokio::test]
    async fn truncated_data_is_an_error() {
        let mut fb = Framebuffer::new(16, 16, &Limits::default()).unwrap();
        assert!(
            run(&mut fb, rect(0, 0, 16, 16), &[BACKGROUND_SPECIFIED, 1])
                .await
                .is_err()
        );
        assert!(
            run(&mut fb, rect(0, 0, 16, 16), &[ANY_SUBRECTS, 200, 0])
                .await
                .is_err()
        );
        assert!(
            run(&mut fb, rect(0, 0, 16, 16), &[RAW, 0, 0])
                .await
                .is_err()
        );
    }
}
