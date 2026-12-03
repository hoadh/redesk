//! ZRLE (rfbproto): `u32` length + zlib data from one persistent per-session stream. The inflated
//! data is a sequence of 64x64 tiles (row-major), each with a sub-encoding byte:
//! 0 raw, 1 solid, 2..=16 packed palette, 128 plain RLE, 130..=255 palette RLE (palette = n-128).
//! CPIXEL is 3 bytes `[b, g, r]` for our fixed pixel format.
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use redesk_core::session::Rect;
use tokio::io::AsyncRead;

use super::byte_reader::ByteReader;
use crate::error::{Result, VncError};
use crate::framebuffer::Framebuffer;
use crate::limits::Limits;
use crate::wire::WireReader;
use crate::zlib_stream::ZlibStream;

const TILE: u32 = 64;
/// Worst case inflated bytes of one tile beyond 4 bytes per pixel (sub-encoding byte, a 127 colour
/// palette, run length bytes of a 1-pixel tile). Keeps the zlib output bound tight but safe.
const TILE_OVERHEAD: usize = 1 + 127 * 3 + 8;

#[derive(Debug, Default)]
pub struct ZrleDecoder {
    stream: ZlibStream,
    /// BGR3 tile under construction.
    tile: Vec<u8>,
    palette: Vec<[u8; 3]>,
}

impl ZrleDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn decode<R: AsyncRead + Unpin>(
        &mut self,
        r: &mut WireReader<R>,
        rect: Rect,
        fb: &mut Framebuffer,
        limits: &Limits,
    ) -> Result<()> {
        let len = r.u32().await? as usize;
        let data = r.bytes(len, limits.max_compressed, "zrle data").await?;
        let tiles = rect.width.div_ceil(TILE) as usize * rect.height.div_ceil(TILE) as usize;
        let bound = (rect.width as usize)
            .checked_mul(rect.height as usize)
            .and_then(|a| a.checked_mul(4))
            .and_then(|a| a.checked_add(tiles.checked_mul(TILE_OVERHEAD)?))
            .ok_or_else(|| VncError::limit("zrle rect size overflows"))?;
        let Self {
            stream,
            tile,
            palette,
        } = self;
        let inflated = stream.inflate(&data, bound)?;
        let mut cur = ByteReader::new(inflated);
        let mut ty = 0;
        while ty < rect.height {
            let th = TILE.min(rect.height - ty);
            let mut tx = 0;
            while tx < rect.width {
                let tw = TILE.min(rect.width - tx);
                let area = Rect {
                    x: rect.x + tx,
                    y: rect.y + ty,
                    width: tw,
                    height: th,
                };
                decode_tile(&mut cur, area, fb, tile, palette)?;
                tx += TILE;
            }
            ty += TILE;
        }
        let done = cur.finish();
        stream.trim();
        done
    }
}

fn decode_tile(
    cur: &mut ByteReader<'_>,
    area: Rect,
    fb: &mut Framebuffer,
    tile: &mut Vec<u8>,
    palette: &mut Vec<[u8; 3]>,
) -> Result<()> {
    let sub = cur.u8()?;
    let pixels = (area.width * area.height) as usize;
    match sub {
        0 => fb.put_pixels_bgr3(area, cur.take(pixels * 3)?),
        1 => fb.fill_rect(area, cur.px3()?),
        2..=16 => {
            read_palette(cur, usize::from(sub), palette)?;
            tile.clear();
            packed_indices(cur, area, palette, tile)?;
            fb.put_pixels_bgr3(area, tile)
        }
        128 => {
            tile.clear();
            while tile.len() < pixels * 3 {
                let px = cur.px3()?;
                push_run(tile, px, read_run(cur)?, pixels)?;
            }
            fb.put_pixels_bgr3(area, tile)
        }
        130..=255 => {
            read_palette(cur, usize::from(sub - 128), palette)?;
            tile.clear();
            while tile.len() < pixels * 3 {
                let idx = cur.u8()?;
                let px = palette_get(palette, usize::from(idx & 0x7F))?;
                let run = if idx & 0x80 != 0 { read_run(cur)? } else { 1 };
                push_run(tile, px, run, pixels)?;
            }
            fb.put_pixels_bgr3(area, tile)
        }
        _ => Err(VncError::protocol(format!(
            "zrle: invalid tile sub-encoding {sub}"
        ))),
    }
}

fn read_palette(cur: &mut ByteReader<'_>, size: usize, palette: &mut Vec<[u8; 3]>) -> Result<()> {
    palette.clear();
    for _ in 0..size {
        palette.push(cur.px3()?);
    }
    Ok(())
}

fn palette_get(palette: &[[u8; 3]], idx: usize) -> Result<[u8; 3]> {
    palette.get(idx).copied().ok_or_else(|| {
        VncError::protocol(format!("zrle: palette index {idx} >= {}", palette.len()))
    })
}

/// Run length: sum of bytes while they are 255, plus one.
fn read_run(cur: &mut ByteReader<'_>) -> Result<usize> {
    let mut run = 1usize;
    loop {
        let b = cur.u8()?;
        run = run.saturating_add(usize::from(b));
        if b != 255 {
            return Ok(run);
        }
    }
}

/// Appends `run` copies of `px`; a run past the tile area is a protocol error.
fn push_run(tile: &mut Vec<u8>, px: [u8; 3], run: usize, pixels: usize) -> Result<()> {
    if run > pixels - tile.len() / 3 {
        return Err(VncError::protocol("zrle: run longer than the tile"));
    }
    for _ in 0..run {
        tile.extend_from_slice(&px);
    }
    Ok(())
}

/// Packed palette indices: 1, 2 or 4 bits per pixel (palette of 2, 3..=4, 5..=16), MSB first,
/// every row padded to a byte boundary.
fn packed_indices(
    cur: &mut ByteReader<'_>,
    area: Rect,
    palette: &[[u8; 3]],
    out: &mut Vec<u8>,
) -> Result<()> {
    let bits: usize = match palette.len() {
        0..=2 => 1,
        3..=4 => 2,
        _ => 4,
    };
    let mask = (1usize << bits) - 1;
    let width = area.width as usize;
    let row_bytes = (width * bits).div_ceil(8);
    for _ in 0..area.height {
        let row = cur.take(row_bytes)?;
        for x in 0..width {
            let bit = x * bits;
            let byte = row.get(bit / 8).copied().unwrap_or(0);
            let idx = (usize::from(byte) >> (8 - bits - bit % 8)) & mask;
            out.extend_from_slice(&palette_get(palette, idx)?);
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::zlib_stream::tests::Deflater;

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Wraps already-assembled tile bytes into a wire payload with a persistent deflater.
    fn wire(enc: &mut Deflater, tiles: &[u8]) -> Vec<u8> {
        let z = enc.chunk(tiles);
        let mut out = (z.len() as u32).to_be_bytes().to_vec();
        out.extend(z);
        out
    }

    async fn run(
        dec: &mut ZrleDecoder,
        fb: &mut Framebuffer,
        rc: Rect,
        payload: &[u8],
    ) -> Result<()> {
        let mut r = WireReader::new(payload);
        dec.decode(&mut r, rc, fb, &Limits::default()).await
    }

    fn fb(w: u32, h: u32) -> Framebuffer {
        Framebuffer::new(w, h, &Limits::default()).unwrap()
    }

    #[tokio::test]
    async fn solid_tile() {
        let (mut dec, mut enc, mut f) = (ZrleDecoder::new(), Deflater::new(), fb(8, 8));
        let p = wire(&mut enc, &[1, 10, 20, 30]);
        run(&mut dec, &mut f, rect(0, 0, 8, 8), &p).await.unwrap();
        assert_eq!(f.pixel(7, 7), Some([10, 20, 30, 0xFF]));
    }

    #[tokio::test]
    async fn raw_tile_is_bgr_order() {
        let (mut dec, mut enc, mut f) = (ZrleDecoder::new(), Deflater::new(), fb(2, 1));
        let p = wire(&mut enc, &[0, 1, 2, 3, 4, 5, 6]);
        run(&mut dec, &mut f, rect(0, 0, 2, 1), &p).await.unwrap();
        assert_eq!(f.pixel(0, 0), Some([1, 2, 3, 0xFF]));
        assert_eq!(f.pixel(1, 0), Some([4, 5, 6, 0xFF]));
    }

    #[tokio::test]
    async fn packed_palette_1_2_4_bits_with_row_padding() {
        // 3x2 tile, 2 colours: rows are 1 byte each (padded), MSB first.
        let (mut dec, mut enc, mut f) = (ZrleDecoder::new(), Deflater::new(), fb(3, 2));
        let tiles = [2, 1, 1, 1, 9, 9, 9, 0b101_00000, 0b010_00000];
        let p = wire(&mut enc, &tiles);
        run(&mut dec, &mut f, rect(0, 0, 3, 2), &p).await.unwrap();
        let row0: Vec<u8> = (0..3).map(|x| f.pixel(x, 0).unwrap()[0]).collect();
        let row1: Vec<u8> = (0..3).map(|x| f.pixel(x, 1).unwrap()[0]).collect();
        assert_eq!((row0, row1), (vec![9, 1, 9], vec![1, 9, 1]));

        // 3 colours -> 2 bpp; 5 colours -> 4 bpp (2 pixels per byte).
        let mut f = fb(2, 1);
        let mut t = vec![3, 1, 0, 0, 2, 0, 0, 3, 0, 0];
        t.push(0b1001_0000); // indices 2, 1
        let p = wire(&mut enc, &t);
        run(&mut dec, &mut f, rect(0, 0, 2, 1), &p).await.unwrap();
        assert_eq!(
            (f.pixel(0, 0).unwrap()[0], f.pixel(1, 0).unwrap()[0]),
            (3, 2)
        );
        let mut t = vec![5];
        for i in 0..5u8 {
            t.extend_from_slice(&[i + 1, 0, 0]);
        }
        t.push(0x42); // indices 4, 2
        let p = wire(&mut enc, &t);
        run(&mut dec, &mut f, rect(0, 0, 2, 1), &p).await.unwrap();
        assert_eq!(
            (f.pixel(0, 0).unwrap()[0], f.pixel(1, 0).unwrap()[0]),
            (5, 3)
        );
    }

    #[tokio::test]
    async fn plain_rle_with_long_run_encoding() {
        // 16x16 = 256 px: one run of 256 = 255 + 1 -> length bytes 255, 0 (sum 255 + 0 + 1).
        let (mut dec, mut enc, mut f) = (ZrleDecoder::new(), Deflater::new(), fb(16, 16));
        let p = wire(&mut enc, &[128, 7, 8, 9, 255, 0]);
        run(&mut dec, &mut f, rect(0, 0, 16, 16), &p).await.unwrap();
        assert_eq!(f.pixel(15, 15), Some([7, 8, 9, 0xFF]));
        // Two runs: 1 pixel (len byte 0) then 3 pixels.
        let mut f = fb(2, 2);
        let p = wire(&mut enc, &[128, 1, 1, 1, 0, 2, 2, 2, 2]);
        run(&mut dec, &mut f, rect(0, 0, 2, 2), &p).await.unwrap();
        assert_eq!(f.pixel(0, 0), Some([1, 1, 1, 0xFF]));
        assert_eq!(f.pixel(1, 1), Some([2, 2, 2, 0xFF]));
    }

    #[tokio::test]
    async fn palette_rle_single_and_runs() {
        let (mut dec, mut enc, mut f) = (ZrleDecoder::new(), Deflater::new(), fb(2, 2));
        // palette 2 colours; entries: idx0 single, idx1|0x80 run of 3.
        let tiles = [130, 5, 5, 5, 6, 6, 6, 0, 0x81, 2];
        let p = wire(&mut enc, &tiles);
        run(&mut dec, &mut f, rect(0, 0, 2, 2), &p).await.unwrap();
        assert_eq!(f.pixel(0, 0), Some([5, 5, 5, 0xFF]));
        assert_eq!(f.pixel(1, 0), Some([6, 6, 6, 0xFF]));
        assert_eq!(f.pixel(1, 1), Some([6, 6, 6, 0xFF]));
    }

    #[tokio::test]
    async fn multiple_tiles_edges_and_persistent_stream() {
        // 70x66 at (3,1): tiles 64x64, 6x64, 64x2, 6x2 in row-major order, solid each.
        let (mut dec, mut enc, mut f) = (ZrleDecoder::new(), Deflater::new(), fb(80, 70));
        let mut tiles = Vec::new();
        for i in 1..=4u8 {
            tiles.extend_from_slice(&[1, i, i, i]);
        }
        let p = wire(&mut enc, &tiles);
        run(&mut dec, &mut f, rect(3, 1, 70, 66), &p).await.unwrap();
        assert_eq!(f.pixel(3, 1).unwrap()[0], 1);
        assert_eq!(f.pixel(66, 1).unwrap()[0], 1);
        assert_eq!(f.pixel(67, 1).unwrap()[0], 2);
        assert_eq!(f.pixel(3, 65).unwrap()[0], 3);
        assert_eq!(f.pixel(72, 66).unwrap()[0], 4);
        assert_eq!(f.pixel(73, 66), Some([0, 0, 0, 0xFF]));
        // Second rect reuses the same inflate stream (dictionary continues).
        let p = wire(&mut enc, &[1, 50, 50, 50]);
        run(&mut dec, &mut f, rect(0, 0, 4, 4), &p).await.unwrap();
        assert_eq!(f.pixel(0, 0).unwrap()[0], 50);
    }

    #[tokio::test]
    async fn malformed_tiles_are_errors() {
        let cases: Vec<Vec<u8>> = vec![
            vec![17, 0, 0, 0],                         // reserved sub-encoding
            vec![129, 0, 0, 0, 0],                     // reserved RLE with palette 1
            vec![0, 1, 2, 3],                          // raw tile too short for 2x1
            vec![128, 1, 1, 1, 9],                     // run longer than the tile
            vec![130, 1, 1, 1, 2, 2, 2, 5],            // palette index 5 of 2
            vec![2, 1, 1, 1, 2, 2, 2, 0b1000_0000, 0], // valid 2x1 tile + trailing byte
            vec![1, 1, 1, 1, 0],                       // solid + trailing byte
            vec![1, 1, 1],                             // solid CPIXEL truncated
        ];
        for tiles in cases {
            let (mut dec, mut f) = (ZrleDecoder::new(), fb(2, 1));
            let p = wire(&mut Deflater::new(), &tiles);
            assert!(
                run(&mut dec, &mut f, rect(0, 0, 2, 1), &p).await.is_err(),
                "{tiles:?}"
            );
        }
    }

    #[tokio::test]
    async fn limits_and_bombs() {
        let mut f = fb(8, 8);
        // Compressed length above the cap: rejected before any allocation.
        let mut dec = ZrleDecoder::new();
        let p = (u32::MAX).to_be_bytes();
        assert!(matches!(
            run(&mut dec, &mut f, rect(0, 0, 8, 8), &p).await,
            Err(VncError::Limit(_))
        ));
        // Inflated data far above the rect's worst case.
        let mut enc = Deflater::new();
        let p = wire(&mut enc, &vec![0u8; 4 * 1024 * 1024]);
        let mut dec = ZrleDecoder::new();
        assert!(matches!(
            run(&mut dec, &mut f, rect(0, 0, 8, 8), &p).await,
            Err(VncError::Limit(_))
        ));
        // Empty data for a non-empty rect.
        let mut dec = ZrleDecoder::new();
        assert!(
            run(&mut dec, &mut f, rect(0, 0, 8, 8), &[0, 0, 0, 0])
                .await
                .is_err()
        );
        // Empty rect, empty data: fine.
        let mut dec = ZrleDecoder::new();
        run(&mut dec, &mut f, rect(0, 0, 0, 0), &[0, 0, 0, 0])
            .await
            .unwrap();
    }
}
