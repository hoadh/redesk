//! Active-session pump: feeds server PDUs to `ActiveStage`, writes responses, collects stats.

use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use ironrdp_async::single_sequence_step_read;
use ironrdp_connector::connection_activation::ConnectionActivationState;
use ironrdp_core::WriteBuf;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};
use ironrdp_tokio::{FramedWrite as _, TokioFramed};

use crate::conn::{Connected, Tls};

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub graphics_updates: u32,
    pub dirty_union: Option<(u16, u16, u16, u16)>,
    pub max_rect_area: u32,
    pub pointer_default: u32,
    pub pointer_hidden: u32,
    pub pointer_bitmaps: Vec<(u16, u16)>,
    pub reactivations: u32,
    pub terminated: Option<String>,
    pub pdus: u32,
    /// Count of other `ActiveStageOutput` variants (by name), e.g. MonitorLayout, DeactivateAll.
    pub other_outputs: std::collections::BTreeMap<String, u32>,
}

pub struct Session {
    pub framed: TokioFramed<Tls>,
    pub stage: ActiveStage,
    pub image: DecodedImage,
    pub stats: Stats,
    activation: ironrdp_connector::connection_activation::ConnectionActivationFactory,
    pub input_flags: ironrdp_pdu::rdp::capability_sets::InputFlags,
    input_db: ironrdp_input::Database,
}

impl Session {
    pub fn new(c: Connected) -> Self {
        let r = c.result;
        let image = DecodedImage::new(
            PixelFormat::RgbA32,
            r.desktop_size.width,
            r.desktop_size.height,
        );
        let stage = ActiveStageBuilder {
            static_channels: r.static_channels,
            user_channel_id: r.user_channel_id,
            io_channel_id: r.io_channel_id,
            message_channel_id: r.message_channel_id,
            share_id: r.share_id,
            compression_type: r.compression_type,
            enable_server_pointer: r.enable_server_pointer,
            pointer_software_rendering: r.pointer_software_rendering,
        }
        .build();
        Self {
            framed: c.framed,
            stage,
            image,
            stats: Stats::default(),
            activation: r.activation_factory,
            input_flags: r.input_flags,
            input_db: ironrdp_input::Database::new(),
        }
    }

    pub async fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.framed
            .write_all(bytes)
            .await
            .map_err(|e| anyhow!("write: {e}"))
    }

    /// Apply input operations and send them as fast-path input. Returns the encoded event kinds.
    pub async fn input(
        &mut self,
        ops: impl IntoIterator<Item = ironrdp_input::Operation>,
    ) -> Result<Vec<String>> {
        let events = self.input_db.apply(ops);
        let kinds = events
            .iter()
            .map(|e| format!("{e:?}").split('(').next().unwrap_or("?").to_owned())
            .collect();
        let outs = self
            .stage
            .process_fastpath_input(&mut self.image, &events)
            .map_err(|e| anyhow!("input: {e:?}"))?;
        for o in outs {
            if let ActiveStageOutput::ResponseFrame(f) = o {
                self.send(&f).await?;
            }
        }
        Ok(kinds)
    }

    /// Pump until `done(&stats)` is true, the server terminates, or `dur` elapses.
    /// Returns true if `done` was satisfied.
    pub async fn pump_until(
        &mut self,
        dur: Duration,
        mut done: impl FnMut(&mut Session) -> bool,
    ) -> Result<bool> {
        let deadline = Instant::now() + dur;
        loop {
            if done(self) {
                return Ok(true);
            }
            if self.stats.terminated.is_some() {
                return Ok(false);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            match tokio::time::timeout(left, self.framed.read_pdu()).await {
                Err(_) => return Ok(done(self)),
                Ok(Err(e)) => {
                    self.stats.terminated = Some(format!("read error: {e}"));
                    return Ok(false);
                }
                Ok(Ok((action, payload))) => {
                    let at = self.framed.last_read_at();
                    let outs = self
                        .stage
                        .process(&mut self.image, action, &payload, at)
                        .map_err(|e| anyhow!("process: {e:?}"))?;
                    self.stats.pdus += 1;
                    self.handle(outs).await?;
                }
            }
        }
    }

    async fn handle(&mut self, outs: Vec<ActiveStageOutput>) -> Result<()> {
        for out in outs {
            match out {
                ActiveStageOutput::ResponseFrame(f) => self.send(&f).await?,
                ActiveStageOutput::GraphicsUpdate(r) => self.note_rect(&r),
                ActiveStageOutput::PointerDefault => self.stats.pointer_default += 1,
                ActiveStageOutput::PointerHidden => self.stats.pointer_hidden += 1,
                ActiveStageOutput::PointerBitmap(p) => {
                    self.stats.pointer_bitmaps.push((p.width, p.height));
                }
                ActiveStageOutput::Terminate(reason) => {
                    self.stats.terminated = Some(format!("{reason:?}"));
                }
                ActiveStageOutput::DeactivateAll => self.reactivate().await?,
                other => {
                    let name = format!("{other:?}");
                    let name = name.split(['(', ' ', '{']).next().unwrap_or("?").to_owned();
                    *self.stats.other_outputs.entry(name).or_default() += 1;
                }
            }
        }
        Ok(())
    }

    fn note_rect(&mut self, r: &InclusiveRectangle) {
        self.stats.graphics_updates += 1;
        let area = u32::from(r.right.saturating_sub(r.left) + 1)
            * u32::from(r.bottom.saturating_sub(r.top) + 1);
        self.stats.max_rect_area = self.stats.max_rect_area.max(area);
        self.stats.dirty_union = Some(match self.stats.dirty_union {
            None => (r.left, r.top, r.right, r.bottom),
            Some((l, t, rr, b)) => (
                l.min(r.left),
                t.min(r.top),
                rr.max(r.right),
                b.max(r.bottom),
            ),
        });
    }

    /// Deactivation-Reactivation Sequence (MS-RDPBCGR 1.3.1.3), used after a dynres resize.
    async fn reactivate(&mut self) -> Result<()> {
        let mut seq = self.activation.create();
        let mut buf = WriteBuf::new();
        loop {
            let written = single_sequence_step_read(&mut self.framed, &mut seq, &mut buf)
                .await
                .map_err(|e| anyhow!("reactivation step: {e:?}"))?;
            if written.size().is_some() {
                self.framed
                    .write_all(buf.filled())
                    .await
                    .map_err(|e| anyhow!("write: {e}"))?;
            }
            if let ConnectionActivationState::Finalized {
                desktop_size,
                share_id,
                enable_server_pointer,
                pointer_software_rendering,
                static_channel_chunk_size,
                ..
            } = seq.connection_activation_state()
            {
                self.image =
                    DecodedImage::new(PixelFormat::RgbA32, desktop_size.width, desktop_size.height);
                if !self.stage.reactivate(
                    seq.io_channel_id(),
                    seq.user_channel_id(),
                    share_id,
                    enable_server_pointer,
                    pointer_software_rendering,
                    static_channel_chunk_size,
                ) {
                    return Err(anyhow!("invalid static channel chunk size"));
                }
                self.stats.reactivations += 1;
                return Ok(());
            }
        }
    }

    pub fn desktop(&self) -> (u16, u16) {
        (self.image.width(), self.image.height())
    }

    /// Fraction of non-black pixels: cheap "did we actually render something" signal.
    pub fn non_black_ratio(&self) -> f64 {
        let d = self.image.data();
        let total = d.len() / 4;
        if total == 0 {
            return 0.0;
        }
        let lit = d
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] | p[1] | p[2] != 0)
            .count();
        lit as f64 / total as f64
    }
}

impl Session {
    /// Pump until graphics have been quiet for `quiet` (and at least `min_updates` arrived), or `max` elapses.
    pub async fn pump_settled(
        &mut self,
        max: Duration,
        quiet: Duration,
        min_updates: u32,
    ) -> Result<()> {
        let end = Instant::now() + max;
        let mut last_count = self.stats.graphics_updates;
        let mut last_change = Instant::now();
        while Instant::now() < end && self.stats.terminated.is_none() {
            self.pump_until(Duration::from_millis(200), |_| false)
                .await?;
            if self.stats.graphics_updates != last_count {
                last_count = self.stats.graphics_updates;
                last_change = Instant::now();
            } else if last_count >= min_updates && last_change.elapsed() >= quiet {
                break;
            }
        }
        Ok(())
    }
}
