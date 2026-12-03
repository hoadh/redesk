//! Tight filters applied after (optional) zlib: palette expansion and the gradient predictor.
//! Everything here works on 3-byte `[r, g, b]` pixels (TPIXEL) and is bounds-safe: a bad palette
//! index or a short buffer is an error, never a panic.
#![deny(clippy::unwrap_used, clippy::indexing_slicing)]

use crate::error::{Result, VncError};

/// Bytes per row of palette-filtered data: 1 bit per pixel for up to 2 colours, else 8 bits.
pub fn palette_row_bytes(width: usize, colours: usize) -> usize {
    if colours <= 2 {
        width.div_ceil(8)
    } else {
        width
    }
}

/// Expands palette-filtered `data` (`height` rows) to RGB triples appended to `out`.
pub fn expand_palette(
    data: &[u8],
    width: usize,
    height: usize,
    palette: &[[u8; 3]],
    out: &mut Vec<u8>,
) -> Result<()> {
    let row_bytes = palette_row_bytes(width, palette.len());
    if row_bytes.checked_mul(height) != Some(data.len()) {
        return Err(VncError::protocol("tight palette data has the wrong size"));
    }
    let lookup = |idx: usize| {
        palette
            .get(idx)
            .ok_or_else(|| VncError::protocol(format!("tight palette index {idx} out of range")))
    };
    if row_bytes == 0 {
        return Ok(());
    }
    for row in data.chunks_exact(row_bytes) {
        if palette.len() <= 2 {
            for x in 0..width {
                let byte = row.get(x / 8).copied().unwrap_or(0);
                let bit = (byte >> (7 - x % 8)) & 1;
                out.extend_from_slice(lookup(usize::from(bit))?);
            }
        } else {
            for &idx in row {
                out.extend_from_slice(lookup(usize::from(idx))?);
            }
        }
    }
    Ok(())
}

/// Undoes the gradient filter in place. Per component the predictor is
/// `clamp(left + up - upleft, 0, 255)` (outside the rectangle counts as 0) and the stored byte
/// is the difference to it, modulo 256.
pub fn gradient_unfilter(buf: &mut [u8], width: usize) {
    let row_len = width * 3;
    if row_len == 0 {
        return;
    }
    let mut prev = vec![0u8; row_len];
    for row in buf.chunks_exact_mut(row_len) {
        let mut left = [0u8; 3];
        let mut up_left = [0u8; 3];
        for (px, up) in row
            .as_chunks_mut::<3>()
            .0
            .iter_mut()
            .zip(prev.as_chunks::<3>().0)
        {
            for (((p, l), u), ul) in px.iter_mut().zip(left).zip(up).zip(up_left) {
                *p = p.wrapping_add(predict(l, *u, ul));
            }
            left = *px;
            up_left = *up;
        }
        prev.copy_from_slice(row);
    }
}

fn predict(left: u8, up: u8, up_left: u8) -> u8 {
    (i16::from(left) + i16::from(up) - i16::from(up_left)).clamp(0, 255) as u8
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const PAL2: [[u8; 3]; 2] = [[1, 1, 1], [2, 2, 2]];

    #[test]
    fn one_bit_palette_rows_are_byte_aligned_msb_first() {
        let mut out = Vec::new();
        // width 9 -> 2 bytes per row, 2 rows.
        let data = [0b1000_0000, 0b1000_0000, 0b0100_0000, 0b0000_0000];
        expand_palette(&data, 9, 2, &PAL2, &mut out).unwrap();
        let first: Vec<u8> = out.chunks(3).map(|p| p[0]).collect();
        assert_eq!(
            first,
            vec![2, 1, 1, 1, 1, 1, 1, 1, 2, 1, 2, 1, 1, 1, 1, 1, 1, 1]
        );
    }

    #[test]
    fn eight_bit_palette_and_errors() {
        let pal: Vec<[u8; 3]> = (0..3).map(|i| [i, i, i]).collect();
        let mut out = Vec::new();
        expand_palette(&[2, 0, 1, 1], 2, 2, &pal, &mut out).unwrap();
        assert_eq!(out, vec![2, 2, 2, 0, 0, 0, 1, 1, 1, 1, 1, 1]);
        assert!(expand_palette(&[3, 0, 0, 0], 2, 2, &pal, &mut Vec::new()).is_err());
        assert!(expand_palette(&[0, 0, 0], 2, 2, &pal, &mut Vec::new()).is_err());
        // single-colour palette uses 1 bpp: bit 1 is out of range.
        assert!(expand_palette(&[0x80], 1, 1, &PAL2[..1], &mut Vec::new()).is_err());
    }

    #[test]
    fn gradient_roundtrip_against_reference_filter() {
        let (w, h) = (7usize, 5usize);
        let img: Vec<u8> = (0..w * h * 3)
            .map(|i| ((i * 37 + i / 5 * 11) % 256) as u8)
            .collect();
        // Reference forward filter from the spec formula.
        let at = |x: isize, y: isize, c: usize| -> i16 {
            if x < 0 || y < 0 {
                0
            } else {
                i16::from(img[(y as usize * w + x as usize) * 3 + c])
            }
        };
        let mut filtered = vec![0u8; img.len()];
        for y in 0..h as isize {
            for x in 0..w as isize {
                for c in 0..3 {
                    let p = (at(x - 1, y, c) + at(x, y - 1, c) - at(x - 1, y - 1, c)).clamp(0, 255);
                    filtered[(y as usize * w + x as usize) * 3 + c] = (at(x, y, c) - p) as u8; // wraps modulo 256
                }
            }
        }
        gradient_unfilter(&mut filtered, w);
        assert_eq!(filtered, img);
    }

    #[test]
    fn gradient_degenerate_sizes() {
        gradient_unfilter(&mut [], 0);
        let mut one = [10, 20, 30];
        gradient_unfilter(&mut one, 1);
        assert_eq!(one, [10, 20, 30]);
    }
}
