//! Row 6: CLIPRDR text both directions.
//!
//! Server-side clipboard actions on the xrdp container use `docker exec ... xclip` when env
//! `REDESK_XRDP_CONTAINER` is set (dev convenience, test fixture only). Without it only the
//! channel negotiation is verified.

use std::time::Duration;

use ironrdp_cliprdr::pdu::{ClipboardFormat, ClipboardFormatId, FormatDataResponse};
use ironrdp_cliprdr::{Client, Cliprdr};

use super::{container_exec, open};
use crate::clip_backend::{ClipState, SharedClip, TextBackend};
use crate::conn::Channels;
use crate::session::Session;
use crate::types::{CheckResult, Ctx, Status};

const CLIENT_TEXT: &str = "redesk-g2a client->server \u{e9}\u{4e2d}";
const SERVER_TEXT: &str = "redesk-g2a server->client";

pub async fn run(ctx: &Ctx) -> CheckResult {
    let mut r = CheckResult::new(6, "cliprdr text both ways");
    match inner(ctx, &mut r).await {
        Ok(st) => r.lab_gated(ctx, st),
        Err(e) => {
            r.ev(format!("harness error: {e:#}"));
            r.lab_gated(ctx, Status::Fail)
        }
    }
}

async fn send_svc<M>(
    s: &mut Session,
    msgs: ironrdp_svc::SvcProcessorMessages<M>,
) -> anyhow::Result<()>
where
    M: ironrdp_svc::SvcProcessor + 'static,
{
    let bytes = s
        .stage
        .process_svc_processor_messages(msgs)
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    s.send(&bytes).await
}

/// Pump in short slices, answering the server's FormatDataRequests with `CLIENT_TEXT`.
async fn serve(
    s: &mut Session,
    st: &SharedClip,
    dur: Duration,
    mut done: impl FnMut(&ClipState) -> bool,
) -> anyhow::Result<bool> {
    let end = std::time::Instant::now() + dur;
    while std::time::Instant::now() < end {
        s.pump_until(Duration::from_millis(250), |_| false).await?;
        let (pending, finished) = {
            let mut g = st
                .lock()
                .map_err(|_| anyhow::anyhow!("clip state poisoned"))?;
            (g.pending_request.take(), done(&g))
        };
        if pending.is_some() {
            let resp = FormatDataResponse::new_unicode_string(CLIENT_TEXT);
            let msgs = s
                .stage
                .get_svc_processor::<Cliprdr<Client>>()
                .ok_or_else(|| anyhow::anyhow!("no cliprdr"))?
                .submit_format_data(resp)
                .map_err(|e| anyhow::anyhow!("submit_format_data: {e:?}"))?;
            send_svc(s, msgs).await?;
        }
        if finished {
            return Ok(true);
        }
        if s.stats.terminated.is_some() {
            break;
        }
    }
    Ok(false)
}

async fn inner(ctx: &Ctx, r: &mut CheckResult) -> anyhow::Result<Status> {
    let st: SharedClip = Default::default();
    let cliprdr = Cliprdr::<Client>::new(Box::new(TextBackend::new(st.clone())));
    let ch = Channels {
        cliprdr: Some(cliprdr),
        drdynvc: None,
        gfx: false,
    };
    let mut s = open(ctx, ch, &[]).await?;
    // MS-RDPECLIP init: server Capabilities + Monitor Ready -> backend asks for the first format
    // list -> app calls initiate_copy (client caps + temp dir + format list) -> FormatListResponse -> ready.
    let asked = serve(&mut s, &st, Duration::from_secs(12), |c| {
        c.initial_format_list_requested
    })
    .await?;
    r.ev(format!(
        "server Monitor Ready seen (backend asked for initial format list) = {asked}"
    ));
    if asked {
        let msgs = s
            .stage
            .get_svc_processor_mut::<Cliprdr<Client>>()
            .ok_or_else(|| anyhow::anyhow!("no cliprdr"))?
            .initiate_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)])
            .map_err(|e| anyhow::anyhow!("initiate_copy(init): {e:?}"))?;
        send_svc(&mut s, msgs).await?;
    }
    let ready = serve(&mut s, &st, Duration::from_secs(8), |c| c.ready).await?;
    r.ev(format!(
        "cliprdr ready={ready}, negotiated caps={:?}",
        st.lock().map(|g| g.negotiated).ok().flatten()
    ));
    if !ready {
        return Ok(Status::Fail);
    }
    let driver = std::env::var("REDESK_XRDP_CONTAINER").is_ok();

    // Client -> server: announce CF_UNICODETEXT; xclip on the server then pulls the data.
    let msgs = s
        .stage
        .get_svc_processor_mut::<Cliprdr<Client>>()
        .ok_or_else(|| anyhow::anyhow!("no cliprdr"))?
        .initiate_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)])
        .map_err(|e| anyhow::anyhow!("initiate_copy: {e:?}"))?;
    send_svc(&mut s, msgs).await?;
    serve(&mut s, &st, Duration::from_secs(3), |c| {
        c.format_list_ok.is_some()
    })
    .await?;
    r.ev(format!(
        "client->server format list acknowledged = {:?}",
        st.lock().map(|g| g.format_list_ok).ok().flatten()
    ));
    let mut c2s_ok = None;
    if driver {
        let reader = tokio::spawn(container_exec(
            "timeout 8 xclip -o -selection clipboard -t UTF8_STRING 2>&1".into(),
        ));
        serve(&mut s, &st, Duration::from_secs(9), |c| c.requests_seen > 0).await?;
        let out = reader.await.ok().flatten().unwrap_or_default();
        c2s_ok = Some(out.trim() == CLIENT_TEXT);
        r.ev(format!(
            "client->server text: server xclip read {:?} (matches={:?}), requests seen={}",
            out.trim(),
            c2s_ok,
            st.lock().map(|g| g.requests_seen).unwrap_or(0)
        ));
    }

    // Server -> client.
    let mut s2c_ok = None;
    if driver {
        let _ = container_exec(format!(
            "printf %s \"{SERVER_TEXT}\" | xclip -i -selection clipboard -t UTF8_STRING"
        ))
        .await;
        let got_list = serve(&mut s, &st, Duration::from_secs(8), |c| {
            !c.remote_formats.is_empty()
        })
        .await?;
        let formats = st
            .lock()
            .map(|g| g.remote_formats.clone())
            .unwrap_or_default();
        r.ev(format!(
            "server->client format list received={got_list}: {formats:?}"
        ));
        if formats.contains(&ClipboardFormatId::CF_UNICODETEXT.value()) {
            let msgs = s
                .stage
                .get_svc_processor_mut::<Cliprdr<Client>>()
                .ok_or_else(|| anyhow::anyhow!("no cliprdr"))?
                .initiate_paste(ClipboardFormatId::CF_UNICODETEXT)
                .map_err(|e| anyhow::anyhow!("initiate_paste: {e:?}"))?;
            send_svc(&mut s, msgs).await?;
            serve(&mut s, &st, Duration::from_secs(6), |c| {
                c.received_text.is_some() || c.received_error
            })
            .await?;
        }
        let g = st.lock().map_err(|_| anyhow::anyhow!("poisoned"))?;
        s2c_ok = Some(g.received_text.as_deref() == Some(SERVER_TEXT));
        r.ev(format!(
            "server->client text received={:?} (matches={:?})",
            g.received_text, s2c_ok
        ));
    } else {
        r.note("REDESK_XRDP_CONTAINER not set: only capability negotiation verified (no server-side clipboard driver).");
    }
    if let Ok(g) = st.lock() {
        r.ev(format!(
            "backend callbacks ran on thread {:?} (the session pump thread; a Windows backend must be created on the GUI STA thread and marshalled to)",
            g.callback_thread
        ));
    }
    r.note("Windows backend threading (per ironrdp-cliprdr-native docs): WinClipboard owns a hidden window, must live on the GUI/STA thread with a message loop; only its backend factory is usable from other threads. redesk wiring is P09 work.");
    Ok(match (c2s_ok, s2c_ok) {
        (Some(true), Some(true)) => Status::Pass,
        (None, None) => Status::Partial,
        _ => Status::Fail,
    })
}
