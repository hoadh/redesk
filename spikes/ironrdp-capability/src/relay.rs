//! In-process TCP relay: tunnel simulation (row 10) and wire evidence (rows 1, 2).
//!
//! The client connects to the relay address while using a different TLS/CredSSP server
//! name. The relay counts bytes per direction, timestamps every chunk, and keeps the first
//! client bytes (plaintext X.224 request + TLS ClientHello) for offline parsing.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const CAPTURE_LIMIT: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    ClientToServer,
    ServerToClient,
}

#[derive(Default)]
pub struct RelayStats {
    c2s: AtomicU64,
    s2c: AtomicU64,
    first_c2s: Mutex<Vec<u8>>,
    chunks: Mutex<Vec<(u128, Dir, usize)>>,
}

impl RelayStats {
    pub fn c2s_bytes(&self) -> u64 {
        self.c2s.load(Ordering::SeqCst)
    }

    pub fn s2c_bytes(&self) -> u64 {
        self.s2c.load(Ordering::SeqCst)
    }

    /// First client bytes seen (up to 4 KiB): X.224 Connection Request, then TLS ClientHello.
    pub fn first_c2s(&self) -> Vec<u8> {
        self.first_c2s.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn chunk_log(&self) -> Vec<(u128, Dir, usize)> {
        self.chunks.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

pub struct Relay {
    pub addr: SocketAddr,
    pub stats: Arc<RelayStats>,
}

impl Relay {
    /// Listen on an ephemeral loopback port and relay ONE connection to `upstream`.
    pub async fn start(upstream: String) -> Result<Relay> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("bind relay")?;
        let addr = listener.local_addr()?;
        let stats = Arc::new(RelayStats::default());
        let st = stats.clone();
        tokio::spawn(async move {
            if let Err(e) = serve_one(listener, upstream, st).await {
                tracing::warn!(error = %e, "relay ended with error");
            }
        });
        Ok(Relay { addr, stats })
    }
}

async fn serve_one(listener: TcpListener, upstream: String, stats: Arc<RelayStats>) -> Result<()> {
    let (client, _) = listener.accept().await?;
    let server = TcpStream::connect(&upstream)
        .await
        .with_context(|| format!("relay upstream {upstream}"))?;
    let t0 = Instant::now();
    let (mut cr, mut cw) = client.into_split();
    let (mut sr, mut sw) = server.into_split();
    let (s1, s2) = (stats.clone(), stats.clone());
    let up = tokio::spawn(async move {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = cr.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            s1.c2s.fetch_add(n as u64, Ordering::SeqCst);
            if let Ok(mut first) = s1.first_c2s.lock() {
                let room = CAPTURE_LIMIT.saturating_sub(first.len());
                first.extend_from_slice(&buf[..n.min(room)]);
            }
            if let Ok(mut c) = s1.chunks.lock() {
                c.push((t0.elapsed().as_millis(), Dir::ClientToServer, n));
            }
            sw.write_all(&buf[..n]).await?;
        }
        let _ = sw.shutdown().await;
        anyhow::Ok(())
    });
    let down = tokio::spawn(async move {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = sr.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            s2.s2c.fetch_add(n as u64, Ordering::SeqCst);
            if let Ok(mut c) = s2.chunks.lock() {
                c.push((t0.elapsed().as_millis(), Dir::ServerToClient, n));
            }
            cw.write_all(&buf[..n]).await?;
        }
        let _ = cw.shutdown().await;
        anyhow::Ok(())
    });
    let _ = tokio::join!(up, down);
    Ok(())
}

/// Parsed view of the X.224 Connection Request (MS-RDPBCGR 2.2.1.1).
#[derive(Debug, PartialEq, Eq)]
pub struct X224Request {
    pub tpkt_len: usize,
    pub cookie: Option<String>,
    pub requested_protocols: Option<u32>,
}

pub fn parse_x224_request(buf: &[u8]) -> Option<X224Request> {
    if buf.len() < 11 || buf[0] != 3 || buf[5] != 0xE0 {
        return None;
    }
    let tpkt_len = usize::from(u16::from_be_bytes([buf[2], buf[3]]));
    let tpdu = buf.get(..tpkt_len)?;
    let body = &tpdu[11..];
    let cookie = body
        .windows(17)
        .position(|w| w == b"Cookie: mstshash=")
        .and_then(|p| {
            let rest = &body[p + 17..];
            let end = rest.windows(2).position(|w| w == b"\r\n")?;
            Some(String::from_utf8_lossy(&rest[..end]).into_owned())
        });
    // RDP_NEG_REQ is the trailing 8 bytes: type=1, flags, length=8 (LE), requestedProtocols (LE).
    let requested_protocols = (body.len() >= 8)
        .then(|| &body[body.len() - 8..])
        .filter(|n| n[0] == 1 && u16::from_le_bytes([n[2], n[3]]) == 8)
        .map(|n| u32::from_le_bytes([n[4], n[5], n[6], n[7]]));
    Some(X224Request {
        tpkt_len,
        cookie,
        requested_protocols,
    })
}

/// Extract the SNI host name from a TLS ClientHello record (`buf` starts at the record header).
pub fn parse_client_hello_sni(buf: &[u8]) -> Option<String> {
    let mut p = Cursor { b: buf, i: 0 };
    if p.u8()? != 0x16 {
        return None;
    }
    p.skip(2)?; // record version
    let rec_len = usize::from(p.u16()?);
    let rec = buf.get(5..5 + rec_len)?;
    let mut h = Cursor { b: rec, i: 0 };
    if h.u8()? != 1 {
        return None;
    }
    h.skip(3 + 2 + 32)?; // handshake len, client version, random
    let sid = usize::from(h.u8()?);
    h.skip(sid)?;
    let cs = usize::from(h.u16()?);
    h.skip(cs)?;
    let comp = usize::from(h.u8()?);
    h.skip(comp)?;
    let ext_total = usize::from(h.u16()?);
    let mut e = Cursor {
        b: h.b.get(h.i..h.i + ext_total)?,
        i: 0,
    };
    while e.i < e.b.len() {
        let ty = e.u16()?;
        let len = usize::from(e.u16()?);
        if ty == 0 {
            let data = e.b.get(e.i..e.i + len)?;
            let mut s = Cursor { b: data, i: 0 };
            s.skip(2)?; // list length
            if s.u8()? != 0 {
                return None;
            }
            let n = usize::from(s.u16()?);
            return String::from_utf8(s.b.get(s.i..s.i + n)?.to_vec()).ok();
        }
        e.skip(len)?;
    }
    None
}

struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl Cursor<'_> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.i)?;
        self.i += 1;
        Some(v)
    }

    fn u16(&mut self) -> Option<u16> {
        let v = u16::from_be_bytes([*self.b.get(self.i)?, *self.b.get(self.i + 1)?]);
        self.i += 2;
        Some(v)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.b.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cr(cookie: &str, protocols: u32) -> Vec<u8> {
        let mut body = format!("Cookie: mstshash={cookie}\r\n").into_bytes();
        body.extend_from_slice(&[1, 0, 8, 0]);
        body.extend_from_slice(&protocols.to_le_bytes());
        let li = 6 + body.len();
        let total = 4 + 1 + li;
        let mut v = vec![
            3,
            0,
            (total >> 8) as u8,
            total as u8,
            li as u8,
            0xE0,
            0,
            0,
            0,
            0,
            0,
        ];
        v.extend_from_slice(&body);
        v
    }

    #[test]
    fn parses_cookie_and_protocols() {
        let r = parse_x224_request(&cr("alice", 0x0A)).unwrap();
        assert_eq!(r.cookie.as_deref(), Some("alice"));
        assert_eq!(r.requested_protocols, Some(0x0A));
    }

    #[test]
    fn rejects_non_x224() {
        assert!(parse_x224_request(&[0x16, 3, 1, 0, 5, 1, 2, 3, 4, 5, 6, 7]).is_none());
        assert!(parse_x224_request(&[]).is_none());
    }

    #[test]
    fn parses_sni() {
        let name = b"rdp-target.test";
        let mut sni = vec![0, 0];
        let list_len = 3 + name.len();
        sni.extend_from_slice(&((list_len + 2) as u16).to_be_bytes());
        sni.extend_from_slice(&(list_len as u16).to_be_bytes());
        sni.push(0);
        sni.extend_from_slice(&(name.len() as u16).to_be_bytes());
        sni.extend_from_slice(name);
        let mut hs = vec![3, 3];
        hs.extend_from_slice(&[0u8; 32]);
        hs.push(0);
        hs.extend_from_slice(&[0, 2, 0x13, 0x01]);
        hs.extend_from_slice(&[1, 0]);
        hs.extend_from_slice(&(sni.len() as u16).to_be_bytes());
        hs.extend_from_slice(&sni);
        let mut msg = vec![1, 0, (hs.len() >> 8) as u8, hs.len() as u8];
        msg.extend_from_slice(&hs);
        let mut rec = vec![0x16, 3, 1, (msg.len() >> 8) as u8, msg.len() as u8];
        rec.extend_from_slice(&msg);
        assert_eq!(
            parse_client_hello_sni(&rec).as_deref(),
            Some("rdp-target.test")
        );
        assert!(parse_client_hello_sni(&rec[..20]).is_none());
    }
}
