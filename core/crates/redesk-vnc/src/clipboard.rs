//! Clipboard over RFB: legacy cut text (ISO 8859-1) and the Extended Clipboard pseudo-encoding
//! (caps / request / peek / notify / provide, zlib, UTF-8 text only), per the public rfbproto
//! description.
//!
//! Policy:
//! * Nothing is sent or applied when the profile turns the clipboard off.
//! * Local text is announced only when the platform says it changed (`Clipboard::on_local_change`,
//!   which already follows the focus rule: only the focused session is notified). Extended mode
//!   announces with `Notify` and sends the content on `Request`; legacy mode pushes the text.
//! * Sizes are capped by [`Limits::max_clipboard`] in both directions, and an oversized incoming
//!   message is skipped (never allocated) instead of killing the session.
//! * Extended messages are only sent after the server's Caps arrived: a server without the
//!   extension would read the negative length as garbage.

use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use tokio::io::AsyncRead;
use zeroize::Zeroizing;

use crate::client_messages::{MSG_CLIENT_CUT_TEXT, client_cut_text};
use crate::error::{Result, VncError};
use crate::limits::Limits;
use crate::wire::WireReader;

pub mod flags {
    pub const FORMAT_TEXT: u32 = 1 << 0;
    /// Bits 0..=15 are formats (text, rtf, html, dib, files, ...).
    pub const FORMAT_MASK: u32 = 0xFFFF;
    pub const ACTION_CAPS: u32 = 1 << 24;
    pub const ACTION_REQUEST: u32 = 1 << 25;
    pub const ACTION_PEEK: u32 = 1 << 26;
    pub const ACTION_NOTIFY: u32 = 1 << 27;
    pub const ACTION_PROVIDE: u32 = 1 << 28;
}

/// A ServerCutText message as it came off the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerCutText {
    /// Legacy: Latin-1 bytes.
    Legacy(Vec<u8>),
    /// Extended: flags word plus the payload that follows it.
    Extended { flags: u32, data: Vec<u8> },
}

/// Reads the rest of a ServerCutText (after the type byte and 3 padding bytes were consumed).
/// `None` = the message exceeded the cap and was skipped.
pub async fn read_cut_text<R: AsyncRead + Unpin>(
    r: &mut WireReader<R>,
    limits: &Limits,
) -> Result<Option<ServerCutText>> {
    let raw = r.i32().await?;
    if raw >= 0 {
        let len = raw as usize;
        if len > limits.max_clipboard {
            tracing::warn!(len, "legacy cut text over the cap skipped");
            r.skip(len).await?;
            return Ok(None);
        }
        return Ok(Some(ServerCutText::Legacy(
            r.bytes(len, limits.max_clipboard, "cut text").await?,
        )));
    }
    // Extended clipboard: the negative length counts the flags word plus the payload.
    let len = raw.unsigned_abs() as usize;
    if len < 4 {
        return Err(VncError::protocol(
            "extended clipboard message shorter than its flags",
        ));
    }
    // The compressed Provide payload may be a bit larger than the text it carries.
    let cap = limits.max_clipboard.saturating_add(64 * 1024);
    if len - 4 > cap {
        tracing::warn!(len, "extended clipboard message over the cap skipped");
        r.skip(len).await?;
        return Ok(None);
    }
    let flags = r.u32().await?;
    let data = r.bytes(len - 4, cap, "extended clipboard").await?;
    Ok(Some(ServerCutText::Extended { flags, data }))
}

/// A parsed Extended Clipboard message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtMessage {
    Caps {
        formats: u32,
        actions: u32,
        /// Largest text the peer accepts unsolicited (`None` = no text support).
        text_max: Option<u32>,
    },
    Request(u32),
    Peek,
    Notify(u32),
    /// `text` is `None` when the Provide carried no text format.
    Provide {
        text: Option<String>,
    },
}

/// Parses one Extended Clipboard message. `max_text` bounds the decompressed output.
pub fn parse_ext(flags: u32, data: &[u8], max_text: usize) -> Result<ExtMessage> {
    use flags::*;
    let formats = flags & FORMAT_MASK;
    if flags & ACTION_CAPS != 0 {
        let mut text_max = None;
        let mut rest = data;
        for bit in 0..16 {
            if formats & (1 << bit) == 0 {
                continue;
            }
            let (head, tail) = rest
                .split_first_chunk::<4>()
                .ok_or_else(|| VncError::protocol("clipboard caps truncated"))?;
            if bit == 0 {
                text_max = Some(u32::from_be_bytes(*head));
            }
            rest = tail;
        }
        return Ok(ExtMessage::Caps {
            formats,
            actions: flags & 0xFF00_0000,
            text_max,
        });
    }
    if flags & ACTION_PEEK != 0 {
        return Ok(ExtMessage::Peek);
    }
    if flags & ACTION_NOTIFY != 0 {
        return Ok(ExtMessage::Notify(formats));
    }
    if flags & ACTION_REQUEST != 0 {
        return Ok(ExtMessage::Request(formats));
    }
    if flags & ACTION_PROVIDE != 0 {
        return parse_provide(formats, data, max_text);
    }
    Err(VncError::protocol("clipboard message without an action"))
}

fn parse_provide(formats: u32, data: &[u8], max_text: usize) -> Result<ExtMessage> {
    // Output bound: the text plus 4 length bytes per possible format, one byte past the cap
    // makes an overflow detectable. Bombs end at the `take`.
    let bound = (max_text as u64).saturating_add(64);
    let mut plain = Vec::new();
    ZlibDecoder::new(data)
        .take(bound.saturating_add(1))
        .read_to_end(&mut plain)
        .map_err(|e| VncError::protocol(format!("clipboard zlib: {e}")))?;
    if plain.len() as u64 > bound {
        return Err(VncError::limit("clipboard provide larger than the cap"));
    }
    let mut rest = plain.as_slice();
    let mut text = None;
    for bit in 0..16 {
        if formats & (1 << bit) == 0 {
            continue;
        }
        let (head, tail) = rest
            .split_first_chunk::<4>()
            .ok_or_else(|| VncError::protocol("clipboard provide truncated"))?;
        let len = u32::from_be_bytes(*head) as usize;
        if tail.len() < len {
            return Err(VncError::protocol("clipboard provide length past the data"));
        }
        let (body, tail) = tail.split_at(len);
        if bit == 0 {
            if body.len() > max_text {
                return Err(VncError::limit("clipboard text larger than the cap"));
            }
            let body = body.strip_suffix(&[0]).unwrap_or(body);
            text = Some(String::from_utf8_lossy(body).into_owned());
        }
        rest = tail;
    }
    Ok(ExtMessage::Provide { text })
}

fn ext_message(flags: u32, data: &[u8]) -> Vec<u8> {
    let len = i32::try_from(4 + data.len()).unwrap_or(i32::MAX);
    let mut m = Vec::with_capacity(12 + data.len());
    m.extend_from_slice(&[MSG_CLIENT_CUT_TEXT, 0, 0, 0]);
    m.extend_from_slice(&(-len).to_be_bytes());
    m.extend_from_slice(&flags.to_be_bytes());
    m.extend_from_slice(data);
    m
}

/// Our Caps reply: text only, the full action set, `max_text` as the unsolicited limit.
pub fn caps_message(max_text: usize) -> Vec<u8> {
    use flags::*;
    let flags =
        ACTION_CAPS | ACTION_REQUEST | ACTION_PEEK | ACTION_NOTIFY | ACTION_PROVIDE | FORMAT_TEXT;
    let limit = u32::try_from(max_text).unwrap_or(u32::MAX);
    ext_message(flags, &limit.to_be_bytes())
}

pub fn notify_message(formats: u32) -> Vec<u8> {
    ext_message(flags::ACTION_NOTIFY | (formats & flags::FORMAT_MASK), &[])
}

pub fn request_message(formats: u32) -> Vec<u8> {
    ext_message(flags::ACTION_REQUEST | (formats & flags::FORMAT_MASK), &[])
}

/// Provide with a UTF-8 text payload (NUL-terminated inside the zlib stream, per the spec).
pub fn provide_text_message(text: &str) -> Result<Vec<u8>> {
    let mut plain = Zeroizing::new(Vec::with_capacity(text.len() + 5));
    plain.extend_from_slice(
        &u32::try_from(text.len() + 1)
            .unwrap_or(u32::MAX)
            .to_be_bytes(),
    );
    plain.extend_from_slice(text.as_bytes());
    plain.push(0);
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&plain)?;
    let packed = enc.finish()?;
    Ok(ext_message(
        flags::ACTION_PROVIDE | flags::FORMAT_TEXT,
        &packed,
    ))
}

/// Latin-1 -> text (every byte is its own code point).
pub fn latin1_to_string(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// Text -> Latin-1; characters outside it become `?`.
pub fn string_to_latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

/// What the session must do after a server clipboard message.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ClipboardActions {
    /// Messages to write to the server, in order.
    pub replies: Vec<Vec<u8>>,
    /// New local clipboard text.
    pub set_local: Option<String>,
}

/// Clipboard protocol state for one session.
#[derive(Debug)]
pub struct ClipboardBridge {
    enabled: bool,
    max_text: usize,
    /// The server announced Extended Clipboard caps with text support.
    ext: bool,
    /// Largest unsolicited text the server takes (0 = unlimited).
    peer_text_max: u32,
    /// We told the server (Notify) that local text exists: only then may it pull it with
    /// Request / Peek. The server cannot read the local clipboard unannounced.
    announced: bool,
}

impl ClipboardBridge {
    pub fn new(enabled: bool, limits: &Limits) -> Self {
        Self {
            enabled,
            max_text: limits.max_clipboard,
            ext: false,
            peer_text_max: 0,
            announced: false,
        }
    }

    pub fn extended(&self) -> bool {
        self.ext
    }

    /// Handles a server message. `local_text` is only called when the answer needs the local
    /// clipboard (lazy, so a disabled clipboard never reads it).
    pub fn on_server(
        &mut self,
        msg: ServerCutText,
        local_text: impl FnOnce() -> Option<Zeroizing<String>>,
    ) -> ClipboardActions {
        let mut actions = ClipboardActions::default();
        match msg {
            ServerCutText::Legacy(bytes) => {
                if self.enabled {
                    actions.set_local = Some(latin1_to_string(&bytes));
                }
            }
            ServerCutText::Extended { flags, data } => {
                match parse_ext(flags, &data, self.max_text) {
                    Ok(m) => self.on_ext(m, local_text, &mut actions),
                    Err(e) => tracing::warn!(error = %e, "extended clipboard message ignored"),
                }
            }
        }
        actions
    }

    fn on_ext(
        &mut self,
        msg: ExtMessage,
        local_text: impl FnOnce() -> Option<Zeroizing<String>>,
        actions: &mut ClipboardActions,
    ) {
        match msg {
            ExtMessage::Caps {
                formats, text_max, ..
            } => {
                // With the clipboard off the extension is not negotiated at all.
                self.ext = self.enabled && formats & flags::FORMAT_TEXT != 0;
                self.peer_text_max = text_max.unwrap_or(0);
                if self.ext {
                    actions.replies.push(caps_message(self.max_text));
                }
            }
            ExtMessage::Notify(formats) => {
                if self.enabled && formats & flags::FORMAT_TEXT != 0 {
                    actions.replies.push(request_message(flags::FORMAT_TEXT));
                }
            }
            ExtMessage::Request(formats) => {
                if self.enabled && self.announced && formats & flags::FORMAT_TEXT != 0 {
                    self.provide(local_text(), actions);
                }
            }
            ExtMessage::Peek => {
                let has =
                    self.enabled && self.announced && local_text().is_some_and(|t| !t.is_empty());
                actions
                    .replies
                    .push(notify_message(if has { flags::FORMAT_TEXT } else { 0 }));
            }
            ExtMessage::Provide { text } => {
                if self.enabled {
                    actions.set_local = text;
                }
            }
        }
    }

    fn provide(&self, text: Option<Zeroizing<String>>, actions: &mut ClipboardActions) {
        let Some(text) = text.filter(|t| t.len() <= self.max_text) else {
            return;
        };
        match provide_text_message(&text) {
            Ok(m) => actions.replies.push(m),
            Err(e) => tracing::warn!(error = %e, "clipboard provide failed"),
        }
    }

    /// The platform says the local clipboard has new text (focused session only).
    /// Returns the message to send, if any.
    pub fn on_local_change(&mut self, text: Option<Zeroizing<String>>) -> Option<Vec<u8>> {
        if !self.enabled {
            return None;
        }
        let text = text.filter(|t| !t.is_empty())?;
        if text.len() > self.max_text {
            tracing::warn!(len = text.len(), "local clipboard over the cap not sent");
            return None;
        }
        if self.ext {
            self.announced = true;
            return Some(notify_message(flags::FORMAT_TEXT));
        }
        Some(client_cut_text(&string_to_latin1(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits::default()
    }

    #[test]
    fn provide_round_trips_through_zlib() {
        let msg = provide_text_message("h\u{e9}llo \u{20AC}").unwrap();
        // Strip header: type, pad(3), length(4), flags(4).
        let flags = u32::from_be_bytes(msg[8..12].try_into().unwrap());
        let parsed = parse_ext(flags, &msg[12..], 1024).unwrap();
        assert_eq!(
            parsed,
            ExtMessage::Provide {
                text: Some("h\u{e9}llo \u{20AC}".into())
            }
        );
        let len = i32::from_be_bytes(msg[4..8].try_into().unwrap());
        assert_eq!(len, -(msg.len() as i32 - 8));
    }

    #[test]
    fn provide_over_the_cap_is_rejected() {
        let msg = provide_text_message(&"x".repeat(5000)).unwrap();
        let flags = u32::from_be_bytes(msg[8..12].try_into().unwrap());
        assert!(matches!(
            parse_ext(flags, &msg[12..], 100),
            Err(VncError::Limit(_))
        ));
    }

    #[test]
    fn zlib_bomb_stays_bounded() {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&vec![0u8; 8 * 1024 * 1024]).unwrap();
        let bomb = enc.finish().unwrap();
        assert!(matches!(
            parse_ext(flags::ACTION_PROVIDE | flags::FORMAT_TEXT, &bomb, 1024),
            Err(VncError::Limit(_))
        ));
    }

    #[test]
    fn caps_parse_and_truncated_caps_fail() {
        let f = flags::ACTION_CAPS | flags::ACTION_PROVIDE | flags::FORMAT_TEXT;
        let m = parse_ext(f, &4096u32.to_be_bytes(), 10).unwrap();
        assert_eq!(
            m,
            ExtMessage::Caps {
                formats: 1,
                actions: flags::ACTION_CAPS | flags::ACTION_PROVIDE,
                text_max: Some(4096)
            }
        );
        assert!(parse_ext(f, &[0, 0], 10).is_err());
        assert!(parse_ext(0, &[], 10).is_err(), "no action");
    }

    #[test]
    fn latin1_conversion_is_lossy_only_outside_latin1() {
        assert_eq!(latin1_to_string(&[0x68, 0xE9]), "h\u{e9}");
        assert_eq!(string_to_latin1("h\u{e9}\u{20AC}"), vec![0x68, 0xE9, b'?']);
    }

    #[test]
    fn bridge_negotiates_then_notifies_and_provides() {
        let mut b = ClipboardBridge::new(true, &limits());
        // Before caps: legacy push.
        let legacy = b
            .on_local_change(Some(Zeroizing::new("abc".into())))
            .unwrap();
        assert_eq!(legacy, client_cut_text(b"abc"));
        let caps = ServerCutText::Extended {
            flags: flags::ACTION_CAPS | flags::FORMAT_TEXT | flags::ACTION_PROVIDE,
            data: 1000u32.to_be_bytes().to_vec(),
        };
        let a = b.on_server(caps, || None);
        assert_eq!(a.replies, vec![caps_message(limits().max_clipboard)]);
        assert!(b.extended());
        assert_eq!(
            b.on_local_change(Some(Zeroizing::new("abc".into())))
                .unwrap(),
            notify_message(flags::FORMAT_TEXT)
        );
        let req = ServerCutText::Extended {
            flags: flags::ACTION_REQUEST | flags::FORMAT_TEXT,
            data: vec![],
        };
        let a = b.on_server(req, || Some(Zeroizing::new("abc".into())));
        assert_eq!(a.replies, vec![provide_text_message("abc").unwrap()]);
        let notify = ServerCutText::Extended {
            flags: flags::ACTION_NOTIFY | flags::FORMAT_TEXT,
            data: vec![],
        };
        assert_eq!(
            b.on_server(notify, || None).replies,
            vec![request_message(flags::FORMAT_TEXT)]
        );
    }

    #[test]
    fn disabled_bridge_is_silent_in_both_directions() {
        let mut b = ClipboardBridge::new(false, &limits());
        assert!(
            b.on_local_change(Some(Zeroizing::new("secret".into())))
                .is_none()
        );
        let a = b.on_server(ServerCutText::Legacy(b"x".to_vec()), || {
            panic!("local clipboard must not be read")
        });
        assert_eq!(a, ClipboardActions::default());
        let req = ServerCutText::Extended {
            flags: flags::ACTION_REQUEST | flags::FORMAT_TEXT,
            data: vec![],
        };
        let a = b.on_server(req, || panic!("local clipboard must not be read"));
        assert!(a.replies.is_empty());
    }

    #[tokio::test]
    async fn reader_skips_oversized_and_rejects_short_extended() {
        let mut l = limits();
        l.max_clipboard = 8;
        let mut data = Vec::new();
        data.extend_from_slice(&100i32.to_be_bytes());
        data.extend_from_slice(&[7u8; 100]);
        data.extend_from_slice(&3i32.to_be_bytes()); // legacy len 3 follows
        data.extend_from_slice(b"abc");
        data.extend_from_slice(&(-2i32).to_be_bytes());
        let mut r = WireReader::new(&data[..]);
        assert_eq!(read_cut_text(&mut r, &l).await.unwrap(), None);
        assert_eq!(
            read_cut_text(&mut r, &l).await.unwrap(),
            Some(ServerCutText::Legacy(b"abc".to_vec()))
        );
        assert!(read_cut_text(&mut r, &l).await.is_err());
    }

    #[test]
    fn server_cannot_pull_unannounced_local_text() {
        let mut b = ClipboardBridge::new(true, &limits());
        let caps = ServerCutText::Extended {
            flags: flags::ACTION_CAPS | flags::FORMAT_TEXT,
            data: 1000u32.to_be_bytes().to_vec(),
        };
        let _ = b.on_server(caps, || None);
        let req = ServerCutText::Extended {
            flags: flags::ACTION_REQUEST | flags::FORMAT_TEXT,
            data: vec![],
        };
        let a = b.on_server(req, || panic!("local clipboard must not be read"));
        assert!(a.replies.is_empty(), "no Notify was sent, so no Provide");
        let peek = ServerCutText::Extended {
            flags: flags::ACTION_PEEK,
            data: vec![],
        };
        let a = b.on_server(peek, || panic!("local clipboard must not be read"));
        assert_eq!(a.replies, vec![notify_message(0)], "peek answers: nothing");
    }

    #[test]
    fn clipboard_off_does_not_negotiate_the_extension() {
        let mut b = ClipboardBridge::new(false, &limits());
        let caps = ServerCutText::Extended {
            flags: flags::ACTION_CAPS | flags::FORMAT_TEXT,
            data: 1000u32.to_be_bytes().to_vec(),
        };
        let a = b.on_server(caps, || None);
        assert!(a.replies.is_empty());
        assert!(!b.extended());
    }
}
