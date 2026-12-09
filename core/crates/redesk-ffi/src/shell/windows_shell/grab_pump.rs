//! Keyboard grab: one pump thread owns the [`GrabController`] (low-level hook) of the app window
//! and forwards what the hook captured to the focused session.
//!
//! Commands from the shell arrive over a channel, so the exported calls stay non-blocking
//! enqueues; the thread applies them within one poll interval. The hook itself is installed only
//! while the focused session wants a grab (explicit toggle, or fullscreen with the default
//! policy) and only swallows keys while the app window is foreground (see `keyboard_hook`).
//! Key contents are never logged.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use platform_windows::input::grab_policy::{GrabController, GrabPolicy, ReleaseHotkey};
use platform_windows::panic_guard::spawn_guarded;
use redesk_core::ids::SessionId;
use redesk_core::session::InputEvent;

use crate::shell::ShellOutput;

/// How long the pump waits for a hook event before it looks at its command queue again. A key
/// wakes it at once; this only bounds the latency of a grab toggle.
const POLL: Duration = Duration::from_millis(10);

enum Cmd {
    MainWindow(isize),
    Focus(Option<SessionId>),
    Grab(SessionId, bool),
    Fullscreen(SessionId, bool),
    Gone(SessionId),
    Stop,
}

pub(super) struct GrabPump {
    tx: Sender<Cmd>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl GrabPump {
    pub(super) fn start(output: Arc<OnceLock<Arc<dyn ShellOutput>>>) -> std::io::Result<Self> {
        let (tx, rx) = channel();
        let join = spawn_guarded(
            "redesk-grab-pump",
            move || Pump::new(output).run(&rx),
            |message| tracing::error!(%message, "grab pump panicked; keyboard grab is off"),
        )?;
        Ok(Self {
            tx,
            join: Mutex::new(Some(join)),
        })
    }

    fn send(&self, cmd: Cmd) {
        // A closed channel means the pump is stopped (shutdown): nothing to do.
        let _ = self.tx.send(cmd);
    }

    pub(super) fn set_main_window(&self, hwnd: isize) {
        self.send(Cmd::MainWindow(hwnd));
    }

    pub(super) fn set_focused(&self, session: Option<SessionId>) {
        self.send(Cmd::Focus(session));
    }

    pub(super) fn set_grab(&self, session: SessionId, on: bool) {
        self.send(Cmd::Grab(session, on));
    }

    pub(super) fn set_fullscreen(&self, session: SessionId, on: bool) {
        self.send(Cmd::Fullscreen(session, on));
    }

    pub(super) fn session_gone(&self, session: SessionId) {
        self.send(Cmd::Gone(session));
    }

    /// Uninstalls the hook and joins the thread. Idempotent.
    pub(super) fn stop(&self) {
        let join = self
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(join) = join {
            self.send(Cmd::Stop);
            let _ = join.join();
        }
    }
}

struct Pump {
    output: Arc<OnceLock<Arc<dyn ShellOutput>>>,
    hwnd: Option<isize>,
    controller: Option<GrabController>,
    focused: Option<SessionId>,
    grabbing: HashSet<SessionId>,
    fullscreen: HashSet<SessionId>,
}

impl Pump {
    fn new(output: Arc<OnceLock<Arc<dyn ShellOutput>>>) -> Self {
        Self {
            output,
            hwnd: None,
            controller: None,
            focused: None,
            grabbing: HashSet::new(),
            fullscreen: HashSet::new(),
        }
    }

    fn run(mut self, rx: &Receiver<Cmd>) {
        loop {
            // Commands first, so a toggle never waits behind a poll.
            while let Ok(cmd) = rx.try_recv() {
                if matches!(cmd, Cmd::Stop) {
                    return;
                }
                self.handle(cmd);
            }
            if let Some(controller) = self.controller.as_mut() {
                let polled = controller.poll_wait(POLL);
                if let Some(session) = self.focused {
                    self.forward(session, polled.events);
                    if polled.grab_released {
                        self.released(session);
                    }
                }
            } else {
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                    Ok(cmd) => self.handle(cmd),
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::MainWindow(hwnd) => {
                self.hwnd = Some(hwnd);
                self.apply();
            }
            Cmd::Focus(next) => {
                if next != self.focused {
                    // Keys still down on the old target must not stay stuck there.
                    let previous = self.focused;
                    let ups = self
                        .controller
                        .as_mut()
                        .map(GrabController::focus_lost)
                        .unwrap_or_default();
                    if let Some(previous) = previous {
                        self.forward(previous, ups);
                    }
                    self.focused = next;
                    self.apply_for(previous);
                }
            }
            Cmd::Grab(session, on) => {
                if on {
                    self.grabbing.insert(session);
                } else {
                    self.grabbing.remove(&session);
                }
                self.apply();
            }
            Cmd::Fullscreen(session, on) => {
                if on {
                    self.fullscreen.insert(session);
                } else {
                    self.fullscreen.remove(&session);
                }
                self.apply();
            }
            Cmd::Gone(session) => {
                self.grabbing.remove(&session);
                self.fullscreen.remove(&session);
                if self.focused == Some(session) {
                    self.handle(Cmd::Focus(None));
                } else {
                    self.apply();
                }
            }
            Cmd::Stop => {}
        }
    }

    fn apply(&mut self) {
        self.apply_for(self.focused);
    }

    /// Brings the hook in line with what the focused session wants. Key-ups produced by ending a
    /// grab go to `previous` (the session that was grabbing).
    fn apply_for(&mut self, previous: Option<SessionId>) {
        let (explicit, fullscreen) = match self.focused {
            Some(s) => (self.grabbing.contains(&s), self.fullscreen.contains(&s)),
            None => (false, false),
        };
        if self.controller.is_none() && (explicit || fullscreen) {
            let Some(hwnd) = self.hwnd else {
                tracing::warn!("keyboard grab wanted but no main window was registered");
                return;
            };
            // Text on: VNC sends the typed character (keysym); scancode protocols ignore it.
            match GrabController::new(hwnd, GrabPolicy::default(), ReleaseHotkey::default(), true) {
                Ok(c) => self.controller = Some(c),
                Err(e) => {
                    tracing::warn!(error = %e, "keyboard hook could not be installed");
                    return;
                }
            }
        }
        let Some(controller) = self.controller.as_mut() else {
            return;
        };
        let mut ups = Vec::new();
        for result in [
            controller.set_explicit_grab(explicit),
            controller.set_fullscreen(fullscreen),
        ] {
            match result {
                Ok(events) => ups.extend(events),
                Err(e) => tracing::warn!(error = %e, "keyboard grab toggle failed"),
            }
        }
        if let Some(target) = previous.or(self.focused) {
            self.forward(target, ups);
        }
    }

    fn forward(&self, session: SessionId, events: Vec<InputEvent>) {
        if events.is_empty() {
            return;
        }
        if let Some(output) = self.output.get() {
            for event in events {
                output.send_input(session, event);
            }
        }
    }

    /// The release hotkey fired for `session`: its explicit grab is over (the controller keeps
    /// fullscreen grabs suppressed until fullscreen is left).
    fn released(&mut self, session: SessionId) {
        self.grabbing.remove(&session);
        if let Some(output) = self.output.get() {
            output.grab_released(session);
        }
    }
}
