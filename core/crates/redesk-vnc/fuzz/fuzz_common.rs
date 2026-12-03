//! Shared driver of the decoder fuzz targets (`#[path]`-included by each target).
//!
//! Input layout: 7 header bytes then the rectangle payload.
//!   [0] [1]  framebuffer width / height - 1 (mod 128)
//!   [2] [3]  rect x, y (mod fb size)
//!   [4] [5]  rect width, height (1 ..= what remains of the fb)
//!   [6] bit 0: ZRLE only - treat the payload as *inflated* tile data and wrap it in stored
//!            deflate blocks, so the fuzzer reaches the tile parser without forging zlib streams.
//! Every decode error is expected (fatal for a session); only panics, hangs and OOM are bugs.
#![allow(dead_code)]

use std::sync::OnceLock;

use redesk_vnc::Limits;
use redesk_vnc::encodings::{Decoders, RectHeader};
use redesk_vnc::framebuffer::Framebuffer;
use redesk_vnc::wire::WireReader;
use tokio::runtime::{Builder, Runtime};

fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        Builder::new_current_thread()
            .build()
            .expect("tokio runtime")
    })
}

/// Tight limits keep each run fast without hiding bugs: caps are checked before allocation.
fn limits() -> Limits {
    Limits {
        max_compressed: 1 << 20,
        ..Limits::default()
    }
}

/// zlib header plus non-final stored blocks (no trailer: the stream is never ended).
pub fn stored_zlib(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    for chunk in data.chunks(65535) {
        let len = chunk.len() as u16;
        out.push(0); // BFINAL = 0, BTYPE = stored
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out
}

pub fn run_rect(encoding: i32, data: &[u8], wrap_zrle: bool) {
    let Some((head, payload)) = data.split_at_checked(7) else {
        return;
    };
    let fb_w = 1 + u32::from(head[0]) % 128;
    let fb_h = 1 + u32::from(head[1]) % 128;
    let x = u32::from(head[2]) % fb_w;
    let y = u32::from(head[3]) % fb_h;
    let w = 1 + u32::from(head[4]) % (fb_w - x);
    let h = 1 + u32::from(head[5]) % (fb_h - y);
    let header = RectHeader {
        x: x as u16,
        y: y as u16,
        width: w as u16,
        height: h as u16,
        encoding,
    };
    let limits = limits();
    let Ok(mut fb) = Framebuffer::new(fb_w, fb_h, &limits) else {
        return;
    };
    let mut decoders = Decoders::new(limits);
    let wrapped;
    let payload = if wrap_zrle && head[6] & 1 == 1 {
        let z = stored_zlib(payload);
        let mut v = (z.len() as u32).to_be_bytes().to_vec();
        v.extend(z);
        wrapped = v;
        &wrapped[..]
    } else {
        payload
    };
    runtime().block_on(async {
        let mut reader = WireReader::new(payload);
        let _ = decoders.decode(&mut reader, header, &mut fb).await;
    });
}

pub fn run_cursor(data: &[u8]) {
    let Some((head, payload)) = data.split_at_checked(7) else {
        return;
    };
    let header = RectHeader {
        x: u16::from(head[2]),
        y: u16::from(head[3]),
        width: u16::from(head[4]),
        height: u16::from(head[5]),
        encoding: redesk_vnc::encodings::ids::CURSOR,
    };
    let limits = limits();
    let Ok(mut fb) = Framebuffer::new(1, 1, &limits) else {
        return;
    };
    let mut decoders = Decoders::new(limits);
    runtime().block_on(async {
        let mut reader = WireReader::new(payload);
        let _ = decoders.decode(&mut reader, header, &mut fb).await;
    });
}
