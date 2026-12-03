//! Recorded server-to-client streams. A recording is every byte one real server (TigerVNC)
//! sent during a session that requested one small region with one forced encoding. The replay
//! tests (always run) feed those bytes through the real handshake and message loop and compare
//! the decoded framebuffer hash with the one stored next to the recording.
//!
//! Re-record (needs the docker servers): `REDESK_RECORD=1 REDESK_TEST_SERVERS=1 cargo test -p
//! redesk-vnc --test recorded_streams -- --include-ignored record_fixtures`

mod live;

use std::path::PathBuf;

use live::*;
use redesk_vnc::encodings::ids;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

const REGION: (u16, u16, u16, u16) = (880, 80, 256, 160);
const PSEUDO: [i32; 3] = [ids::CURSOR, ids::DESKTOP_SIZE, ids::LAST_RECT];

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/recorded")
}

fn cases() -> Vec<(&'static str, Vec<i32>)> {
    let enc = |first: &[i32]| {
        let mut v = first.to_vec();
        v.extend_from_slice(&PSEUDO);
        v
    };
    vec![
        ("zrle", enc(&[ids::ZRLE])),
        ("hextile", enc(&[ids::HEXTILE])),
        (
            "tight-lossless",
            enc(&[ids::TIGHT, ids::TIGHT_COMPRESS_0 + 2]),
        ),
        (
            "tight-jpeg",
            enc(&[
                ids::TIGHT,
                ids::TIGHT_QUALITY_0 + 9,
                ids::TIGHT_COMPRESS_0 + 6,
            ]),
        ),
    ]
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[tokio::test]
#[ignore = "re-records from the docker servers"]
async fn record_fixtures() {
    require_servers!();
    if std::env::var("REDESK_RECORD").is_err() {
        eprintln!("skipped: set REDESK_RECORD=1 to overwrite the fixtures");
        return;
    }
    std::fs::create_dir_all(dir()).unwrap();
    for (name, encodings) in cases() {
        let (port, capture) = recording_proxy(PORT_NONE).await;
        let tcp = tokio::net::TcpStream::connect((HOST, port)).await.unwrap();
        let frame = drive_session(Box::new(tcp), &encodings, Some(REGION)).await;
        let bytes = capture.await.unwrap();
        std::fs::write(dir().join(format!("{name}.bin")), &bytes).unwrap();
        std::fs::write(
            dir().join(format!("{name}.sha256")),
            format!("{}\n", hash(&frame.bgrx)),
        )
        .unwrap();
        eprintln!("recorded {name}: {} bytes", bytes.len());
    }
}

/// Replays `bytes` as the server side of a connection and decodes the region.
async fn replay(bytes: Vec<u8>, encodings: &[i32]) -> RawFrame {
    let (client, mut server) = duplex(1 << 20);
    tokio::spawn(async move {
        let _ = server.write_all(&bytes).await;
        // Keep the pipe open and swallow whatever the client sends.
        let mut sink = vec![0u8; 4096];
        while matches!(server.read(&mut sink).await, Ok(n) if n > 0) {}
    });
    drive_session(Box::new(client), encodings, Some(REGION)).await
}

#[tokio::test]
async fn recorded_streams_decode_to_the_recorded_hashes() {
    let mut checked = 0;
    for (name, encodings) in cases() {
        let Ok(bytes) = std::fs::read(dir().join(format!("{name}.bin"))) else {
            continue;
        };
        let want = std::fs::read_to_string(dir().join(format!("{name}.sha256"))).unwrap();
        let frame = replay(bytes, &encodings).await;
        assert_eq!(hash(&frame.bgrx), want.trim(), "{name}");
        checked += 1;
    }
    assert!(checked >= 3, "recorded fixtures missing ({checked} found)");
}

#[tokio::test]
async fn truncated_recording_is_an_error_not_a_hang() {
    let Ok(bytes) = std::fs::read(dir().join("zrle.bin")) else {
        return;
    };
    let cut = bytes[..bytes.len() - 20].to_vec();
    let (client, mut server) = duplex(1 << 20);
    tokio::spawn(async move {
        let _ = server.write_all(&cut).await;
        // Dropping the server end = EOF in the middle of the update.
    });
    let encodings = cases().remove(0).1;
    let handle =
        tokio::spawn(
            async move { drive_session(Box::new(client), &encodings, Some(REGION)).await },
        );
    // `drive_session` panics on a decode / I/O error: the join error proves it failed fast.
    let res = tokio::time::timeout(std::time::Duration::from_secs(5), handle)
        .await
        .expect("must not hang");
    assert!(res.is_err(), "a truncated stream must fail");
}
