//! Text for the windowed keyboard path: keys the C# view reports while no grab is active.
//!
//! The grab path resolves text in [`super::grab_policy::GrabProcessor`]. This gives the windowed
//! path the same result, so VNC gets the character the user typed (Shift, AltGr, dead keys,
//! active layout) instead of the US-layout keysym of the bare scancode. Without it, Shift+a
//! arrives as `a` on servers that map keysyms only (macOS Screen Sharing, RealVNC).
//!
//! The resolved text is never logged.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, HKL, MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW,
};

use super::key_state_tracker::KeyStateTracker;
use super::text_resolution::{Modifiers, TextResolver, foreground_layout};

const VK_CAPITAL: i32 = 0x14;

#[derive(Debug, Default)]
pub struct WindowedText {
    tracker: KeyStateTracker,
    resolver: TextResolver,
}

impl WindowedText {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a key transition and returns the text of a key-down. `os_scancode`/`os_extended`
    /// are what the view reported (used for the virtual-key lookup); `wire` is the converted
    /// key identity (used for the modifier state).
    pub fn key(
        &mut self,
        os_scancode: u16,
        os_extended: bool,
        wire: (u16, bool),
        down: bool,
    ) -> Option<String> {
        // The OS state is accurate here (the windowed path swallows nothing), and Caps Lock is a
        // toggle the tracker cannot know from key transitions alone.
        // SAFETY: GetKeyState takes a plain virtual-key code.
        let caps_lock = unsafe { GetKeyState(VK_CAPITAL) } & 1 != 0;
        self.key_with_layout(
            foreground_layout(),
            os_scancode,
            os_extended,
            wire,
            down,
            caps_lock,
        )
    }

    /// [`Self::key`] with an explicit layout and Caps Lock state (tests).
    pub fn key_with_layout(
        &mut self,
        hkl: HKL,
        os_scancode: u16,
        os_extended: bool,
        wire: (u16, bool),
        down: bool,
        caps_lock: bool,
    ) -> Option<String> {
        self.tracker.observe_key(wire.0, wire.1, down);
        if !down {
            return None;
        }
        let code = u32::from(os_scancode & 0xFF) | if os_extended { 0xE000 } else { 0 };
        // SAFETY: plain value arguments; 0 means "no mapping".
        let vk = unsafe { MapVirtualKeyExW(code, MAPVK_VSC_TO_VK_EX, Some(hkl)) };
        if vk == 0 {
            return None;
        }
        let mods = Modifiers::from_tracker(&self.tracker, caps_lock);
        self.resolver
            .resolve(hkl, vk as u16, os_scancode & 0xFF, mods)
    }

    /// Focus lost: every key counts as released, a pending dead key is dropped.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}
