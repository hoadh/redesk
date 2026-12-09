//! Native input pipeline (Phase 05).
//!
//! Two keyboard paths produce the same output `InputEvent::Key { scancode, extended, down, text }`:
//! * windowed: the C# view sends OS scancodes (`KeyStatus.ScanCode` + `IsExtendedKey`), converted
//!   with [`scancode::os_to_wire`], text from [`windowed_text`];
//! * grab: [`keyboard_hook::KeyboardHook`] (LL hook thread) behind [`grab_policy::GrabController`].
//!
//! [`pointer`] maps view coordinates, buttons and wheel; [`text_resolution`] resolves characters;
//! [`key_state_tracker`] prevents stuck keys on the remote side.

pub mod grab_policy;
pub mod key_state_tracker;
pub mod keyboard_hook;
pub mod pointer;
pub mod scancode;
pub mod text_resolution;
pub mod windowed_text;
