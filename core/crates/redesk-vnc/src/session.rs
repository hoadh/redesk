//! The running VNC session.
//!
//! Two tasks share the connection:
//! * the **reader task** owns the read half, the decoders and the [`Framebuffer`]: it decodes
//!   updates, pushes dirty rectangles / size / cursor straight into the `FrameSink`, and reports
//!   to the main loop through a channel. Reading lives in its own task because a half-read
//!   message must never be cancelled by a `select!` branch;
//! * the **main loop** (`run`) owns the write half: input, resize, actions, clipboard and the
//!   pacing of FramebufferUpdateRequests (one incremental request outstanding, the next one goes
//!   out when an update completed).
//!
//! View-only is enforced here, in the connector: input and actions are dropped before anything is
//! queued, whatever the UI does.

use std::sync::Arc;

use async_trait::async_trait;
use redesk_core::profile::VncSettings;
use redesk_core::session::{
    ActiveSession, Clipboard, ControlMsg, ControlQueue, DisconnectCode, DisconnectReason,
    FrameSink, FrameSource, InputEvent, PointerUpdate, SessionAction, SessionControl,
    SessionEvents, ViewGeometry,
};
use redesk_secrets::SecretString;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::client_messages::{framebuffer_update_request, key_event, set_desktop_size};
use crate::clipboard::{ClipboardBridge, ServerCutText};
use crate::encodings::{Decoders, Screen};
use crate::error::VncError;
use crate::error_map::vnc_to_reason;
use crate::framebuffer::Framebuffer;
use crate::input_mapper::InputMapper;
use crate::keysym::KEYSYM_CONTROL_L;
use crate::limits::Limits;
use crate::server_messages::{ServerMessage, UpdateReport, read_message};
use crate::stream::{StreamReader, StreamWriter};

/// Smallest desktop a resize request asks for.
const MIN_DESKTOP_SIDE: u32 = 64;
const KEYSYM_DELETE: u32 = 0xFFFF;
const KEYSYM_ALT_L: u32 = 0xFFE9;

/// What the reader task tells the main loop.
#[derive(Debug)]
enum ReaderEvent {
    Updated(UpdateInfo),
    CutText(ServerCutText),
    Ended(VncError),
}

#[derive(Debug)]
struct UpdateInfo {
    width: u32,
    height: u32,
    extended_desktop_size: bool,
    screens: Option<Vec<Screen>>,
    qemu_key: bool,
    resize_status: Option<u16>,
}

/// Control surface handed to the driver. Only enqueues.
#[derive(Debug)]
pub struct VncControl {
    queue: ControlQueue,
    stop: Notify,
    view_only: bool,
}

impl VncControl {
    pub fn new(view_only: bool) -> Self {
        Self {
            queue: ControlQueue::new(),
            stop: Notify::new(),
            view_only,
        }
    }
}

impl SessionControl for VncControl {
    fn input(&self, event: InputEvent) {
        if self.view_only {
            return;
        }
        let _ = self.queue.push(ControlMsg::Input(event));
    }

    fn resize(&self, geometry: ViewGeometry) {
        // SetDesktopSize changes the remote machine: not in a view-only session.
        if self.view_only {
            return;
        }
        let _ = self.queue.push(ControlMsg::Resize(geometry));
    }

    fn action(&self, action: SessionAction) {
        // A refresh only reads; everything else would act on the remote machine.
        if self.view_only && action != SessionAction::RequestRefresh {
            return;
        }
        let _ = self.queue.push(ControlMsg::Action(action));
    }

    fn disconnect(&self) {
        self.stop.notify_one();
    }
}

/// Services the session uses (from the `ConnectContext`).
#[derive(Clone)]
pub struct SessionServices {
    pub frames: Arc<dyn FrameSink>,
    pub clipboard: Arc<dyn Clipboard>,
    pub events: SessionEvents,
    /// Signalled by `Clipboard::on_local_change`.
    pub clipboard_changed: Arc<Notify>,
}

/// Aborts the reader task when the session is dropped (the driver drops `run` after the grace
/// period), which also closes the connection.
#[derive(Debug)]
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub struct VncSession {
    control: Arc<VncControl>,
    writer: StreamWriter,
    rx: mpsc::Receiver<ReaderEvent>,
    _reader: AbortOnDrop,
    settings: VncSettings,
    limits: Limits,
    services: SessionServices,
    mapper: InputMapper,
    bridge: ClipboardBridge,
    fb_size: (u32, u32),
    ext_resize: bool,
    screens: Vec<Screen>,
    last_resize_request: Option<(u32, u32)>,
    /// A full-refresh request was sent and no update arrived since: further refreshes are
    /// coalesced so requests in flight do not pile up.
    refresh_in_flight: bool,
}

impl std::fmt::Debug for VncSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VncSession")
            .field("fb_size", &self.fb_size)
            .finish_non_exhaustive()
    }
}

/// Parts handed over by the connector after the handshake.
pub struct SessionParts {
    pub reader: StreamReader,
    pub writer: StreamWriter,
    pub fb: Framebuffer,
    pub settings: VncSettings,
    pub limits: Limits,
    pub services: SessionServices,
    pub control: Arc<VncControl>,
}

impl VncSession {
    /// Starts the reader task and returns the session. The first update request is sent by
    /// [`ActiveSession::run`].
    pub fn start(parts: SessionParts) -> Self {
        let SessionParts {
            reader,
            writer,
            fb,
            settings,
            limits,
            services,
            control,
        } = parts;
        let fb_size = (fb.width(), fb.height());
        let (tx, rx) = mpsc::channel(64);
        let reader_task = tokio::spawn(reader_loop(ReaderCtx {
            reader,
            fb,
            decoders: Decoders::new(limits),
            limits,
            frames: Arc::clone(&services.frames),
            events: services.events.clone(),
            show_cursor: settings.show_remote_cursor,
            tx,
        }));
        let mut mapper = InputMapper::new();
        mapper.set_fb_size(fb_size.0, fb_size.1);
        let bridge = ClipboardBridge::new(settings.clipboard, &limits);
        Self {
            control,
            writer,
            rx,
            _reader: AbortOnDrop(reader_task),
            settings,
            limits,
            services,
            mapper,
            bridge,
            fb_size,
            ext_resize: false,
            screens: Vec::new(),
            last_resize_request: None,
            refresh_in_flight: false,
        }
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), VncError> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.writer.write_all(bytes).await?;
        self.writer.flush().await?;
        Ok(())
    }

    async fn request_update(&mut self, incremental: bool) -> Result<(), VncError> {
        let (w, h) = self.fb_size;
        let msg = framebuffer_update_request(
            incremental,
            0,
            0,
            u16::try_from(w).unwrap_or(u16::MAX),
            u16::try_from(h).unwrap_or(u16::MAX),
        );
        self.write(&msg).await
    }

    async fn on_reader_event(&mut self, event: ReaderEvent) -> Result<(), VncError> {
        match event {
            ReaderEvent::Updated(info) => {
                self.fb_size = (info.width, info.height);
                self.mapper.set_fb_size(info.width, info.height);
                self.ext_resize |= info.extended_desktop_size;
                if let Some(screens) = info.screens {
                    self.screens = screens;
                }
                if info.qemu_key {
                    self.mapper.set_qemu_key(true);
                }
                if let Some(status) = info.resize_status
                    && status != 0
                {
                    tracing::warn!(status, "server refused the desktop resize");
                    self.last_resize_request = None;
                }
                self.refresh_in_flight = false;
                // One incremental request outstanding: the next goes out now.
                self.request_update(true).await
            }
            ReaderEvent::CutText(msg) => {
                let clipboard = Arc::clone(&self.services.clipboard);
                let actions = self.bridge.on_server(msg, || {
                    clipboard
                        .get_text()
                        .map(|t| Zeroizing::new(t.expose().clone()))
                });
                if let Some(text) = actions.set_local {
                    self.services.clipboard.set_text(SecretString::new(text));
                }
                for reply in actions.replies {
                    self.write(&reply).await?;
                }
                Ok(())
            }
            ReaderEvent::Ended(e) => Err(e),
        }
    }

    async fn on_control(&mut self, msg: ControlMsg) -> Result<(), VncError> {
        match msg {
            ControlMsg::Input(event) => {
                let mut out = Vec::new();
                self.mapper.handle(event, &mut out);
                self.write(&out).await
            }
            ControlMsg::Resize(g) => self.on_resize(g).await,
            ControlMsg::Action(action) => self.on_action(action).await,
            // A control message added after this connector was written: nothing to do.
            _ => Ok(()),
        }
    }

    async fn on_resize(&mut self, g: ViewGeometry) -> Result<(), VncError> {
        if !self.settings.dynamic_resize || !self.ext_resize {
            return Ok(());
        }
        let w = g.width.clamp(MIN_DESKTOP_SIDE, self.limits.max_fb_width);
        let h = g.height.clamp(MIN_DESKTOP_SIDE, self.limits.max_fb_height);
        if (w, h) == self.fb_size || Some((w, h)) == self.last_resize_request {
            return Ok(());
        }
        // Single-screen layout: keep the id and flags the server uses for its first screen.
        let first = self.screens.first().copied();
        let screen = Screen {
            id: first.map_or(0, |s| s.id),
            x: 0,
            y: 0,
            width: u16::try_from(w).unwrap_or(u16::MAX),
            height: u16::try_from(h).unwrap_or(u16::MAX),
            flags: first.map_or(0, |s| s.flags),
        };
        self.last_resize_request = Some((w, h));
        let msg = set_desktop_size(screen.width, screen.height, &[screen]);
        self.write(&msg).await
    }

    async fn on_action(&mut self, action: SessionAction) -> Result<(), VncError> {
        match action {
            SessionAction::RequestRefresh => {
                if self.refresh_in_flight {
                    return Ok(());
                }
                self.refresh_in_flight = true;
                self.request_update(false).await
            }
            SessionAction::SendCtrlAltDel => {
                let keys = [KEYSYM_CONTROL_L, KEYSYM_ALT_L, KEYSYM_DELETE];
                let mut out = Vec::with_capacity(6 * 8);
                for k in keys {
                    out.extend_from_slice(&key_event(true, k));
                }
                for k in keys.iter().rev() {
                    out.extend_from_slice(&key_event(false, *k));
                }
                self.write(&out).await
            }
            // The platform owns the keyboard grab; nothing to tell the server.
            SessionAction::SetGrab(_) => Ok(()),
            _ => Ok(()),
        }
    }

    async fn on_local_clipboard(&mut self) -> Result<(), VncError> {
        // View-only never pushes local content to the remote machine.
        if self.settings.view_only {
            return Ok(());
        }
        let text = self
            .services
            .clipboard
            .get_text()
            .map(|t| Zeroizing::new(t.expose().clone()));
        if let Some(msg) = self.bridge.on_local_change(text) {
            self.write(&msg).await?;
        }
        Ok(())
    }

    async fn main_loop(&mut self) -> Result<(), VncError> {
        self.request_update(false).await?;
        let control = Arc::clone(&self.control);
        let clip = Arc::clone(&self.services.clipboard_changed);
        loop {
            tokio::select! {
                () = control.stop.notified() => return Ok(()),
                event = self.rx.recv() => match event {
                    Some(e) => self.on_reader_event(e).await?,
                    None => return Err(VncError::protocol("reader task ended")),
                },
                msg = control.queue.next() => self.on_control(msg).await?,
                () = clip.notified() => self.on_local_clipboard().await?,
            }
        }
    }
}

#[async_trait]
impl ActiveSession for VncSession {
    fn control(&self) -> Arc<dyn SessionControl> {
        self.control.clone()
    }

    async fn run(mut self: Box<Self>) -> DisconnectReason {
        match self.main_loop().await {
            Ok(()) => {
                // Release anything held remotely before the connection goes away.
                let mut out = Vec::new();
                self.mapper.release_all(&mut out);
                let _ = self.write(&out).await;
                DisconnectReason::new(DisconnectCode::UserRequested)
            }
            Err(e) => {
                tracing::info!(error = %e, "vnc session ended");
                vnc_to_reason(&e)
            }
        }
    }
}

struct ReaderCtx {
    reader: StreamReader,
    fb: Framebuffer,
    decoders: Decoders,
    limits: Limits,
    frames: Arc<dyn FrameSink>,
    events: SessionEvents,
    show_cursor: bool,
    tx: mpsc::Sender<ReaderEvent>,
}

async fn reader_loop(mut cx: ReaderCtx) {
    loop {
        let message = read_message(&mut cx.reader, &mut cx.decoders, &mut cx.fb, &cx.limits).await;
        let event = match message {
            Ok(ServerMessage::Update(report)) => {
                ReaderEvent::Updated(publish_update(&mut cx, report))
            }
            Ok(ServerMessage::Bell) => {
                tracing::debug!("bell");
                continue;
            }
            Ok(ServerMessage::CutText(Some(msg))) => ReaderEvent::CutText(msg),
            Ok(ServerMessage::CutText(None)) => continue,
            Err(e) => {
                let _ = cx.tx.send(ReaderEvent::Ended(e)).await;
                return;
            }
        };
        if cx.tx.send(event).await.is_err() {
            return; // the session is gone
        }
    }
}

/// Pushes the result of one update into the frame sink and summarizes it for the main loop.
fn publish_update(cx: &mut ReaderCtx, report: UpdateReport) -> UpdateInfo {
    let (width, height) = (cx.fb.width(), cx.fb.height());
    if let Some((w, h)) = report.resized {
        cx.frames.set_size(w, h);
        cx.events.set_size(w, h);
    }
    if let Some(cursor) = report.cursor {
        // `show_remote_cursor = false`: keep the local arrow, the server shape is ignored.
        cx.frames.pointer(if cx.show_cursor {
            cursor
        } else {
            PointerUpdate::Default
        });
    }
    let dirty = cx.fb.take_dirty();
    if !dirty.is_empty() {
        cx.frames.update(
            &dirty,
            FrameSource::Bgra {
                width,
                height,
                stride: cx.fb.stride(),
                data: cx.fb.data(),
            },
        );
    }
    UpdateInfo {
        width,
        height,
        extended_desktop_size: report.extended_desktop_size,
        screens: report.screens,
        qemu_key: report.qemu_key,
        resize_status: report.resize_status,
    }
}

impl std::fmt::Debug for SessionServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionServices").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for SessionParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionParts").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod view_only_tests {
    use super::*;

    fn key(down: bool) -> InputEvent {
        InputEvent::Key {
            scancode: 0x1E,
            extended: false,
            down,
            text: None,
        }
    }

    fn drained(control: &VncControl) -> Vec<ControlMsg> {
        std::iter::from_fn(|| control.queue.try_pop()).collect()
    }

    #[test]
    fn view_only_drops_every_input_event() {
        let control = VncControl::new(true);
        control.input(key(true));
        control.input(InputEvent::Text("a".into()));
        control.input(InputEvent::FocusLost);
        assert!(drained(&control).is_empty());
    }

    #[test]
    fn view_only_drops_actions_except_refresh() {
        let control = VncControl::new(true);
        control.action(SessionAction::SendCtrlAltDel);
        control.action(SessionAction::SetGrab(true));
        control.action(SessionAction::RequestRefresh);
        assert_eq!(
            drained(&control),
            vec![ControlMsg::Action(SessionAction::RequestRefresh)]
        );
    }

    #[test]
    fn view_only_drops_resize_because_it_changes_the_remote_desktop() {
        let control = VncControl::new(true);
        let geometry = ViewGeometry {
            width: 1024,
            height: 768,
            scale_percent: 100,
        };
        control.resize(geometry);
        assert!(drained(&control).is_empty());
        VncControl::new(false).resize(geometry); // interactive sessions still queue it
    }

    #[test]
    fn interactive_control_forwards_input_and_actions() {
        let control = VncControl::new(false);
        control.input(key(true));
        control.action(SessionAction::SendCtrlAltDel);
        assert_eq!(
            drained(&control),
            vec![
                ControlMsg::Input(key(true)),
                ControlMsg::Action(SessionAction::SendCtrlAltDel),
            ]
        );
    }
}
