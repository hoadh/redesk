//! One ordered table: quality preset -> encoding list + Tight quality / compression pseudo
//! encodings. This is the single place that decides what SetEncodings contains.
//!
//! Direction of the numbers (the class of bug the Remmina RE report warns about, an inverted
//! quality tooltip): for the JPEG quality level a HIGHER number is BETTER picture, for the
//! compression level a HIGHER number is MORE compression (less bandwidth, more CPU).
//! `Best` therefore has the highest quality and the lowest compression; `LowBandwidth` the
//! opposite. `tests/quality_presets_table.rs` pins this ordering.

use redesk_core::profile::{VncEncoding, VncQualityPreset, VncSettings};

use crate::encodings::ids;

/// What one preset requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresetSpec {
    /// Pixel encodings in preference order (the server uses the first one it supports).
    pub encodings: &'static [i32],
    /// Tight JPEG quality 0..=9 (9 = best). `None` = no quality pseudo-encoding = lossless Tight.
    pub jpeg_quality: Option<u8>,
    /// Tight compression level 0..=9 (9 = smallest, slowest).
    pub compression: u8,
}

use ids::{COPY_RECT, HEXTILE, RAW, TIGHT, ZRLE};

const LOSSLESS_ORDER: &[i32] = &[ZRLE, TIGHT, HEXTILE, COPY_RECT, RAW];
const BALANCED_ORDER: &[i32] = &[TIGHT, ZRLE, HEXTILE, COPY_RECT, RAW];

/// The preset table. `Custom` is resolved from the profile's own values, see [`spec_for`].
pub const fn preset_spec(preset: VncQualityPreset) -> PresetSpec {
    match preset {
        // Lossless, light compression: a fast LAN.
        VncQualityPreset::Best => PresetSpec {
            encodings: LOSSLESS_ORDER,
            jpeg_quality: None,
            compression: 2,
        },
        VncQualityPreset::Balanced | VncQualityPreset::Custom => PresetSpec {
            encodings: BALANCED_ORDER,
            jpeg_quality: Some(6),
            compression: 6,
        },
        // JPEG at low quality, heavy compression: a slow link.
        VncQualityPreset::LowBandwidth => PresetSpec {
            encodings: BALANCED_ORDER,
            jpeg_quality: Some(1),
            compression: 9,
        },
    }
}

/// Spec for the profile: the preset row, or for `Custom` the profile's quality / compression.
pub fn spec_for(settings: &VncSettings) -> PresetSpec {
    let mut spec = preset_spec(settings.preset);
    if settings.preset == VncQualityPreset::Custom {
        spec.jpeg_quality = Some(settings.quality.min(9));
        spec.compression = settings.compression.min(9);
    }
    spec
}

fn pixel_encoding_id(encoding: VncEncoding) -> Option<i32> {
    match encoding {
        VncEncoding::Auto => None,
        VncEncoding::Zrle => Some(ZRLE),
        VncEncoding::Tight => Some(TIGHT),
        VncEncoding::Raw => Some(RAW),
    }
}

/// Pseudo encodings, always requested after the pixel encodings.
pub const PSEUDO_ENCODINGS: &[i32] = &[
    ids::CURSOR,
    ids::EXTENDED_DESKTOP_SIZE,
    ids::DESKTOP_SIZE,
    ids::LAST_RECT,
    ids::EXTENDED_CLIPBOARD,
    ids::QEMU_EXTENDED_KEY,
];

/// The full ordered SetEncodings list for a profile.
///
/// A concrete `encoding` goes first (and is not repeated further down). `Auto` follows the
/// preset. Tight pseudo-encodings follow the pixel encodings, then [`PSEUDO_ENCODINGS`].
pub fn encodings_for(settings: &VncSettings) -> Vec<i32> {
    let spec = spec_for(settings);
    let mut list: Vec<i32> = Vec::with_capacity(spec.encodings.len() + 12);
    if let Some(first) = pixel_encoding_id(settings.encoding) {
        list.push(first);
    }
    for &e in spec.encodings {
        if !list.contains(&e) {
            list.push(e);
        }
    }
    if let Some(q) = spec.jpeg_quality {
        list.push(ids::TIGHT_QUALITY_0 + i32::from(q.min(9)));
    }
    list.push(ids::TIGHT_COMPRESS_0 + i32::from(spec.compression.min(9)));
    // With the clipboard off the extension is not even requested.
    list.extend(
        PSEUDO_ENCODINGS
            .iter()
            .copied()
            .filter(|e| settings.clipboard || *e != ids::EXTENDED_CLIPBOARD),
    );
    list
}

/// SetEncodings message (type 2, padding, count, ids).
pub fn set_encodings_message(encodings: &[i32]) -> Vec<u8> {
    let count = u16::try_from(encodings.len()).unwrap_or(u16::MAX);
    let mut msg = Vec::with_capacity(4 + 4 * usize::from(count));
    msg.extend_from_slice(&[2, 0]);
    msg.extend_from_slice(&count.to_be_bytes());
    for e in encodings.iter().take(usize::from(count)) {
        msg.extend_from_slice(&e.to_be_bytes());
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(preset: VncQualityPreset) -> VncSettings {
        VncSettings {
            preset,
            ..VncSettings::default()
        }
    }

    #[test]
    fn quality_rises_and_compression_rises_the_right_way() {
        let best = preset_spec(VncQualityPreset::Best);
        let bal = preset_spec(VncQualityPreset::Balanced);
        let low = preset_spec(VncQualityPreset::LowBandwidth);
        assert_eq!(best.jpeg_quality, None, "best is lossless");
        assert!(bal.jpeg_quality > low.jpeg_quality);
        assert!(best.compression < bal.compression && bal.compression < low.compression);
    }

    #[test]
    fn forced_encoding_goes_first_once() {
        let mut s = settings(VncQualityPreset::Balanced);
        s.encoding = VncEncoding::Raw;
        let list = encodings_for(&s);
        assert_eq!(list[0], ids::RAW);
        assert_eq!(list.iter().filter(|&&e| e == ids::RAW).count(), 1);
        s.encoding = VncEncoding::Auto;
        assert_eq!(encodings_for(&s)[0], ids::TIGHT);
        assert_eq!(
            encodings_for(&settings(VncQualityPreset::Best))[0],
            ids::ZRLE
        );
    }

    #[test]
    fn custom_uses_profile_values_clamped() {
        let mut s = settings(VncQualityPreset::Custom);
        s.quality = 200;
        s.compression = 3;
        let list = encodings_for(&s);
        assert!(list.contains(&(ids::TIGHT_QUALITY_0 + 9)));
        assert!(list.contains(&(ids::TIGHT_COMPRESS_0 + 3)));
    }

    #[test]
    fn pseudo_encodings_are_last_and_complete() {
        let list = encodings_for(&settings(VncQualityPreset::Balanced));
        assert_eq!(
            &list[list.len() - PSEUDO_ENCODINGS.len()..],
            PSEUDO_ENCODINGS
        );
    }

    #[test]
    fn clipboard_off_drops_the_extended_clipboard_request() {
        let mut s = settings(VncQualityPreset::Balanced);
        assert!(encodings_for(&s).contains(&ids::EXTENDED_CLIPBOARD));
        s.clipboard = false;
        assert!(!encodings_for(&s).contains(&ids::EXTENDED_CLIPBOARD));
    }

    #[test]
    fn message_framing() {
        let msg = set_encodings_message(&[0, -239]);
        assert_eq!(msg, [2, 0, 0, 2, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0x11]);
    }
}
