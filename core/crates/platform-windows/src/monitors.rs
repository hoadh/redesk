//! Monitor enumeration: bounds, work area, DPI, primary flag and device name.
//!
//! Coordinates are virtual-screen pixels of the *calling process's* DPI awareness (the app is
//! per-monitor-v2 aware; a DPI-unaware test process sees virtualized values). The DPI is the
//! effective DPI (`MDT_EFFECTIVE_DPI`, 96 = 100%), falling back to 96 when the query fails.

use redesk_core::error::RedeskError;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_core::BOOL;

use crate::panic_guard::guard;

/// `MONITORINFO::dwFlags` bit of the primary monitor (not exported by the bindings).
const MONITORINFOF_PRIMARY: u32 = 1;

/// Default DPI (100% scale).
pub const DEFAULT_DPI: u32 = 96;

/// Rectangle in virtual-screen pixels (`right`/`bottom` exclusive, like Win32 `RECT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

impl From<RECT> for ScreenRect {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    /// Full monitor rectangle.
    pub rect: ScreenRect,
    /// Rectangle without taskbar and docked bars.
    pub work_area: ScreenRect,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub primary: bool,
    /// GDI device name, for example `\\.\DISPLAY1`.
    pub device_name: String,
}

/// Lists the monitors attached to the desktop (primary first is *not* guaranteed).
pub fn enumerate() -> Result<Vec<MonitorInfo>, RedeskError> {
    let mut found: Vec<MonitorInfo> = Vec::new();
    // SAFETY: `found` outlives the call and the callback only runs during it, on this thread;
    // the pointer travels as the opaque LPARAM.
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut found as *mut Vec<MonitorInfo> as isize),
        )
    };
    if ok.as_bool() {
        Ok(found)
    } else {
        Err(RedeskError::internal("EnumDisplayMonitors failed"))
    }
}

unsafe extern "system" fn enum_proc(
    monitor: HMONITOR,
    _dc: HDC,
    _clip: *mut RECT,
    data: LPARAM,
) -> BOOL {
    guard("monitor-enum", BOOL(0), || {
        // SAFETY: `data` is the `&mut Vec` passed by `enumerate`, alive for the whole call.
        let found = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
        if let Some(info) = query(monitor) {
            found.push(info);
        }
        BOOL(1)
    })
}

fn query(monitor: HMONITOR) -> Option<MonitorInfo> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a MONITORINFOEXW with cbSize set; the pointer to its first field is a
    // valid MONITORINFO for the extended struct.
    let ok = unsafe {
        GetMonitorInfoW(
            monitor,
            &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
        )
    };
    if !ok.as_bool() {
        return None;
    }
    let (mut dpi_x, mut dpi_y) = (DEFAULT_DPI, DEFAULT_DPI);
    // SAFETY: valid monitor handle and two valid out pointers. Failure keeps the defaults.
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_err() {
        (dpi_x, dpi_y) = (DEFAULT_DPI, DEFAULT_DPI);
    }
    let name_len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    Some(MonitorInfo {
        rect: info.monitorInfo.rcMonitor.into(),
        work_area: info.monitorInfo.rcWork.into(),
        dpi_x,
        dpi_y,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        device_name: String::from_utf16_lossy(&info.szDevice[..name_len]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_at_least_one_monitor_with_sane_geometry() {
        let monitors = enumerate().expect("enumerate");
        // A headless CI session may have none; a desktop session has exactly one primary.
        if monitors.is_empty() {
            return;
        }
        assert_eq!(monitors.iter().filter(|m| m.primary).count(), 1);
        for m in &monitors {
            assert!(m.rect.width() > 0 && m.rect.height() > 0, "{m:?}");
            assert!(m.work_area.width() <= m.rect.width(), "{m:?}");
            assert!(
                m.dpi_x >= DEFAULT_DPI / 2 && m.dpi_y >= DEFAULT_DPI / 2,
                "{m:?}"
            );
            // A disconnected session (RDP/console session left in "Disc" state) reports its
            // single virtual display as "WinDisc" instead of `\\.\DISPLAYn`.
            assert!(
                m.device_name.starts_with("\\\\.\\DISPLAY") || m.device_name == "WinDisc",
                "{m:?}"
            );
        }
    }
}
