//! The preset table, pinned from the outside: the exact SetEncodings lists. A change here is a
//! deliberate change of what the server is asked for. Directions are checked explicitly
//! (higher JPEG quality number = better picture; higher compression number = smaller, slower)
//! so the inverted-tooltip class of bug cannot return.

use redesk_core::profile::{VncEncoding, VncQualityPreset, VncSettings};
use redesk_vnc::encodings::ids::*;
use redesk_vnc::quality_presets::{PSEUDO_ENCODINGS, encodings_for, preset_spec};

fn settings(preset: VncQualityPreset, encoding: VncEncoding) -> VncSettings {
    VncSettings {
        preset,
        encoding,
        quality: 3,
        compression: 4,
        ..VncSettings::default()
    }
}

fn tail() -> Vec<i32> {
    PSEUDO_ENCODINGS.to_vec()
}

fn expect(mut head: Vec<i32>) -> Vec<i32> {
    head.extend(tail());
    head
}

#[test]
fn exact_lists_per_preset() {
    let auto = VncEncoding::Auto;
    assert_eq!(
        encodings_for(&settings(VncQualityPreset::Best, auto)),
        expect(vec![
            ZRLE,
            TIGHT,
            HEXTILE,
            COPY_RECT,
            RAW,
            TIGHT_COMPRESS_0 + 2
        ])
    );
    assert_eq!(
        encodings_for(&settings(VncQualityPreset::Balanced, auto)),
        expect(vec![
            TIGHT,
            ZRLE,
            HEXTILE,
            COPY_RECT,
            RAW,
            TIGHT_QUALITY_0 + 6,
            TIGHT_COMPRESS_0 + 6
        ])
    );
    assert_eq!(
        encodings_for(&settings(VncQualityPreset::LowBandwidth, auto)),
        expect(vec![
            TIGHT,
            ZRLE,
            HEXTILE,
            COPY_RECT,
            RAW,
            TIGHT_QUALITY_0 + 1,
            TIGHT_COMPRESS_0 + 9
        ])
    );
    assert_eq!(
        encodings_for(&settings(VncQualityPreset::Custom, auto)),
        expect(vec![
            TIGHT,
            ZRLE,
            HEXTILE,
            COPY_RECT,
            RAW,
            TIGHT_QUALITY_0 + 3,
            TIGHT_COMPRESS_0 + 4
        ])
    );
}

#[test]
fn forced_encoding_moves_to_the_front_without_duplicates() {
    for (enc, id) in [
        (VncEncoding::Zrle, ZRLE),
        (VncEncoding::Tight, TIGHT),
        (VncEncoding::Raw, RAW),
    ] {
        for preset in [
            VncQualityPreset::Best,
            VncQualityPreset::Balanced,
            VncQualityPreset::LowBandwidth,
            VncQualityPreset::Custom,
        ] {
            let list = encodings_for(&settings(preset, enc));
            assert_eq!(list[0], id, "{preset:?}/{enc:?}");
            assert_eq!(list.iter().filter(|&&e| e == id).count(), 1);
            let mut sorted = list.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), list.len(), "no duplicate ids in {list:?}");
        }
    }
}

#[test]
fn directions_are_not_inverted() {
    let best = preset_spec(VncQualityPreset::Best);
    let balanced = preset_spec(VncQualityPreset::Balanced);
    let low = preset_spec(VncQualityPreset::LowBandwidth);
    assert!(best.jpeg_quality.is_none(), "Best is lossless");
    assert!(balanced.jpeg_quality.unwrap() > low.jpeg_quality.unwrap());
    assert!(best.compression < balanced.compression);
    assert!(balanced.compression < low.compression);
}

#[test]
fn every_list_requests_the_pseudo_encodings_the_session_handles() {
    for preset in [
        VncQualityPreset::Best,
        VncQualityPreset::Balanced,
        VncQualityPreset::LowBandwidth,
        VncQualityPreset::Custom,
    ] {
        let list = encodings_for(&settings(preset, VncEncoding::Auto));
        for needed in [
            CURSOR,
            DESKTOP_SIZE,
            EXTENDED_DESKTOP_SIZE,
            LAST_RECT,
            EXTENDED_CLIPBOARD,
            QEMU_EXTENDED_KEY,
        ] {
            assert!(list.contains(&needed), "{preset:?} misses {needed}");
        }
    }
}
