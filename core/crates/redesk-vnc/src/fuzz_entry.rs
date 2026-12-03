//! Entry points for the cargo-fuzz targets (`fuzz/fuzz_targets/{handshake,server_messages,
//! ext_clipboard}.rs`). Not API: hidden from docs, only here so the fuzz crate does not need
//! the crate's internal types. Each function must neither panic nor hang on any input.

use async_trait::async_trait;
use redesk_core::profile::VncAuthMode;
use redesk_core::session::{SessionError, Transport};
use redesk_core::trust::{ChainValidation, VncSecurity};
use redesk_secrets::SecretString;
use tokio::io::{AsyncWriteExt, duplex};

use crate::clipboard::{self, ClipboardBridge, ServerCutText};
use crate::encodings::Decoders;
use crate::framebuffer::Framebuffer;
use crate::handshake::{self, HandshakeEnv};
use crate::limits::Limits;
use crate::security::tls::TlsOptions;
use crate::security::{Credentials, Policy, SecurityHost};
use crate::server_messages::read_message;
use crate::wire::WireReader;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("fuzz runtime")
}

/// Small caps so hostile sizes are rejected cheaply.
fn small_limits() -> Limits {
    Limits {
        max_fb_width: 256,
        max_fb_height: 256,
        max_clipboard: 4096,
        max_name: 512,
        max_compressed: 64 * 1024,
        ..Limits::default()
    }
}

struct Host;

#[async_trait]
impl SecurityHost for Host {
    fn server_name(&self) -> &str {
        "127.0.0.1"
    }
    async fn trust_security(&self, _level: VncSecurity) -> Result<(), SessionError> {
        Ok(())
    }
    async fn trust_certificate(
        &self,
        _leaf: &[u8],
        _chain: ChainValidation,
        _level: VncSecurity,
    ) -> Result<(), SessionError> {
        Ok(())
    }
    async fn credentials(&self) -> Result<Credentials, SessionError> {
        Ok(Credentials {
            username: "u".into(),
            password: Some(SecretString::new("pw".into())),
        })
    }
    fn authenticating(&self) {}
}

/// The handshake against a server that sends exactly `data` and then closes.
pub fn fuzz_handshake(data: &[u8]) {
    runtime().block_on(async {
        let (client, mut server) = duplex(64 * 1024);
        let bytes = data.to_vec();
        let feeder = tokio::spawn(async move {
            let _ = server.write_all(&bytes).await;
            // Dropping the server end closes the stream: the client sees EOF.
        });
        let policy = Policy {
            auth: VncAuthMode::Password,
            allow_unencrypted: true,
            via_tunnel: false,
            has_username: true,
        };
        let limits = small_limits();
        let tls = TlsOptions::default();
        let env = HandshakeEnv {
            policy: &policy,
            host: &Host,
            limits: &limits,
            tls: &tls,
        };
        let stream: Box<dyn Transport> = Box::new(client);
        let _ = handshake::run(stream, &env).await;
        let _ = feeder.await;
    });
}

/// Server messages (updates, cut text, bell, ...) decoded into a small framebuffer.
pub fn fuzz_server_messages(data: &[u8]) {
    runtime().block_on(async {
        let limits = small_limits();
        let Ok(mut fb) = Framebuffer::new(64, 48, &limits) else {
            return;
        };
        let mut decoders = Decoders::new(limits);
        let mut reader = WireReader::new(data);
        // A stream of messages ends at the first error or at EOF.
        for _ in 0..256 {
            if read_message(&mut reader, &mut decoders, &mut fb, &limits)
                .await
                .is_err()
            {
                break;
            }
        }
    });
}

/// Extended Clipboard parsing and the clipboard state machine: the first 4 bytes are the flags
/// word, the rest the payload.
pub fn fuzz_ext_clipboard(data: &[u8]) {
    let Some((head, rest)) = data.split_first_chunk::<4>() else {
        return;
    };
    let flags = u32::from_be_bytes(*head);
    let limits = small_limits();
    let _ = clipboard::parse_ext(flags, rest, limits.max_clipboard);
    let mut bridge = ClipboardBridge::new(true, &limits);
    let _ = bridge.on_server(
        ServerCutText::Extended {
            flags,
            data: rest.to_vec(),
        },
        || Some(zeroize::Zeroizing::new("local".into())),
    );
    let _ = bridge.on_server(ServerCutText::Legacy(rest.to_vec()), || None);
    // And the framing reader over the raw bytes.
    runtime().block_on(async {
        let mut r = WireReader::new(data);
        let _ = clipboard::read_cut_text(&mut r, &limits).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_points_survive_garbage_and_short_inputs() {
        for data in [
            &b""[..],
            b"RFB 003.008\n",
            b"RFB 003.008\n\x01\x02",
            &[0xFF; 64],
            &[0; 64],
        ] {
            fuzz_handshake(data);
            fuzz_server_messages(data);
            fuzz_ext_clipboard(data);
        }
    }
}
