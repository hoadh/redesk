//! Tracing layer that counts which graphics decode paths IronRDP took (evidence for row 3).
//!
//! IronRDP does not surface "which codec was used" in `ActiveStageOutput`; its fast-path
//! processor logs it at trace level. This layer counts those events without writing them out.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::Mutex;

use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

static COUNTS: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

pub fn reset() {
    if let Ok(mut c) = COUNTS.lock() {
        c.clear();
    }
}

pub fn snapshot() -> BTreeMap<String, u64> {
    COUNTS.lock().map(|c| c.clone()).unwrap_or_default()
}

pub struct Tap;

#[derive(Default)]
struct Fields {
    message: String,
    codec: Option<String>,
}

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        match field.name() {
            "message" => self.message = format!("{value:?}"),
            "codec_id" => self.codec = Some(format!("{value:?}")),
            _ => {}
        }
    }
}

impl<S: Subscriber> Layer<S> for Tap {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut f = Fields::default();
        event.record(&mut f);
        let key = match (f.message.as_str(), f.codec) {
            ("Surface bits", Some(c)) => format!("surface-bits:{c}"),
            ("Received bitmap update", _) => "bitmap-update(legacy)".to_owned(),
            ("Uncompressed raw bitmap", _) => "bitmap:uncompressed".to_owned(),
            (m, _) if m.contains("RDP6_BITMAP_STREAM") => "bitmap:rdp6-compressed".to_owned(),
            (m, _) if m.contains("RLE_BITMAP_STREAM") => "bitmap:rle".to_owned(),
            _ => return,
        };
        if let Ok(mut c) = COUNTS.lock() {
            *c.entry(key).or_default() += 1;
        }
    }
}
