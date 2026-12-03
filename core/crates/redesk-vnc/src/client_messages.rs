//! Client-to-server messages (RFC 6143 §7.5 plus ExtendedDesktopSize / QEMU extended key).
//! Pure encoders: they build the exact bytes, the session writes them.

use crate::encodings::Screen;

pub const MSG_FRAMEBUFFER_UPDATE_REQUEST: u8 = 3;
pub const MSG_KEY_EVENT: u8 = 4;
pub const MSG_POINTER_EVENT: u8 = 5;
pub const MSG_CLIENT_CUT_TEXT: u8 = 6;
pub const MSG_SET_DESKTOP_SIZE: u8 = 251;
pub const MSG_QEMU: u8 = 255;

/// FramebufferUpdateRequest. `incremental = false` asks for the whole area again.
pub fn framebuffer_update_request(
    incremental: bool,
    x: u16,
    y: u16,
    width: u16,
    height: u16,
) -> [u8; 10] {
    let mut m = [0u8; 10];
    m[0] = MSG_FRAMEBUFFER_UPDATE_REQUEST;
    m[1] = u8::from(incremental);
    m[2..4].copy_from_slice(&x.to_be_bytes());
    m[4..6].copy_from_slice(&y.to_be_bytes());
    m[6..8].copy_from_slice(&width.to_be_bytes());
    m[8..10].copy_from_slice(&height.to_be_bytes());
    m
}

/// Standard KeyEvent: an X keysym press or release.
pub fn key_event(down: bool, keysym: u32) -> [u8; 8] {
    let mut m = [0u8; 8];
    m[0] = MSG_KEY_EVENT;
    m[1] = u8::from(down);
    m[4..8].copy_from_slice(&keysym.to_be_bytes());
    m
}

/// QEMU Extended Key Event: keysym plus the XT scancode (extended keys as `0x80 | code`).
/// Only valid after the server advertised the pseudo-encoding.
pub fn qemu_key_event(down: bool, keysym: u32, xt_keycode: u32) -> [u8; 12] {
    let mut m = [0u8; 12];
    m[0] = MSG_QEMU;
    m[1] = 0; // submessage: extended key event
    m[2..4].copy_from_slice(&u16::from(down).to_be_bytes());
    m[4..8].copy_from_slice(&keysym.to_be_bytes());
    m[8..12].copy_from_slice(&xt_keycode.to_be_bytes());
    m
}

/// PointerEvent. `mask` bit n = button n+1 (wheel up/down = bits 3/4, left/right = bits 5/6).
pub fn pointer_event(mask: u8, x: u16, y: u16) -> [u8; 6] {
    let mut m = [0u8; 6];
    m[0] = MSG_POINTER_EVENT;
    m[1] = mask;
    m[2..4].copy_from_slice(&x.to_be_bytes());
    m[4..6].copy_from_slice(&y.to_be_bytes());
    m
}

/// Legacy ClientCutText. `latin1` must already be ISO 8859-1 bytes.
pub fn client_cut_text(latin1: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(8 + latin1.len());
    m.extend_from_slice(&[MSG_CLIENT_CUT_TEXT, 0, 0, 0]);
    m.extend_from_slice(
        &u32::try_from(latin1.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes(),
    );
    m.extend_from_slice(latin1);
    m
}

/// SetDesktopSize (ExtendedDesktopSize). `screens` is the layout to request.
pub fn set_desktop_size(width: u16, height: u16, screens: &[Screen]) -> Vec<u8> {
    let count = u8::try_from(screens.len()).unwrap_or(u8::MAX);
    let mut m = Vec::with_capacity(8 + 16 * usize::from(count));
    m.extend_from_slice(&[MSG_SET_DESKTOP_SIZE, 0]);
    m.extend_from_slice(&width.to_be_bytes());
    m.extend_from_slice(&height.to_be_bytes());
    m.extend_from_slice(&[count, 0]);
    for s in screens.iter().take(usize::from(count)) {
        m.extend_from_slice(&s.id.to_be_bytes());
        m.extend_from_slice(&s.x.to_be_bytes());
        m.extend_from_slice(&s.y.to_be_bytes());
        m.extend_from_slice(&s.width.to_be_bytes());
        m.extend_from_slice(&s.height.to_be_bytes());
        m.extend_from_slice(&s.flags.to_be_bytes());
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_messages_are_byte_exact() {
        assert_eq!(
            framebuffer_update_request(true, 1, 2, 800, 600),
            [3, 1, 0, 1, 0, 2, 0x03, 0x20, 0x02, 0x58]
        );
        assert_eq!(key_event(true, 0xFF0D), [4, 1, 0, 0, 0, 0, 0xFF, 0x0D]);
        assert_eq!(pointer_event(0b101, 300, 7), [5, 5, 1, 44, 0, 7]);
        assert_eq!(
            qemu_key_event(false, 0x61, 0x1E),
            [255, 0, 0, 0, 0, 0, 0, 0x61, 0, 0, 0, 0x1E]
        );
    }

    #[test]
    fn variable_messages() {
        assert_eq!(client_cut_text(b"hi"), [6, 0, 0, 0, 0, 0, 0, 2, b'h', b'i']);
        let s = Screen {
            id: 7,
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            flags: 0,
        };
        let m = set_desktop_size(640, 480, &[s]);
        assert_eq!(m.len(), 8 + 16);
        assert_eq!(&m[..8], &[251, 0, 0x02, 0x80, 0x01, 0xE0, 1, 0]);
        assert_eq!(&m[8..12], &7u32.to_be_bytes());
    }
}
