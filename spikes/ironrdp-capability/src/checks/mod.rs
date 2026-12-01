//! One module per matrix row. `run` dispatches by row number.

mod c01_tls_trust;
mod c02_nla_downgrade;
mod c03_graphics;
mod c04_input;
mod c05_dynres;
mod c06_clipboard;
mod c07_pointer;
mod c08_licensing;
mod c09_rdpfile;
mod c10_server_name;
mod c11_sw_h264;
mod c12_deps;
mod c13_kerberos;

use std::sync::{Arc, Mutex};

use crate::conn::{
    self, Channels, ConnectError, ConnectOpts, Connected, HookRecord, Profile, SharedHook, TrustCfg,
};
use crate::relay::{Relay, RelayStats};
use crate::types::{CheckResult, Ctx, Status};

pub async fn run(id: u8, ctx: &Ctx) -> CheckResult {
    let res = match id {
        1 => c01_tls_trust::run(ctx).await,
        2 => c02_nla_downgrade::run(ctx).await,
        3 => c03_graphics::run(ctx).await,
        4 => c04_input::run(ctx).await,
        5 => c05_dynres::run(ctx).await,
        6 => c06_clipboard::run(ctx).await,
        7 => c07_pointer::run(ctx).await,
        8 => c08_licensing::run(ctx).await,
        9 => c09_rdpfile::run(ctx).await,
        10 => c10_server_name::run(ctx).await,
        11 => c11_sw_h264::run(ctx).await,
        12 => c12_deps::run(ctx).await,
        13 => c13_kerberos::run(ctx).await,
        other => {
            let mut r = CheckResult::new(other, "unknown row");
            r.ev(format!("no such row {other}"));
            r.with(Status::Fail)
        }
    };
    // Drain any panic-free error text into the log so a failed row is diagnosable from run.log.
    tracing::info!(row = res.id, status = %res.status, "row done");
    res
}

pub fn host_of(server: &str) -> &str {
    server.rsplit_once(':').map_or(server, |(h, _)| h)
}

/// Base options against `ctx.server`. Windows lab servers get NLA-only; xrdp (no NLA) gets TLS-only.
pub fn base_opts(ctx: &Ctx, channels: Channels) -> ConnectOpts {
    ConnectOpts {
        socket_addr: ctx.server.clone(),
        server_name: host_of(&ctx.server).to_owned(),
        user: ctx.user.clone(),
        domain: ctx.domain.clone(),
        password: ctx.password(),
        profile: if ctx.lab {
            Profile::NlaOnly
        } else {
            Profile::TlsOnly
        },
        trust: TrustCfg::accept_unknown(),
        desktop: (1280, 800),
        channels,
        suppress_cookie: false,
        relay: None,
        codecs: &[],
        pointer_software_rendering: true,
    }
}

pub async fn connect_plain(ctx: &Ctx, channels: Channels) -> Result<Connected, ConnectError> {
    let hook: SharedHook = Arc::new(Mutex::new(HookRecord::default()));
    conn::connect(base_opts(ctx, channels), hook).await
}

/// Everything observed in one connection attempt through the relay.
pub struct RelayRun {
    pub result: Result<Connected, ConnectError>,
    pub stats: Arc<RelayStats>,
    pub hook: HookRecord,
    pub socket_addr: String,
}

/// Connect through the in-process relay with a TLS/CredSSP server name different from the socket.
pub async fn run_via_relay(
    ctx: &Ctx,
    server_name: &str,
    profile: Profile,
    trust: TrustCfg,
    suppress_cookie: bool,
) -> anyhow::Result<RelayRun> {
    let relay = Relay::start(ctx.server.clone()).await?;
    let hook: SharedHook = Arc::new(Mutex::new(HookRecord::default()));
    let mut o = base_opts(ctx, Channels::default());
    o.socket_addr = relay.addr.to_string();
    o.server_name = server_name.to_owned();
    o.profile = profile;
    o.trust = trust;
    o.suppress_cookie = suppress_cookie;
    o.relay = Some(relay.stats.clone());
    let socket_addr = o.socket_addr.clone();
    let result = conn::connect(o, hook.clone()).await;
    // Let the relay observe the close/final bytes before the caller reads counters.
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let rec = hook.lock().map(|h| h.clone()).unwrap_or_default();
    Ok(RelayRun {
        result,
        stats: relay.stats,
        hook: rec,
        socket_addr,
    })
}

/// Connect and wrap the result in a pumping `Session`.
pub async fn open_with(
    ctx: &Ctx,
    channels: Channels,
    codecs: &'static [&'static str],
    pointer_sw: bool,
) -> anyhow::Result<crate::session::Session> {
    let hook: SharedHook = Arc::new(Mutex::new(HookRecord::default()));
    let mut o = base_opts(ctx, channels);
    o.codecs = codecs;
    o.pointer_software_rendering = pointer_sw;
    let c = conn::connect(o, hook)
        .await
        .map_err(|e| anyhow::anyhow!("connect: {e}"))?;
    Ok(crate::session::Session::new(c))
}

/// Connect with software cursor compositing (default).
pub async fn open(
    ctx: &Ctx,
    channels: Channels,
    codecs: &'static [&'static str],
) -> anyhow::Result<crate::session::Session> {
    let hook: SharedHook = Arc::new(Mutex::new(HookRecord::default()));
    let mut o = base_opts(ctx, channels);
    o.codecs = codecs;
    let c = conn::connect(o, hook)
        .await
        .map_err(|e| anyhow::anyhow!("connect: {e}"))?;
    Ok(crate::session::Session::new(c))
}

/// Save the current framebuffer as `<out>/<name>.png`.
pub fn dump_png(
    ctx: &Ctx,
    s: &crate::session::Session,
    name: &str,
) -> anyhow::Result<std::path::PathBuf> {
    let path = ctx.out.join(format!("{name}.png"));
    let (w, h) = s.desktop();
    crate::report::write_png(&path, s.image.data(), w, h)?;
    Ok(path)
}

/// Run a shell command inside the xrdp test container's X session (dev convenience, fixture only).
/// Returns None when `REDESK_XRDP_CONTAINER` is unset.
pub async fn container_exec(shell_cmd: String) -> Option<String> {
    let container = std::env::var("REDESK_XRDP_CONTAINER").ok()?;
    let out = tokio::process::Command::new("docker")
        .args([
            "exec",
            "-u",
            "redesk",
            "-e",
            "DISPLAY=:10",
            &container,
            "sh",
            "-c",
            &shell_cmd,
        ])
        .output()
        .await
        .ok()?;
    Some(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// Start a visible xterm in the xrdp session so framebuffer dumps show real content.
pub async fn launch_xterm() {
    let _ = container_exec(
        "nohup xterm -geometry 90x24+80+80 -bg '#203040' -fg white >/dev/null 2>&1 &".into(),
    )
    .await;
}
