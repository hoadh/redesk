//! Tight (rfbproto "Tight Encoding"): a compression-control byte, then fill / JPEG / basic data.
//! Four persistent zlib streams, reset on demand by the low four control bits. TPIXEL is 3 bytes
//! `[r, g, b]` (32bpp, depth 24, 8-bit channels: our fixed pixel format).
//!
//! Control byte: bits 0..=3 reset streams 0..=3 (applied first, whatever the type); then
//! `0b0sfx_xxxx`-style basic types (bits 5-4 stream id, bit 6 = filter id follows), `0x8_` fill,
//! `0x9_` JPEG, `0xA_` / `0xE_` basic without zlib (`0xE_` with filter id).
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use redesk_core::session::Rect;
use tokio::io::AsyncRead;

use super::tight_filters::{expand_palette, gradient_unfilter, palette_row_bytes};
use super::tight_jpeg;
use crate::error::{Result, VncError};
use crate::framebuffer::Framebuffer;
use crate::limits::Limits;
use crate::wire::WireReader;
use crate::zlib_stream::ZlibStream;

/// Filtered data below this many bytes is sent as is, without length and zlib.
const MIN_COMPRESSED: usize = 12;

const FILTER_COPY: u8 = 0;
const FILTER_PALETTE: u8 = 1;
const FILTER_GRADIENT: u8 = 2;

#[derive(Debug, Default)]
pub struct TightDecoder {
    streams: [ZlibStream; 4],
    /// Raw (uncompressed) payload and palette bytes.
    scratch: Vec<u8>,
    /// Expanded / unfiltered RGB triples.
    pixels: Vec<u8>,
    palette: Vec<[u8; 3]>,
}

#[derive(Debug, Clone, Copy)]
enum Filter {
    Copy,
    Palette,
    Gradient,
}

/// `compact length`: 1..=3 bytes, 7 bits each, low bits first, the third byte carries 8 bits.
async fn compact_len<R: AsyncRead + Unpin>(r: &mut WireReader<R>) -> Result<usize> {
    let b1 = usize::from(r.u8().await?);
    let mut len = b1 & 0x7F;
    if b1 & 0x80 != 0 {
        let b2 = usize::from(r.u8().await?);
        len |= (b2 & 0x7F) << 7;
        if b2 & 0x80 != 0 {
            len |= usize::from(r.u8().await?) << 14;
        }
    }
    Ok(len)
}

impl TightDecoder {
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
        let control = r.u8().await?;
        for (i, stream) in self.streams.iter_mut().enumerate() {
            if control & (1 << i) != 0 {
                stream.reset();
            }
        }
        match control >> 4 {
            0x8 => {
                let mut px = [0u8; 3];
                r.read_exact(&mut px).await?;
                let [red, green, blue] = px;
                fb.fill_rect(rect, [blue, green, red])
            }
            0x9 => self.jpeg(r, rect, fb, limits).await,
            kind @ (0x0..=0x7) => {
                let stream = usize::from(kind & 3);
                self.basic(r, rect, fb, limits, Some(stream), kind & 4 != 0)
                    .await
            }
            0xA => self.basic(r, rect, fb, limits, None, false).await,
            0xE => self.basic(r, rect, fb, limits, None, true).await,
            other => Err(VncError::protocol(format!(
                "tight: invalid compression type {other:#x}"
            ))),
        }
    }

    async fn jpeg<R: AsyncRead + Unpin>(
        &mut self,
        r: &mut WireReader<R>,
        rect: Rect,
        fb: &mut Framebuffer,
        limits: &Limits,
    ) -> Result<()> {
        let len = compact_len(r).await?;
        let data = r.bytes(len, limits.max_compressed, "tight jpeg").await?;
        if rect.width == 0 || rect.height == 0 {
            // Empty rect: payload consumed, nothing to decode (same as the other encodings).
            return Ok(());
        }
        let rgb = tight_jpeg::decode_rgb(&data, rect.width, rect.height)?;
        fb.put_pixels_rgb3(rect, &rgb)
    }

    /// Basic compression. `stream` is `None` for the "without zlib" types.
    async fn basic<R: AsyncRead + Unpin>(
        &mut self,
        r: &mut WireReader<R>,
        rect: Rect,
        fb: &mut Framebuffer,
        limits: &Limits,
        stream: Option<usize>,
        explicit_filter: bool,
    ) -> Result<()> {
        let filter_id = if explicit_filter {
            r.u8().await?
        } else {
            FILTER_COPY
        };
        let Self {
            streams,
            scratch,
            pixels,
            palette,
        } = self;
        let (width, height) = (rect.width as usize, rect.height as usize);
        let filter = match filter_id {
            FILTER_COPY => Filter::Copy,
            FILTER_PALETTE => {
                let colours = usize::from(r.u8().await?) + 1;
                if colours > limits.max_tight_palette {
                    return Err(VncError::limit(format!(
                        "tight palette of {colours} colours"
                    )));
                }
                scratch.resize(colours * 3, 0);
                r.read_exact(scratch).await?;
                palette.clear();
                palette.extend_from_slice(scratch.as_chunks::<3>().0);
                Filter::Palette
            }
            FILTER_GRADIENT => Filter::Gradient,
            other => return Err(VncError::protocol(format!("tight: unknown filter {other}"))),
        };
        let row_bytes = match filter {
            Filter::Palette => palette_row_bytes(width, palette.len()),
            Filter::Copy | Filter::Gradient => width * 3,
        };
        let size = row_bytes
            .checked_mul(height)
            .ok_or_else(|| VncError::limit("tight rect size overflows"))?;
        let data: &[u8] = match stream.and_then(|id| streams.get_mut(id)) {
            Some(zlib) if size >= MIN_COMPRESSED => {
                let len = compact_len(r).await?;
                let compressed = r
                    .bytes(len, limits.max_compressed, "tight zlib data")
                    .await?;
                zlib.inflate_exact(&compressed, size)?
            }
            _ => {
                scratch.resize(size, 0);
                r.read_exact(scratch).await?;
                scratch
            }
        };
        let drawn = match filter {
            Filter::Copy => fb.put_pixels_rgb3(rect, data),
            Filter::Palette => {
                pixels.clear();
                expand_palette(data, width, height, palette, pixels)?;
                fb.put_pixels_rgb3(rect, pixels)
            }
            Filter::Gradient => {
                pixels.clear();
                pixels.extend_from_slice(data);
                gradient_unfilter(pixels, width);
                fb.put_pixels_rgb3(rect, pixels)
            }
        };
        // Big rects must not pin their scratch for the rest of the session.
        for stream in streams.iter_mut() {
            stream.trim();
        }
        trim_scratch(scratch);
        trim_scratch(pixels);
        drawn
    }
}

/// Scratch above this many bytes is released after each rect.
const SCRATCH_RETAIN_MAX: usize = 32 * 1024 * 1024;

fn trim_scratch(buf: &mut Vec<u8>) {
    if buf.capacity() > SCRATCH_RETAIN_MAX {
        *buf = Vec::new();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use jpeg_encoder::{ColorType, Encoder};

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

    fn fb(w: u32, h: u32) -> Framebuffer {
        Framebuffer::new(w, h, &Limits::default()).unwrap()
    }

    async fn run(dec: &mut TightDecoder, f: &mut Framebuffer, rc: Rect, data: &[u8]) -> Result<()> {
        let mut r = WireReader::new(data);
        dec.decode(&mut r, rc, f, &Limits::default()).await
    }

    fn compact(len: usize) -> Vec<u8> {
        if len < 128 {
            vec![len as u8]
        } else if len < 16384 {
            vec![(len & 0x7F) as u8 | 0x80, (len >> 7) as u8]
        } else {
            vec![
                (len & 0x7F) as u8 | 0x80,
                ((len >> 7) & 0x7F) as u8 | 0x80,
                (len >> 14) as u8,
            ]
        }
    }

    #[test]
    fn compact_length_examples() {
        // Spec example: 10000 is 0x90 0x4E.
        assert_eq!(compact(10000), vec![0x90, 0x4E]);
    }

    #[tokio::test]
    async fn compact_len_decoding() {
        for len in [0usize, 1, 127, 128, 10000, 16383, 16384, 4_194_303] {
            let bytes = compact(len);
            let mut r = WireReader::new(&bytes[..]);
            assert_eq!(compact_len(&mut r).await.unwrap(), len);
        }
    }

    #[tokio::test]
    async fn fill_is_rgb_and_resets_apply() {
        let (mut dec, mut f) = (TightDecoder::new(), fb(4, 4));
        run(&mut dec, &mut f, rect(1, 1, 2, 2), &[0x80, 10, 20, 30])
            .await
            .unwrap();
        assert_eq!(f.pixel(1, 1), Some([30, 20, 10, 0xFF]));
        assert_eq!(f.pixel(0, 0), Some([0, 0, 0, 0xFF]));
        // Reset bits are honoured even on a fill: stream 1 keeps its dictionary until then.
        let mut f = fb(12, 1);
        let mut enc = Deflater::new();
        let rgb: Vec<u8> = (0..12 * 3).map(|i| (i % 5) as u8).collect();
        let chunk = |z: &[u8]| {
            let mut msg = vec![0x10]; // basic, stream 1, copy
            msg.extend(compact(z.len()));
            msg.extend(z);
            msg
        };
        run(
            &mut dec,
            &mut f,
            rect(0, 0, 12, 1),
            &chunk(&enc.chunk(&rgb)),
        )
        .await
        .unwrap();
        run(&mut dec, &mut f, rect(0, 0, 1, 1), &[0x82, 1, 2, 3])
            .await
            .unwrap();
        // The old encoder continues mid-stream: the fresh decoder stream must reject it.
        assert!(
            run(
                &mut dec,
                &mut f,
                rect(0, 0, 12, 1),
                &chunk(&enc.chunk(&rgb))
            )
            .await
            .is_err()
        );
        // A new stream after the reset decodes.
        dec.streams[1].reset();
        let z = Deflater::new().chunk(&rgb);
        run(&mut dec, &mut f, rect(0, 0, 12, 1), &chunk(&z))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn basic_copy_small_uncompressed_and_zlib() {
        let (mut dec, mut f) = (TightDecoder::new(), fb(8, 2));
        // 1x1 = 3 bytes < 12: raw, no length.
        run(&mut dec, &mut f, rect(0, 0, 1, 1), &[0x00, 1, 2, 3])
            .await
            .unwrap();
        assert_eq!(f.pixel(0, 0), Some([3, 2, 1, 0xFF]));
        // 2x2 = 12 bytes: compressed with length via stream 2.
        let rgb: Vec<u8> = (1..=12).collect();
        let z = Deflater::new().chunk(&rgb);
        let mut msg = vec![0x20];
        msg.extend(compact(z.len()));
        msg.extend(&z);
        run(&mut dec, &mut f, rect(2, 0, 2, 2), &msg).await.unwrap();
        assert_eq!(f.pixel(2, 0), Some([3, 2, 1, 0xFF]));
        assert_eq!(f.pixel(3, 1), Some([12, 11, 10, 0xFF]));
        // Explicit copy filter id 0 (bit 6).
        let mut msg = vec![0x40, FILTER_COPY];
        msg.extend_from_slice(&[9, 8, 7]);
        run(&mut dec, &mut f, rect(5, 1, 1, 1), &msg).await.unwrap();
        assert_eq!(f.pixel(5, 1), Some([7, 8, 9, 0xFF]));
    }

    #[tokio::test]
    async fn palette_two_colour_bits_and_eight_bit() {
        let (mut dec, mut f) = (TightDecoder::new(), fb(8, 2));
        // 2 colours, 8x1: 1 byte of bits -> 1 byte < 12: raw.
        let msg = [0x40, FILTER_PALETTE, 1, 1, 2, 3, 4, 5, 6, 0b1010_0000];
        run(&mut dec, &mut f, rect(0, 0, 8, 1), &msg).await.unwrap();
        assert_eq!(f.pixel(0, 0), Some([6, 5, 4, 0xFF]));
        assert_eq!(f.pixel(1, 0), Some([3, 2, 1, 0xFF]));
        assert_eq!(f.pixel(2, 0), Some([6, 5, 4, 0xFF]));
        // 3 colours, 8x2: 16 bytes of indices -> compressed via stream 0.
        let idx: Vec<u8> = (0..16).map(|i| (i % 3) as u8).collect();
        let z = Deflater::new().chunk(&idx);
        let mut msg = vec![0x40, FILTER_PALETTE, 2, 1, 1, 1, 2, 2, 2, 3, 3, 3];
        msg.extend(compact(z.len()));
        msg.extend(&z);
        run(&mut dec, &mut f, rect(0, 0, 8, 2), &msg).await.unwrap();
        assert_eq!(f.pixel(0, 0).unwrap()[0], 1);
        assert_eq!(f.pixel(1, 0).unwrap()[0], 2);
        assert_eq!(f.pixel(2, 0).unwrap()[0], 3);
        // Palette index outside the palette is fatal.
        let z = Deflater::new().chunk(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9]);
        let mut msg = vec![0x41, FILTER_PALETTE, 2, 1, 1, 1, 2, 2, 2, 3, 3, 3];
        msg.extend(compact(z.len()));
        msg.extend(&z);
        assert!(matches!(
            run(&mut dec, &mut f, rect(0, 0, 8, 2), &msg).await,
            Err(VncError::Protocol(m)) if m.contains("palette index")
        ));
    }

    #[tokio::test]
    async fn gradient_filter() {
        let (mut dec, mut f) = (TightDecoder::new(), fb(2, 2));
        // 2x2 gradient, 12 bytes -> compressed. Differences chosen by hand:
        // (0,0)=d; (1,0)=d+left; (0,1)=d+up; (1,1)=d+clamp(left+up-ul).
        let diffs = [10, 20, 30, 1, 1, 1, 2, 2, 2, 0, 0, 0];
        let z = Deflater::new().chunk(&diffs);
        let mut msg = vec![0x40, FILTER_GRADIENT];
        msg.extend(compact(z.len()));
        msg.extend(&z);
        run(&mut dec, &mut f, rect(0, 0, 2, 2), &msg).await.unwrap();
        assert_eq!(f.pixel(0, 0), Some([30, 20, 10, 0xFF]));
        assert_eq!(f.pixel(1, 0), Some([31, 21, 11, 0xFF]));
        assert_eq!(f.pixel(0, 1), Some([32, 22, 12, 0xFF]));
        // (1,1): left=(0,1)=12, up=(1,0)=11, ul=(0,0)=10 -> pred 13, +0.
        assert_eq!(f.pixel(1, 1), Some([33, 23, 13, 0xFF]));
    }

    #[tokio::test]
    async fn without_zlib_types_read_raw_data() {
        let (mut dec, mut f) = (TightDecoder::new(), fb(8, 2));
        let mut msg = vec![0xA0];
        msg.extend((0..48).map(|i| i as u8));
        run(&mut dec, &mut f, rect(0, 0, 8, 2), &msg).await.unwrap();
        assert_eq!(f.pixel(1, 0), Some([5, 4, 3, 0xFF]));
        let mut msg = vec![0xE0, FILTER_PALETTE, 1, 1, 1, 1, 2, 2, 2, 0xFF, 0x00];
        run(&mut dec, &mut f, rect(0, 0, 8, 2), &msg).await.unwrap();
        assert_eq!(f.pixel(0, 0).unwrap()[0], 2);
        assert_eq!(f.pixel(0, 1).unwrap()[0], 1);
        msg.truncate(5);
        assert!(run(&mut dec, &mut f, rect(0, 0, 8, 2), &msg).await.is_err());
    }

    #[tokio::test]
    async fn jpeg_rect() {
        let (mut dec, mut f) = (TightDecoder::new(), fb(16, 16));
        let rgb: Vec<u8> = (0..256).flat_map(|_| [20u8, 200, 40]).collect();
        let mut jpeg = Vec::new();
        Encoder::new(&mut jpeg, 95)
            .encode(&rgb, 16, 16, ColorType::Rgb)
            .unwrap();
        let mut msg = vec![0x90];
        msg.extend(compact(jpeg.len()));
        msg.extend(&jpeg);
        run(&mut dec, &mut f, rect(0, 0, 16, 16), &msg)
            .await
            .unwrap();
        let px = f.pixel(8, 8).unwrap();
        assert!(
            px[2].abs_diff(20) < 6 && px[1].abs_diff(200) < 6 && px[0].abs_diff(40) < 6,
            "{px:?}"
        );
        // Size mismatch with the rect is a protocol error.
        let mut f = fb(32, 32);
        assert!(run(&mut dec, &mut f, rect(0, 0, 8, 8), &msg).await.is_err());
    }

    #[tokio::test]
    async fn zero_area_jpeg_consumes_payload_and_draws_nothing() {
        let (mut dec, mut f) = (TightDecoder::new(), fb(4, 4));
        let msg = [0x90, 3, 0xAA, 0xBB, 0xCC, 0x80, 1, 2, 3];
        let mut r = WireReader::new(&msg[..]);
        dec.decode(&mut r, rect(1, 1, 0, 3), &mut f, &Limits::default())
            .await
            .unwrap();
        // The next message must start right after the JPEG payload.
        dec.decode(&mut r, rect(0, 0, 1, 1), &mut f, &Limits::default())
            .await
            .unwrap();
        assert_eq!(f.pixel(0, 0), Some([3, 2, 1, 0xFF]));
    }

    #[tokio::test]
    async fn large_rect_does_not_pin_scratch_memory() {
        let limits = Limits::default();
        let (w, h) = (3600u32, 3000u32); // 32.4 MB of RGB, above the retain cap
        let mut f = Framebuffer::new(w, h, &limits).unwrap();
        let mut dec = TightDecoder::new();
        let z = Deflater::new().chunk(&vec![7u8; (w * h * 3) as usize]);
        let mut msg = vec![0x00];
        msg.extend(compact(z.len()));
        msg.extend(&z);
        run(&mut dec, &mut f, rect(0, 0, w, h), &msg).await.unwrap();
        assert_eq!(f.pixel(w - 1, h - 1), Some([7, 7, 7, 0xFF]));
        for s in &dec.streams {
            assert!(s.scratch_capacity() <= SCRATCH_RETAIN_MAX);
        }
        assert!(dec.scratch.capacity() <= SCRATCH_RETAIN_MAX);
        assert!(dec.pixels.capacity() <= SCRATCH_RETAIN_MAX);
    }

    #[tokio::test]
    async fn violations() {
        let (mut dec, mut f) = (TightDecoder::new(), fb(8, 8));
        // Invalid compression types.
        for ctl in [0xB0u8, 0xC0, 0xD0, 0xF0] {
            assert!(
                run(&mut dec, &mut f, rect(0, 0, 1, 1), &[ctl, 0, 0, 0])
                    .await
                    .is_err(),
                "{ctl:#x}"
            );
        }
        // Unknown filter id.
        assert!(
            run(&mut dec, &mut f, rect(0, 0, 1, 1), &[0x40, 3, 0, 0, 0])
                .await
                .is_err()
        );
        // Compressed length above the cap (3-byte compact length 4_194_303 is fine; use a tiny cap).
        let limits = Limits {
            max_compressed: 10,
            ..Limits::default()
        };
        let mut msg = vec![0x00];
        msg.extend(compact(11));
        let mut r = WireReader::new(&msg[..]);
        assert!(matches!(
            dec.decode(&mut r, rect(0, 0, 8, 8), &mut f, &limits).await,
            Err(VncError::Limit(_))
        ));
        // Palette above the configured cap.
        let limits = Limits {
            max_tight_palette: 4,
            ..Limits::default()
        };
        let msg = [0x40, FILTER_PALETTE, 4];
        let mut r = WireReader::new(&msg[..]);
        assert!(matches!(
            dec.decode(&mut r, rect(0, 0, 1, 1), &mut f, &limits).await,
            Err(VncError::Limit(_))
        ));
        // Zlib data inflating to the wrong size, and a bomb.
        let z = Deflater::new().chunk(&[0u8; 100]);
        let mut msg = vec![0x01];
        msg.extend(compact(z.len()));
        msg.extend(&z);
        assert!(run(&mut dec, &mut f, rect(0, 0, 8, 8), &msg).await.is_err());
        let z = Deflater::new().chunk(&vec![0u8; 16 * 1024 * 1024]);
        let mut msg = vec![0x01];
        msg.extend(compact(z.len()));
        msg.extend(&z);
        assert!(matches!(
            run(&mut dec, &mut f, rect(0, 0, 8, 8), &msg).await,
            Err(VncError::Limit(_))
        ));
        // Truncated everything.
        assert!(run(&mut dec, &mut f, rect(0, 0, 8, 8), &[]).await.is_err());
        assert!(
            run(&mut dec, &mut f, rect(0, 0, 1, 1), &[0x80, 1])
                .await
                .is_err()
        );
    }
}
