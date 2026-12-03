//! Server-to-client messages (RFC 6143 §7.6): FramebufferUpdate, SetColourMapEntries (refused:
//! the client is true-colour only), Bell, ServerCutText.
//!
//! A FramebufferUpdate is decoded rectangle by rectangle straight into the [`Framebuffer`]; the
//! pseudo-encodings that change session state (size, cursor, QEMU key support) are collected in
//! an [`UpdateReport`] for the session loop to act on once the whole update was read. Any
//! malformed input is a fatal error: zlib streams cannot be resynchronized.

use redesk_core::session::PointerUpdate;
use tokio::io::AsyncRead;

use crate::clipboard::{ServerCutText, read_cut_text};
use crate::encodings::{Decoders, RectHeader, RectOutcome, Screen, ids};
use crate::error::{Result, VncError};
use crate::framebuffer::Framebuffer;
use crate::limits::Limits;
use crate::wire::WireReader;

pub const MSG_FRAMEBUFFER_UPDATE: u8 = 0;
pub const MSG_SET_COLOUR_MAP_ENTRIES: u8 = 1;
pub const MSG_BELL: u8 = 2;
pub const MSG_SERVER_CUT_TEXT: u8 = 3;

/// Side effects of one FramebufferUpdate, besides the pixels in the framebuffer.
#[derive(Debug, Default, PartialEq)]
pub struct UpdateReport {
    /// Rectangles read (LastRect and pseudo rectangles included).
    pub rects: u32,
    /// The framebuffer was reallocated to this size during the update.
    pub resized: Option<(u32, u32)>,
    /// Newest pointer shape in this update.
    pub cursor: Option<PointerUpdate>,
    /// An ExtendedDesktopSize rectangle was seen: the server supports client resizes.
    pub extended_desktop_size: bool,
    /// Newest screen layout from ExtendedDesktopSize.
    pub screens: Option<Vec<Screen>>,
    /// Outcome of a SetDesktopSize we sent (`reason == 1`): status 0 = OK.
    pub resize_status: Option<u16>,
    /// The server advertised the QEMU Extended Key Event pseudo-encoding.
    pub qemu_key: bool,
}

#[derive(Debug, PartialEq)]
pub enum ServerMessage {
    Update(UpdateReport),
    Bell,
    /// `None`: an oversized message that was skipped.
    CutText(Option<ServerCutText>),
}

/// Reads one complete server message.
pub async fn read_message<R: AsyncRead + Unpin>(
    r: &mut WireReader<R>,
    decoders: &mut Decoders,
    fb: &mut Framebuffer,
    limits: &Limits,
) -> Result<ServerMessage> {
    match r.u8().await? {
        MSG_FRAMEBUFFER_UPDATE => {
            r.skip(1).await?;
            let count = r.u16().await?;
            Ok(ServerMessage::Update(
                read_update(r, decoders, fb, limits, count).await?,
            ))
        }
        MSG_SET_COLOUR_MAP_ENTRIES => Err(VncError::unsupported(
            "SetColourMapEntries: the client only supports true-colour pixel formats",
        )),
        MSG_BELL => Ok(ServerMessage::Bell),
        MSG_SERVER_CUT_TEXT => {
            r.skip(3).await?;
            Ok(ServerMessage::CutText(read_cut_text(r, limits).await?))
        }
        other => Err(VncError::protocol(format!(
            "unknown server message type {other}"
        ))),
    }
}

/// Reads the rectangles of an update (`count` from the header; LastRect ends it early).
pub async fn read_update<R: AsyncRead + Unpin>(
    r: &mut WireReader<R>,
    decoders: &mut Decoders,
    fb: &mut Framebuffer,
    limits: &Limits,
    count: u16,
) -> Result<UpdateReport> {
    if u32::from(count) > limits.max_rects_per_update {
        return Err(VncError::limit(format!(
            "{count} rectangles in one update > cap {}",
            limits.max_rects_per_update
        )));
    }
    let mut report = UpdateReport::default();
    for _ in 0..count {
        let header = RectHeader::read(r).await?;
        report.rects += 1;
        // QEMU key support is announced by a rectangle without payload.
        if header.encoding == ids::QEMU_EXTENDED_KEY {
            report.qemu_key = true;
            continue;
        }
        // Extended Clipboard is negotiated through ServerCutText caps; a rectangle with this
        // encoding carries no payload and is only an advertisement.
        if header.encoding == ids::EXTENDED_CLIPBOARD {
            continue;
        }
        match decoders.decode(r, header, fb).await? {
            RectOutcome::Drawn => {}
            RectOutcome::Cursor(p) => report.cursor = Some(p),
            RectOutcome::LastRect => break,
            RectOutcome::DesktopSize { width, height } => {
                apply_size(fb, limits, u32::from(width), u32::from(height), &mut report)?;
            }
            RectOutcome::ExtendedDesktopSize {
                reason,
                status,
                width,
                height,
                screens,
            } => {
                report.extended_desktop_size = true;
                if reason == 1 {
                    report.resize_status = Some(status);
                }
                // A non-zero status answers a failed request: the size did not change.
                if status == 0 {
                    apply_size(fb, limits, u32::from(width), u32::from(height), &mut report)?;
                    report.screens = Some(screens);
                }
            }
        }
    }
    Ok(report)
}

fn apply_size(
    fb: &mut Framebuffer,
    limits: &Limits,
    width: u32,
    height: u32,
    report: &mut UpdateReport,
) -> Result<()> {
    if (fb.width(), fb.height()) != (width, height) {
        fb.resize(width, height, limits)?;
        report.resized = Some((width, height));
    }
    Ok(())
}
