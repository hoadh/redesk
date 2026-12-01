//! EGFX (RDPEGFX) wiring shared by rows 3 (non-AVC) and 11 (AVC420 + SW decode).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_dvc::DrdynvcClient;
use ironrdp_egfx::client::{BitmapUpdate, GraphicsPipelineClient, GraphicsPipelineHandler};
use ironrdp_egfx::decode::H264Decoder;
use ironrdp_egfx::pdu::CapabilitySet;

use crate::conn::Channels;

#[derive(Debug, Default)]
pub struct GfxStats {
    pub caps_confirmed: Option<String>,
    pub frames_completed: u32,
    pub updates_by_codec: BTreeMap<String, u32>,
    pub pixels_by_codec: BTreeMap<String, u64>,
    pub surfaces_created: u32,
}

pub type SharedGfx = Arc<Mutex<GfxStats>>;

struct Handler {
    stats: SharedGfx,
}

impl GraphicsPipelineHandler for Handler {
    fn on_capabilities_confirmed(&mut self, caps: &CapabilitySet) {
        if let Ok(mut s) = self.stats.lock() {
            s.caps_confirmed = Some(format!("{caps:?}"));
        }
    }

    fn on_surface_created(&mut self, _surface: &ironrdp_egfx::client::Surface) {
        if let Ok(mut s) = self.stats.lock() {
            s.surfaces_created += 1;
        }
    }

    fn on_bitmap_updated(&mut self, update: &BitmapUpdate) {
        if let Ok(mut s) = self.stats.lock() {
            let k = format!("{:?}", update.codec_id);
            *s.updates_by_codec.entry(k.clone()).or_default() += 1;
            *s.pixels_by_codec.entry(k).or_default() +=
                u64::from(update.width) * u64::from(update.height);
        }
    }

    fn on_frame_complete(&mut self, _frame_id: u32) {
        if let Ok(mut s) = self.stats.lock() {
            s.frames_completed += 1;
        }
    }
}

/// DRDYNVC with EGFX (+ Display Control). `decoder = None` keeps the pipeline to non-AVC codecs.
pub fn gfx_channels(decoder: Option<Box<dyn H264Decoder>>, stats: SharedGfx) -> Channels {
    let gfx = GraphicsPipelineClient::new(Box::new(Handler { stats }), decoder);
    let drdynvc = DrdynvcClient::new()
        .with_dynamic_channel(DisplayControlClient::new(|_| Ok(Vec::new())))
        .with_dynamic_channel(gfx);
    Channels {
        drdynvc: Some(drdynvc),
        cliprdr: None,
        gfx: true,
    }
}

pub fn summarize(stats: &SharedGfx) -> String {
    match stats.lock() {
        Ok(s) => format!(
            "caps={:?}, surfaces={}, frames={}, updates by codec={:?}",
            s.caps_confirmed, s.surfaces_created, s.frames_completed, s.updates_by_codec
        ),
        Err(_) => "gfx stats poisoned".into(),
    }
}
