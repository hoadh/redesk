//! Row 4: fast-path input: scancode, unicode, mouse incl. X1/X2/wheel/hwheel.

use std::time::Duration;

use ironrdp_input::{MouseButton, MousePosition, Operation, Scancode, WheelRotations};

use super::open;
use crate::conn::Channels;
use crate::types::{CheckResult, Ctx, Status};

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(
        4,
        "Fast-path input: scancode, unicode, mouse incl. X1/X2/wheel/hwheel",
    );
    match inner(ctx, &mut r).await {
        Ok(ok) => r.lab_gated(ctx, if ok { Status::Pass } else { Status::Fail }),
        Err(e) => {
            r.ev(format!("harness error: {e:#}"));
            r.lab_gated(ctx, Status::Fail)
        }
    }
}

async fn inner(ctx: &Ctx, r: &mut CheckResult) -> anyhow::Result<bool> {
    let mut s = open(ctx, Channels::default(), &[]).await?;
    s.pump_until(Duration::from_secs(8), |s| s.stats.graphics_updates >= 3)
        .await?;
    r.ev(format!("server input flags: {:?}", s.input_flags));
    let fastpath = s
        .input_flags
        .contains(ironrdp_pdu::rdp::capability_sets::InputFlags::FASTPATH_INPUT)
        || s.input_flags
            .contains(ironrdp_pdu::rdp::capability_sets::InputFlags::FASTPATH_INPUT_2);
    r.ev(format!("server advertises fast-path input: {fastpath}"));

    let (w, h) = s.desktop();
    let pos = MousePosition { x: w / 2, y: h / 2 };
    let mut kinds: Vec<String> = Vec::new();
    // Mouse: move, click, right click (opens a root menu on openbox => visible effect).
    kinds.extend(s.input([Operation::MouseMove(pos)]).await?);
    kinds.extend(
        s.input([
            Operation::MouseButtonPressed(MouseButton::Left),
            Operation::MouseButtonReleased(MouseButton::Left),
        ])
        .await?,
    );
    // Wheel vertical + horizontal.
    kinds.extend(
        s.input([Operation::WheelRotations(WheelRotations {
            is_vertical: true,
            rotation_units: 120,
        })])
        .await?,
    );
    kinds.extend(
        s.input([Operation::WheelRotations(WheelRotations {
            is_vertical: false,
            rotation_units: -120,
        })])
        .await?,
    );
    // X1 / X2 (MouseXPdu).
    for b in [MouseButton::X1, MouseButton::X2] {
        kinds.extend(
            s.input([
                Operation::MouseButtonPressed(b),
                Operation::MouseButtonReleased(b),
            ])
            .await?,
        );
    }
    // Scancode: 'a' (0x1E), unicode: e-acute.
    let a = Scancode::from_u8(false, 0x1E);
    kinds.extend(
        s.input([Operation::KeyPressed(a), Operation::KeyReleased(a)])
            .await?,
    );
    kinds.extend(
        s.input([
            Operation::UnicodeKeyPressed('\u{e9}'),
            Operation::UnicodeKeyReleased('\u{e9}'),
        ])
        .await?,
    );
    kinds.sort();
    let mut counts: Vec<(String, usize)> = Vec::new();
    for k in kinds {
        match counts.last_mut() {
            Some((n, c)) if *n == k => *c += 1,
            _ => counts.push((k, 1)),
        }
    }
    r.ev(format!("encoded fast-path event kinds: {counts:?}"));

    // Visible effect + survival: right click opens openbox root menu => server-driven dirty rects.
    let before = s.stats.graphics_updates;
    s.input([
        Operation::MouseButtonPressed(MouseButton::Right),
        Operation::MouseButtonReleased(MouseButton::Right),
    ])
    .await?;
    s.pump_until(Duration::from_secs(4), |s| {
        s.stats.graphics_updates > before
    })
    .await?;
    let effect = s.stats.graphics_updates > before;
    r.ev(format!(
        "server-driven graphics updates after right click: +{}",
        s.stats.graphics_updates - before
    ));
    r.ev(format!(
        "session alive after input burst: {}",
        s.stats.terminated.is_none()
    ));
    let p = super::dump_png(ctx, &s, "row04-after-input")?;
    r.artifacts.push(p);
    r.note("X1/X2 use TS_FP_POINTERX_EVENT (MouseEventEx); wheel/hwheel use PTRFLAGS_WHEEL/HWHEEL. Win11 acceptance (apps actually react) needs --lab.");
    Ok(fastpath && s.stats.terminated.is_none() && effect)
}
