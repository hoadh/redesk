//! Bounds applied to everything the server sends. Every parser and decoder takes these; nothing
//! allocates from a server-supplied length without checking it here first.
//!
//! OWNER: decoders work package. Defaults are fixed by the phase plan; only add fields.

/// Hard caps for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Framebuffer width / height cap (per axis, same policy as the presenter).
    pub max_fb_width: u32,
    pub max_fb_height: u32,
    /// Clipboard text in either direction (bytes, after decompression).
    pub max_clipboard: usize,
    /// Desktop name and other server strings.
    pub max_name: usize,
    /// Tight palette entries.
    pub max_tight_palette: usize,
    /// Cursor pseudo-encoding width / height.
    pub max_cursor_side: u32,
    /// Rectangles in one FramebufferUpdate (LastRect uses 0xFFFF).
    pub max_rects_per_update: u32,
    /// Compressed chunk (ZRLE / Tight zlib / JPEG) length cap.
    pub max_compressed: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_fb_width: 8192,
            max_fb_height: 8192,
            max_clipboard: 10 * 1024 * 1024,
            max_name: 4096,
            max_tight_palette: 256,
            max_cursor_side: 256,
            max_rects_per_update: 65_535,
            max_compressed: 64 * 1024 * 1024,
        }
    }
}
