//! Session state, disconnect reasons and input records.

use std::time::Duration;

use redesk_core::session::{
    DisconnectCode, DisconnectReason, InputEvent, SessionAction, SessionInfo, SessionState,
    ViewGeometry,
};

use crate::common_types::FfiServerText;
use crate::errors::CoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiDisconnectCode {
    UserRequested,
    ServerClosed,
    NetworkLost,
    ConnectFailed,
    AuthFailed,
    TrustRejected,
    DowngradeBlocked,
    Timeout,
    ProtocolError,
    InvalidProfile,
    InternalError,
}

impl From<DisconnectCode> for FfiDisconnectCode {
    fn from(c: DisconnectCode) -> Self {
        match c {
            DisconnectCode::UserRequested => Self::UserRequested,
            DisconnectCode::ServerClosed => Self::ServerClosed,
            DisconnectCode::NetworkLost => Self::NetworkLost,
            DisconnectCode::ConnectFailed => Self::ConnectFailed,
            DisconnectCode::AuthFailed => Self::AuthFailed,
            DisconnectCode::TrustRejected => Self::TrustRejected,
            DisconnectCode::DowngradeBlocked => Self::DowngradeBlocked,
            DisconnectCode::Timeout => Self::Timeout,
            DisconnectCode::ProtocolError => Self::ProtocolError,
            DisconnectCode::InvalidProfile => Self::InvalidProfile,
            // `DisconnectCode` is non-exhaustive: unknown codes surface as internal errors.
            _ => Self::InternalError,
        }
    }
}

/// Why a session ended (or why a reconnect is happening).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiDisconnectReason {
    pub code: FfiDisconnectCode,
    /// Whether the user may reasonably try again (the app's auto-reconnect has already given up).
    pub retryable: bool,
    /// Text from the remote server, already sanitized; render with its label.
    pub server_text: Option<FfiServerText>,
    /// UI string-table key, e.g. `disconnect.auth_failed`.
    pub message_key: String,
}

impl From<&DisconnectReason> for FfiDisconnectReason {
    fn from(r: &DisconnectReason) -> Self {
        Self {
            code: r.code.into(),
            retryable: r.retryable,
            server_text: r.server_text.as_ref().map(Into::into),
            message_key: r.message_key.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiSessionState {
    Idle,
    OpeningTunnel,
    Connecting,
    TrustCheck,
    Authenticating,
    Connected,
    Reconnecting { attempt: u32, delay_ms: u64 },
    Disconnected { reason: FfiDisconnectReason },
    Cancelled,
}

/// Saturating `Duration` -> milliseconds.
pub fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

impl From<&SessionState> for FfiSessionState {
    fn from(s: &SessionState) -> Self {
        match s {
            SessionState::Idle => Self::Idle,
            SessionState::OpeningTunnel => Self::OpeningTunnel,
            SessionState::Connecting => Self::Connecting,
            SessionState::TrustCheck => Self::TrustCheck,
            SessionState::Authenticating => Self::Authenticating,
            SessionState::Connected => Self::Connected,
            SessionState::Reconnecting { attempt, delay } => Self::Reconnecting {
                attempt: *attempt,
                delay_ms: millis(*delay),
            },
            SessionState::Disconnected(reason) => Self::Disconnected {
                reason: reason.into(),
            },
            SessionState::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiSessionInfo {
    pub id: u64,
    pub profile_id: String,
    pub state: FfiSessionState,
}

impl From<&SessionInfo> for FfiSessionInfo {
    fn from(i: &SessionInfo) -> Self {
        Self {
            id: i.id.get(),
            profile_id: i.profile.to_string(),
            state: (&i.state).into(),
        }
    }
}

/// Keyboard and pointer input from the view. Carries **no typed text**: text may be a password
/// typed into the remote session, and generated records print every field in `ToString`. Typed
/// text goes through `SessionApi.send_text` as a plain parameter.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum FfiInputEvent {
    /// OS scancode and extended flag as WinUI `KeyStatus` reports them; the platform layer
    /// normalizes them to the wire convention (NumLock / Pause) and drops unmappable keys.
    Key {
        scancode: u16,
        extended: bool,
        down: bool,
    },
    /// Position in view-local DIPs (what WinUI reports); the platform layer maps it to remote
    /// pixels with the layout the presenter draws. `buttons` is the pressed-button bitmask
    /// (`1` left, `2` right, `4` middle, `8` X1, `16` X2).
    Pointer { x: f32, y: f32, buttons: u8 },
    /// Raw wheel deltas, 120 per notch, positive = up / right. The platform layer accumulates
    /// sub-notch deltas and emits whole notches.
    Wheel { dx: i16, dy: i16 },
    /// The view lost focus: release every held key and button.
    FocusLost,
}

/// Longest accepted `send_text` string (paste is the clipboard's job, not input).
pub const MAX_INPUT_TEXT_CHARS: usize = 4096;

impl FfiInputEvent {
    /// `None` when the event is malformed (non-finite pointer position).
    pub fn to_domain(self) -> Option<InputEvent> {
        match self {
            Self::Key {
                scancode,
                extended,
                down,
            } => Some(InputEvent::Key {
                scancode,
                extended,
                down,
                text: None,
            }),
            Self::Pointer { x, y, buttons } => {
                (x.is_finite() && y.is_finite()).then_some(InputEvent::Pointer { x, y, buttons })
            }
            Self::Wheel { dx, dy } => Some(InputEvent::Wheel { dx, dy }),
            Self::FocusLost => Some(InputEvent::FocusLost),
        }
    }
}

/// What `send_input` did with the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiInputResult {
    Queued,
    /// Merged into the pending pointer move / resize.
    Coalesced,
    /// The control queue is full (stalled protocol): the event was discarded.
    Dropped,
    /// The session has ended (a normal race while closing).
    SessionGone,
    /// Malformed event (non-finite coordinates) or oversized text: discarded.
    Rejected,
    /// Valid but dropped by input mapping: a key the wire has no code for, a button press in the
    /// letterbox, a pointer move before the first frame, sub-notch wheel movement.
    Ignored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiSessionAction {
    SendCtrlAltDel,
    /// Ask the server for a full frame (after the view was re-attached).
    RequestRefresh,
}

impl From<FfiSessionAction> for SessionAction {
    fn from(a: FfiSessionAction) -> Self {
        match a {
            FfiSessionAction::SendCtrlAltDel => Self::SendCtrlAltDel,
            FfiSessionAction::RequestRefresh => Self::RequestRefresh,
        }
    }
}

const MAX_VIEW_DIMENSION: u32 = 16_384;

/// Validates the view size in physical pixels and the display scale in percent.
pub fn view_geometry(
    width: u32,
    height: u32,
    scale_percent: u16,
) -> Result<ViewGeometry, CoreError> {
    if width == 0 || height == 0 || width > MAX_VIEW_DIMENSION || height > MAX_VIEW_DIMENSION {
        return Err(CoreError::invalid(
            "size",
            format!("width and height must be 1..={MAX_VIEW_DIMENSION}"),
        ));
    }
    if !(50..=500).contains(&scale_percent) {
        return Err(CoreError::invalid(
            "scale_percent",
            "must be between 50 and 500",
        ));
    }
    Ok(ViewGeometry {
        width,
        height,
        scale_percent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_conversion_keeps_reason_and_server_text() {
        let reason = DisconnectReason::new(DisconnectCode::AuthFailed).with_server_text("bye\u{7}");
        let ffi = FfiSessionState::from(&SessionState::Disconnected(reason));
        let FfiSessionState::Disconnected { reason } = ffi else {
            panic!("wrong state");
        };
        assert_eq!(reason.code, FfiDisconnectCode::AuthFailed);
        assert!(!reason.retryable);
        assert_eq!(reason.message_key, "disconnect.auth_failed");
        assert_eq!(reason.server_text.unwrap().text, "bye");

        let r = FfiSessionState::from(&SessionState::Reconnecting {
            attempt: 2,
            delay: Duration::from_millis(1500),
        });
        assert_eq!(
            r,
            FfiSessionState::Reconnecting {
                attempt: 2,
                delay_ms: 1500
            }
        );
    }

    #[test]
    fn malformed_input_is_rejected_at_the_boundary() {
        let nan = FfiInputEvent::Pointer {
            x: f32::NAN,
            y: 0.0,
            buttons: 0,
        };
        assert!(nan.to_domain().is_none());
        let ok = FfiInputEvent::Pointer {
            x: 1.0,
            y: 2.0,
            buttons: 1,
        };
        assert_eq!(
            ok.to_domain(),
            Some(InputEvent::Pointer {
                x: 1.0,
                y: 2.0,
                buttons: 1
            })
        );
    }

    #[test]
    fn geometry_is_validated() {
        assert!(view_geometry(1920, 1080, 125).is_ok());
        assert!(view_geometry(0, 1080, 100).is_err());
        assert!(view_geometry(1920, 100_000, 100).is_err());
        assert!(view_geometry(1920, 1080, 10).is_err());
    }
}
