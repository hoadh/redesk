//! JPEG rectangles of Tight, decoded with the pure-Rust `zune-jpeg` (safe code paths only, no
//! platform intrinsics). Dimensions are read from the headers first and must match the rect
//! exactly, so a hostile header cannot make us allocate more than the rect is worth.
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use std::panic::{AssertUnwindSafe, catch_unwind};

use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::error::{Result, VncError};

/// Decodes `data` to RGB triples for a `width x height` rectangle.
pub fn decode_rgb(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || width > u32::from(u16::MAX) || height > u32::from(u16::MAX) {
        return Err(VncError::protocol(format!(
            "jpeg rect {width}x{height} is not decodable"
        )));
    }
    // The third-party decoder must never take the session down: a panic becomes a fatal error.
    match catch_unwind(AssertUnwindSafe(|| decode_inner(data, width, height))) {
        Ok(result) => result,
        Err(_) => Err(VncError::protocol(
            "jpeg decoder panicked on malformed data",
        )),
    }
}

fn decode_inner(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let options = DecoderOptions::default()
        .set_max_width(width as usize)
        .set_max_height(height as usize)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder
        .decode_headers()
        .map_err(|e| VncError::protocol(format!("jpeg header: {e:?}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| VncError::protocol("jpeg: no header info"))?;
    if u32::from(info.width) != width || u32::from(info.height) != height {
        return Err(VncError::protocol(format!(
            "jpeg is {}x{} but the rect is {width}x{height}",
            info.width, info.height
        )));
    }
    let size = decoder
        .output_buffer_size()
        .ok_or_else(|| VncError::protocol("jpeg: output size unknown"))?;
    let expected = width as usize * height as usize * 3;
    if size != expected {
        return Err(VncError::protocol("jpeg: unexpected component count"));
    }
    let mut out = vec![0u8; size];
    decoder
        .decode_into(&mut out)
        .map_err(|e| VncError::protocol(format!("jpeg data: {e:?}")))?;
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use jpeg_encoder::{ColorType, Encoder};

    use super::*;

    fn jpeg(w: u16, h: u16, rgb: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        Encoder::new(&mut out, 95)
            .encode(rgb, w, h, ColorType::Rgb)
            .unwrap();
        out
    }

    #[test]
    fn decodes_flat_colour_close_to_original() {
        let rgb: Vec<u8> = (0..16 * 16).flat_map(|_| [200u8, 30, 90]).collect();
        let out = decode_rgb(&jpeg(16, 16, &rgb), 16, 16).unwrap();
        assert_eq!(out.len(), 16 * 16 * 3);
        for px in out.chunks(3) {
            assert!(
                px[0].abs_diff(200) < 6 && px[1].abs_diff(30) < 6 && px[2].abs_diff(90) < 6,
                "{px:?}"
            );
        }
    }

    #[test]
    fn odd_size_and_dimension_mismatch() {
        let rgb = vec![128u8; 13 * 9 * 3];
        let data = jpeg(13, 9, &rgb);
        assert_eq!(decode_rgb(&data, 13, 9).unwrap().len(), 13 * 9 * 3);
        assert!(decode_rgb(&data, 13, 10).is_err());
        assert!(decode_rgb(&data, 12, 9).is_err());
        assert!(decode_rgb(&data, 0, 0).is_err());
    }

    #[test]
    fn garbage_and_truncation_are_errors() {
        assert!(decode_rgb(&[], 4, 4).is_err());
        assert!(decode_rgb(&[0xFF, 0xD8, 0xFF, 0xD9], 4, 4).is_err());
        assert!(decode_rgb(&[0x42; 200], 4, 4).is_err());
        let rgb = vec![90u8; 32 * 32 * 3];
        let data = jpeg(32, 32, &rgb);
        let cut = &data[..data.len() / 2];
        // Truncated scan data: either an error or (lenient decoder) a full-size buffer; never a panic.
        if let Ok(out) = decode_rgb(cut, 32, 32) {
            assert_eq!(out.len(), 32 * 32 * 3);
        }
    }
}
