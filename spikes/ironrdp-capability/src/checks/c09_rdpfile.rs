//! Row 9: `ironrdp-rdpfile` parses an mstsc-style UTF-16LE BOM .rdp file.
//!
//! Finding: the crate API is `parse(&str)`; it does NOT decode UTF-16/BOM. The caller must
//! decode (and strip U+FEFF) first. `decode_rdp_bytes` is that caller-side shim.

use crate::types::{CheckResult, Ctx, Status};

/// Decode .rdp file bytes: UTF-16LE/BE with BOM, UTF-8 with/without BOM.
pub fn decode_rdp_bytes(bytes: &[u8]) -> Result<String, String> {
    let utf16 = |b: &[u8], le: bool| -> Result<String, String> {
        if !b.len().is_multiple_of(2) {
            return Err("odd-length UTF-16 data".into());
        }
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if le {
                    u16::from_le_bytes(*c)
                } else {
                    u16::from_be_bytes(*c)
                }
            })
            .collect();
        String::from_utf16(&units).map_err(|e| format!("invalid UTF-16: {e}"))
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => {
            String::from_utf8(rest.to_vec()).map_err(|e| e.to_string())
        }
        other => String::from_utf8(other.to_vec()).map_err(|e| e.to_string()),
    }
}

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(9, "ironrdp-rdpfile parses mstsc UTF-16LE BOM .rdp");
    let _ = ctx;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let mut ok = true;

    match std::fs::read(dir.join("mstsc-utf16le-bom.rdp")) {
        Err(e) => {
            r.ev(format!("cannot read fixture: {e}"));
            ok = false;
        }
        Ok(bytes) => {
            r.ev(format!(
                "fixture bytes start with {:02x?} (UTF-16LE BOM)",
                &bytes[..2.min(bytes.len())]
            ));
            // Direct parse of lossily-decoded text proves why the shim is required.
            let naive = ironrdp_rdpfile::parse(&String::from_utf8_lossy(&bytes));
            r.ev(format!(
                "naive parse without decoding: {} properties, {} errors",
                naive.properties.iter().count(),
                naive.errors.len()
            ));
            match decode_rdp_bytes(&bytes) {
                Err(e) => {
                    r.ev(format!("decode failed: {e}"));
                    ok = false;
                }
                Ok(text) => {
                    let res = ironrdp_rdpfile::parse(&text);
                    let p = &res.properties;
                    let addr = p.get::<&str>("full address");
                    let user = p.get::<&str>("username");
                    let w = p.get::<i64>("desktopwidth");
                    let gw = p.get::<&str>("gatewayhostname");
                    let app = p.get::<&str>("remoteapplicationname");
                    r.ev(format!("decoded parse: errors={}, full address={addr:?}, username={user:?}, desktopwidth={w:?}, gateway={gw:?}", res.errors.len()));
                    r.ev(format!("unicode value remoteapplicationname={app:?}"));
                    let bom_in_key = p.get::<&str>("\u{feff}screen mode id").is_some();
                    ok &= res.errors.is_empty()
                        && addr == Some("rdp-fixture.test:3390")
                        && user == Some("CONTOSO\\jdoe")
                        && w == Some(1920)
                        && !bom_in_key
                        && app.is_some_and(|a| a.contains('\u{e9}'));
                    let round = ironrdp_rdpfile::write(p);
                    let again = ironrdp_rdpfile::parse(&round);
                    r.ev(format!(
                        "write()+parse() roundtrip: {} properties (orig {})",
                        again.properties.iter().count(),
                        p.iter().count()
                    ));
                    ok &= again.properties.iter().count() == p.iter().count();
                }
            }
        }
    }

    match std::fs::read(dir.join("mstsc-quirks-utf8.rdp")) {
        Err(e) => {
            r.ev(format!("cannot read quirks fixture: {e}"));
            ok = false;
        }
        Ok(bytes) => {
            let text = decode_rdp_bytes(&bytes).unwrap_or_default();
            let res = ironrdp_rdpfile::parse(&text);
            let kinds: Vec<String> = res.errors.iter().map(|e| e.to_string()).collect();
            r.ev(format!(
                "quirks fixture: errors reported (no panic) = {kinds:?}"
            ));
            r.ev(format!(
                "quirks fixture: value with colons username={:?}",
                res.properties.get::<&str>("username")
            ));
            ok &= res.errors.len() == 3 && res.properties.get::<&str>("username") == Some("a:b:c");
        }
    }
    r.note("ironrdp-rdpfile is #![no_std] + alloc; it is a flat key:type:value store (PropertySet). Mapping keys to a connector::Config (gateway, multimon, redirects) is redesk code.");
    r.with(if ok { Status::Pass } else { Status::Fail })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf16le_bom() {
        let mut b = vec![0xFF, 0xFE];
        for u in "a:i:1".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_rdp_bytes(&b).unwrap(), "a:i:1");
    }

    #[test]
    fn decodes_utf8_with_and_without_bom() {
        assert_eq!(decode_rdp_bytes(b"\xEF\xBB\xBFx:i:2").unwrap(), "x:i:2");
        assert_eq!(decode_rdp_bytes(b"x:i:2").unwrap(), "x:i:2");
    }

    #[test]
    fn rejects_odd_utf16() {
        assert!(decode_rdp_bytes(&[0xFF, 0xFE, 0x61]).is_err());
    }

    #[tokio::test]
    async fn fixtures_pass() {
        let ctx = Ctx::new(
            "x:1".into(),
            "u".into(),
            None,
            "p".into(),
            std::env::temp_dir(),
            false,
        );
        assert_eq!(run(&ctx).await.status, Status::Pass);
    }
}
