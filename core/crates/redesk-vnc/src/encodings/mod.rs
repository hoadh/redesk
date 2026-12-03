//! Rectangle decoders. Entry point: [`Decoders::decode`], called once per rectangle header of a
//! FramebufferUpdate. Pixel encodings draw into the [`Framebuffer`] and mark it dirty; pseudo
//! encodings return what the session must act on.
//!
//! OWNER: decoders work package. The public items below are the contract the session code is
//! written against; do not change them without updating both sides.

use redesk_core::session::{PointerUpdate, Rect};
use tokio::io::AsyncRead;

use crate::error::{Result, VncError};
use crate::framebuffer::Framebuffer;
use crate::limits::Limits;
use crate::wire::WireReader;

mod byte_reader;
mod copyrect;
mod cursor;
mod desktop_size;
mod hextile;
mod last_rect;
mod raw;
mod tight;
mod tight_filters;
mod tight_jpeg;
mod zrle;

/// RFB encoding numbers (RFC 6143 §7.7, rfbproto community registry).
pub mod ids {
    pub const RAW: i32 = 0;
    pub const COPY_RECT: i32 = 1;
    pub const HEXTILE: i32 = 5;
    pub const TIGHT: i32 = 7;
    pub const ZRLE: i32 = 16;
    /// Tight JPEG quality level 0..=9 is `TIGHT_QUALITY_0 + level`.
    pub const TIGHT_QUALITY_0: i32 = -32;
    /// Tight compression level 0..=9 is `TIGHT_COMPRESS_0 + level`.
    pub const TIGHT_COMPRESS_0: i32 = -256;
    pub const DESKTOP_SIZE: i32 = -223;
    pub const LAST_RECT: i32 = -224;
    pub const CURSOR: i32 = -239;
    pub const QEMU_EXTENDED_KEY: i32 = -258;
    pub const EXTENDED_DESKTOP_SIZE: i32 = -308;
    pub const EXTENDED_CLIPBOARD: i32 = 0xC0A1_E5CE_u32 as i32;
}

/// One rectangle header of a FramebufferUpdate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectHeader {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub encoding: i32,
}

impl RectHeader {
    pub async fn read<R: AsyncRead + Unpin>(r: &mut WireReader<R>) -> Result<Self> {
        Ok(Self {
            x: r.u16().await?,
            y: r.u16().await?,
            width: r.u16().await?,
            height: r.u16().await?,
            encoding: r.i32().await?,
        })
    }
}

/// One screen of an ExtendedDesktopSize layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    pub id: u32,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub flags: u32,
}

/// What the session must do after a rectangle.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RectOutcome {
    /// Pixels were drawn and marked dirty.
    Drawn,
    /// Cursor pseudo-encoding: new pointer shape (or hidden).
    Cursor(PointerUpdate),
    /// DesktopSize: the session resizes the framebuffer and the sink.
    DesktopSize { width: u16, height: u16 },
    /// ExtendedDesktopSize. `reason` = rect x (0 server, 1 this client, 2 other client),
    /// `status` = rect y (0 ok, else the SetDesktopSize error code).
    ExtendedDesktopSize {
        reason: u16,
        status: u16,
        width: u16,
        height: u16,
        screens: Vec<Screen>,
    },
    /// LastRect: the update ends here regardless of the announced count.
    LastRect,
}

/// Per-session decoder state (persistent zlib streams of ZRLE and Tight).
#[derive(Debug)]
pub struct Decoders {
    limits: Limits,
    zrle: zrle::ZrleDecoder,
    tight: tight::TightDecoder,
    /// Scratch reused by Raw and Hextile.
    scratch: Vec<u8>,
}

impl Decoders {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            zrle: zrle::ZrleDecoder::new(),
            tight: tight::TightDecoder::new(),
            scratch: Vec::new(),
        }
    }

    /// Decodes one rectangle. Unknown encodings (never requested) are a protocol error.
    ///
    /// Any error is fatal for the session: zlib state and the byte stream cannot be resynchronized.
    pub async fn decode<R: AsyncRead + Unpin>(
        &mut self,
        r: &mut WireReader<R>,
        header: RectHeader,
        fb: &mut Framebuffer,
    ) -> Result<RectOutcome> {
        match header.encoding {
            ids::CURSOR => cursor::decode(r, header, &self.limits)
                .await
                .map(RectOutcome::Cursor),
            ids::DESKTOP_SIZE => desktop_size::desktop_size(header, &self.limits),
            ids::EXTENDED_DESKTOP_SIZE => {
                desktop_size::extended_desktop_size(r, header, &self.limits).await
            }
            ids::LAST_RECT => Ok(last_rect::last_rect()),
            ids::RAW | ids::COPY_RECT | ids::HEXTILE | ids::ZRLE | ids::TIGHT => {
                let rect = fb.check_rect(
                    u32::from(header.x),
                    u32::from(header.y),
                    u32::from(header.width),
                    u32::from(header.height),
                )?;
                self.pixels(r, header.encoding, rect, fb).await?;
                if rect.width > 0 && rect.height > 0 {
                    fb.mark_dirty(rect);
                }
                Ok(RectOutcome::Drawn)
            }
            other => Err(VncError::protocol(format!("unexpected encoding {other}"))),
        }
    }

    async fn pixels<R: AsyncRead + Unpin>(
        &mut self,
        r: &mut WireReader<R>,
        encoding: i32,
        rect: Rect,
        fb: &mut Framebuffer,
    ) -> Result<()> {
        match encoding {
            ids::RAW => raw::decode(r, rect, fb, &mut self.scratch).await,
            ids::COPY_RECT => copyrect::decode(r, rect, fb).await,
            ids::HEXTILE => hextile::decode(r, rect, fb, &mut self.scratch).await,
            ids::ZRLE => self.zrle.decode(r, rect, fb, &self.limits).await,
            _ => self.tight.decode(r, rect, fb, &self.limits).await,
        }
    }
}
