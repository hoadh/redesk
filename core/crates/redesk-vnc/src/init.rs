//! Initialization phase (RFC 6143 §7.3): ClientInit, ServerInit, then the client announces the
//! pixel format and encodings it wants.

use redesk_core::profile::VncSettings;

use crate::error::{Result, VncError};
use crate::limits::Limits;
use crate::pixel_format::set_pixel_format_message;
use crate::quality_presets::{encodings_for, set_encodings_message};
use crate::stream::Io;

/// What the server announced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    /// Desktop name, untrusted. Sanitize through `SessionEvents::set_title` before display.
    pub name: String,
}

/// ClientInit -> ServerInit -> SetPixelFormat -> SetEncodings. Returns the desktop geometry and
/// name plus the encoding list that was requested.
pub async fn run(
    io: &mut Io,
    settings: &VncSettings,
    limits: &Limits,
) -> Result<(ServerInit, Vec<i32>)> {
    io.send(&[u8::from(settings.shared)]).await?;

    let width = io.u16().await?;
    let height = io.u16().await?;
    // The server's own pixel format is irrelevant: we overwrite it right away.
    io.skip(16).await?;
    let name_len = io.u32().await? as usize;
    let name_bytes = io.bytes(name_len, limits.max_name, "desktop name").await?;
    if width == 0 || height == 0 {
        return Err(VncError::protocol("ServerInit with an empty desktop"));
    }
    let init = ServerInit {
        width,
        height,
        name: String::from_utf8_lossy(&name_bytes).into_owned(),
    };

    let encodings = encodings_for(settings);
    let mut msg = Vec::with_capacity(20 + 4 + 4 * encodings.len());
    msg.extend_from_slice(&set_pixel_format_message());
    msg.extend_from_slice(&set_encodings_message(&encodings));
    io.send(&msg).await?;
    Ok((init, encodings))
}
