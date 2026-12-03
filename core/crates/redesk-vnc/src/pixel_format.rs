//! The one pixel format this client asks for: 32 bpp, depth 24, little-endian true colour with
//! red at bit 16, green at 8, blue at 0. In memory that is B, G, R, X per pixel: the presenter's
//! native BGRA, so no per-pixel conversion happens client side and ZRLE CPIXELs are 3 bytes.

/// Wire form of the PIXEL_FORMAT structure (RFC 6143 §7.4), 16 bytes.
pub const BGRX_PIXEL_FORMAT: [u8; 16] = [
    32, // bits-per-pixel
    24, // depth
    0,  // big-endian-flag
    1,  // true-colour-flag
    0, 255, // red-max
    0, 255, // green-max
    0, 255, // blue-max
    16,  // red-shift
    8,   // green-shift
    0,   // blue-shift
    0, 0, 0, // padding
];

/// Complete SetPixelFormat message (type 0, 3 bytes padding, pixel format).
pub fn set_pixel_format_message() -> [u8; 20] {
    let mut msg = [0u8; 20];
    msg[4..].copy_from_slice(&BGRX_PIXEL_FORMAT);
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_layout_matches_rfc_6143() {
        let msg = set_pixel_format_message();
        assert_eq!(msg.len(), 20);
        assert_eq!(&msg[..4], &[0, 0, 0, 0], "type 0 plus padding");
        assert_eq!(msg[4], 32, "bpp");
        assert_eq!(msg[5], 24, "depth");
        assert_eq!(msg[6], 0, "little endian");
        assert_eq!(msg[7], 1, "true colour");
        assert_eq!(u16::from_be_bytes([msg[8], msg[9]]), 255);
        assert_eq!(&msg[14..17], &[16, 8, 0], "R16 G8 B0");
    }
}
