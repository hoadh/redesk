//! Golden frames: the same static desktop fetched with each forced encoding.
//! Lossless encodings must reproduce the reference hash exactly, Tight JPEG must stay within
//! PSNR >= 35 dB of it. Servers: TigerVNC (15900) and x11vnc (15907), both painted with the same
//! deterministic pattern (`tests/servers/vnc/Dockerfile`).
//!
//! Regenerate the reference after changing the pattern:
//! `REDESK_UPDATE_GOLDEN=1 REDESK_TEST_SERVERS=1 cargo test -p redesk-vnc --test golden_frames -- --include-ignored`

mod live;

use live::*;
use redesk_vnc::encodings::ids;
use sha2::{Digest, Sha256};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/golden/pattern-1280x800.sha256"
);

const PSEUDO: [i32; 3] = [ids::CURSOR, ids::DESKTOP_SIZE, ids::LAST_RECT];

fn encodings(first: &[i32]) -> Vec<i32> {
    let mut v = first.to_vec();
    v.extend_from_slice(&PSEUDO);
    v
}

fn hash(f: &RawFrame) -> String {
    Sha256::digest(&f.bgrx)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn psnr(a: &RawFrame, b: &RawFrame) -> f64 {
    assert_eq!(a.bgrx.len(), b.bgrx.len());
    let mut sum = 0u64;
    let mut n = 0u64;
    for (pa, pb) in a
        .bgrx
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.bgrx.as_chunks::<4>().0)
    {
        for c in 0..3 {
            let d = i64::from(pa[c]) - i64::from(pb[c]);
            sum += (d * d) as u64;
            n += 1;
        }
    }
    if sum == 0 {
        return f64::INFINITY;
    }
    10.0 * (255.0f64 * 255.0 / (sum as f64 / n as f64)).log10()
}

fn pixel(f: &RawFrame, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * f.width + x) * 4) as usize;
    [f.bgrx[i], f.bgrx[i + 1], f.bgrx[i + 2]]
}

async fn reference() -> RawFrame {
    let raw = fetch_frame(PORT_NONE, &encodings(&[ids::RAW])).await;
    assert_eq!((raw.width, raw.height), (1280, 800));
    // Sanity: the pattern really is what the image says (BGR order in memory).
    assert_eq!(pixel(&raw, 200, 200), [255, 255, 255], "white rectangle");
    assert_eq!(pixel(&raw, 800, 400), [0, 0, 255], "red circle centre");
    assert_eq!(pixel(&raw, 1100, 200), [0, 255, 0], "green triangle");
    raw
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn raw_matches_the_committed_reference_hash() {
    require_servers!();
    let raw = reference().await;
    let got = hash(&raw);
    if std::env::var("REDESK_UPDATE_GOLDEN").is_ok_and(|v| v == "1") {
        std::fs::write(GOLDEN, format!("{got}\n")).unwrap();
        return;
    }
    let want = std::fs::read_to_string(GOLDEN).expect("reference hash fixture");
    assert_eq!(got, want.trim(), "desktop pattern or Raw decoding changed");
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn lossless_encodings_reproduce_the_reference_exactly() {
    require_servers!();
    let want = hash(&reference().await);
    let cases: [(&str, Vec<i32>); 4] = [
        ("zrle", encodings(&[ids::ZRLE])),
        ("hextile", encodings(&[ids::HEXTILE])),
        // Tight without a quality pseudo-encoding is lossless (basic / fill / palette / gradient).
        ("tight", encodings(&[ids::TIGHT, ids::TIGHT_COMPRESS_0 + 2])),
        (
            "tight-compress9",
            encodings(&[ids::TIGHT, ids::TIGHT_COMPRESS_0 + 9]),
        ),
    ];
    for (name, list) in cases {
        let frame = fetch_frame(PORT_NONE, &list).await;
        assert_eq!(hash(&frame), want, "{name} differs from Raw");
    }
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn tight_jpeg_stays_within_35_db() {
    require_servers!();
    let raw = reference().await;
    for quality in [9, 6] {
        let list = encodings(&[
            ids::TIGHT,
            ids::TIGHT_QUALITY_0 + quality,
            ids::TIGHT_COMPRESS_0 + 6,
        ]);
        let frame = fetch_frame(PORT_NONE, &list).await;
        let db = psnr(&raw, &frame);
        assert!(db >= 35.0, "quality {quality}: {db:.1} dB");
    }
}

#[tokio::test]
#[ignore = "needs docker test servers"]
async fn x11vnc_tight_and_zrle_match_the_tigervnc_reference() {
    require_servers!();
    let want = hash(&reference().await);
    for (name, list) in [
        ("raw", encodings(&[ids::RAW])),
        ("zrle", encodings(&[ids::ZRLE])),
        ("tight", encodings(&[ids::TIGHT, ids::TIGHT_COMPRESS_0 + 2])),
        ("hextile", encodings(&[ids::HEXTILE])),
    ] {
        let frame = fetch_frame(PORT_X11VNC, &list).await;
        assert_eq!(hash(&frame), want, "x11vnc {name} differs");
    }
}
