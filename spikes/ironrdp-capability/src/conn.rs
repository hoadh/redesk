//! Connection driver with the async trust hook between TLS and CredSSP/ClientInfo.
//!
//! IronRDP connector state machine (ironrdp-connector 0.12.0, ironrdp-async 0.12.0):
//!
//! ```text
//! connect_begin():  ConnectionInitiation{SendRequest,WaitConfirm}   <- X.224 CR/CC (plaintext)
//!                   -> EnhancedSecurityUpgrade   [connector.should_perform_security_upgrade()]
//! -- caller owns the socket here: TLS handshake (ironrdp_tls::upgrade_with_certificate_validation)
//! -- >>> TRUST HOOK RUNS HERE (cert captured, pin then chain, async user decision) <<<
//! mark_as_upgraded()  -> connector.mark_security_upgrade_as_done()
//! connect_finalize(): [Credssp] -> BasicSettingsExchange -> ... -> ClientInfo -> Connected
//! ```
//!
//! Nothing secret is written before the hook: `connect_begin` only sends the X.224 request
//! (which carries the user NAME as an `mstshash` cookie, see `Config.request_data`), the TLS
//! handshake carries no credentials, and CredSSP (NLA) or ClientInfo (TLS-only) start inside
//! `connect_finalize`, which is not called when the hook rejects.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use ironrdp_connector::{self as connector, ClientConnector, Credentials, DesktopSize, ServerName};
use ironrdp_pdu::gcc::KeyboardType;
use ironrdp_pdu::rdp::capability_sets::{client_codecs_capabilities, MajorPlatformType};
use ironrdp_pdu::rdp::client_info::PerformanceFlags;
use ironrdp_tls::CertificateValidation;
use ironrdp_tokio::{connect_begin, connect_finalize, mark_as_upgraded, TokioFramed};
use tokio::net::TcpStream;
use x509_cert::der::Encode as _;

use crate::trust::{self, Decision, Fingerprint, UserAnswer};

/// Which security protocols the client REQUESTS in the X.224 Connection Request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// `HYBRID | HYBRID_EX` only (`enable_credssp = true, enable_tls = false`).
    NlaOnly,
    /// `SSL` only (legacy graphical login). Used against xrdp which has no NLA.
    TlsOnly,
}

#[derive(Clone)]
pub struct TrustCfg {
    /// Pin stored for this host (checked first).
    pub stored_pin: Option<Fingerprint>,
    /// Answer of the simulated user prompt when pin is absent and chain is untrusted.
    pub on_unknown: UserAnswer,
}

impl TrustCfg {
    pub fn accept_unknown() -> Self {
        Self {
            stored_pin: None,
            on_unknown: UserAnswer::Accept,
        }
    }
}

pub struct ConnectOpts {
    /// Where the TCP socket connects (may be a relay).
    pub socket_addr: String,
    /// TLS SNI / certificate name / CredSSP SPN host. May differ from `socket_addr`.
    pub server_name: String,
    pub user: String,
    pub domain: Option<String>,
    pub password: String,
    pub profile: Profile,
    pub trust: TrustCfg,
    pub desktop: (u16, u16),
    /// Extra static/dynamic channels attached before `connect_begin`.
    pub channels: Channels,
    /// Send an empty user name in the X.224 cookie (no `mstshash`).
    pub suppress_cookie: bool,
    /// Bitmap codec switches for `client_codecs_capabilities` (e.g. `["remotefx:off"]`). Empty = RemoteFX on.
    pub codecs: &'static [&'static str],
    /// Composite the cursor into the framebuffer (true) or emit PointerBitmap events for the presenter (false).
    pub pointer_software_rendering: bool,
    /// Relay counters, snapshotted at the moment of the trust decision (evidence only).
    pub relay: Option<Arc<crate::relay::RelayStats>>,
}

#[derive(Default)]
pub struct Channels {
    pub drdynvc: Option<ironrdp_dvc::DrdynvcClient>,
    pub cliprdr: Option<ironrdp_cliprdr::Cliprdr<ironrdp_cliprdr::Client>>,
    pub gfx: bool,
}

#[derive(Debug, Default, Clone)]
pub struct HookRecord {
    pub fingerprint: Option<String>,
    pub chain_error: Option<String>,
    pub decision: String,
    pub tls_version: Option<String>,
    pub cipher: Option<String>,
    /// Hook entered / decided (monotonic ms since connect start), for timeline evidence.
    pub hook_ms: u128,
    pub c2s_at_decision: Option<u64>,
}

pub type SharedHook = Arc<Mutex<HookRecord>>;

#[derive(Debug)]
pub enum ConnectError {
    /// Server answered X.224 negotiation with a protocol the profile does not allow (or failure).
    Negotiation(String),
    /// The trust hook refused the certificate; no credential was sent.
    TrustRejected(String),
    Other(anyhow::Error),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Negotiation(m) => write!(f, "negotiation: {m}"),
            Self::TrustRejected(m) => write!(f, "trust rejected: {m}"),
            Self::Other(e) => write!(f, "{e:#}"),
        }
    }
}

pub type Tls = ironrdp_tls::TlsStream<TcpStream>;

pub struct Connected {
    pub framed: TokioFramed<Tls>,
    pub result: connector::ConnectionResult,
}

pub fn build_config(o: &ConnectOpts) -> connector::Config {
    let (enable_tls, enable_credssp) = match o.profile {
        Profile::NlaOnly => (false, true),
        Profile::TlsOnly => (true, false),
    };
    connector::Config {
        credentials: Credentials::UsernamePassword {
            username: if o.suppress_cookie {
                String::new()
            } else {
                o.user.clone()
            },
            password: o.password.clone(),
        },
        domain: o.domain.clone(),
        enable_tls,
        enable_credssp,
        enable_standard_rdp_security: false,
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_layout: 0,
        keyboard_functional_keys_count: 12,
        connection_type: ironrdp_pdu::gcc::ConnectionType::Lan,
        ime_file_name: String::new(),
        dig_product_id: String::new(),
        desktop_size: DesktopSize {
            width: o.desktop.0,
            height: o.desktop.1,
        },
        monitor_layout: None,
        bitmap: Some(connector::BitmapConfig {
            color_depth: 32,
            lossy_compression: true,
            codecs: client_codecs_capabilities(o.codecs).unwrap_or_default(),
        }),
        client_build: 0,
        client_name: "redesk-g2a".to_owned(),
        client_dir: "C:\\Windows\\System32\\mstscax.dll".to_owned(),
        platform: MajorPlatformType::WINDOWS,
        enable_server_pointer: true,
        request_data: None,
        autologon: true, // xrdp shows its own login greeter unless INFO_AUTOLOGON is set
        enable_audio_playback: false,
        enable_audio_capture: false,
        compression_type: None,
        pointer_software_rendering: o.pointer_software_rendering,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: o.channels.gfx,
        performance_flags: PerformanceFlags::default(),
        desktop_scale_factor: 0,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        hardware_id: None,
        license_cache: None,
        timezone_info: Default::default(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: ironrdp_pdu::rdp::capability_sets::RailSupportLevel::empty(),
    }
}

/// `connect_finalize` network client for CredSSP/Kerberos. Disabled: the spike never uses
/// the HTTP/KDC-proxy path (and must not pull `reqwest` into the must-have set).
pub struct NoNetwork;

impl ironrdp_tokio::NetworkClient for NoNetwork {
    async fn send(
        &mut self,
        _req: &connector::sspi::generator::NetworkRequest,
    ) -> connector::ConnectorResult<Vec<u8>> {
        Err(connector::general_err!(
            "network client disabled in G2a spike (no KDC proxy)"
        ))
    }
}

fn map_connector_err(e: connector::ConnectorError) -> ConnectError {
    use connector::ConnectorErrorKind as K;
    let msg = format!("{e:?}");
    match e.kind() {
        K::Negotiation(_) => ConnectError::Negotiation(msg),
        _ if msg.contains("server selected") => ConnectError::Negotiation(msg),
        _ => ConnectError::Other(anyhow!(msg)),
    }
}

/// Connect up to and including the trust decision and the full connection sequence.
pub async fn connect(o: ConnectOpts, hook: SharedHook) -> Result<Connected, ConnectError> {
    let t0 = std::time::Instant::now();
    let tcp = TcpStream::connect(&o.socket_addr)
        .await
        .with_context(|| format!("tcp connect {}", o.socket_addr))
        .map_err(ConnectError::Other)?;
    let client_addr = tcp
        .local_addr()
        .map_err(|e| ConnectError::Other(e.into()))?;
    let config = build_config(&o);
    let mut connector = ClientConnector::new(config, client_addr);
    if let Some(d) = o.channels.drdynvc {
        connector.attach_static_channel(d);
    }
    if let Some(c) = o.channels.cliprdr {
        connector.attach_static_channel(c);
    }

    let mut framed = TokioFramed::new(tcp);
    let should_upgrade = connect_begin(&mut framed, &mut connector)
        .await
        .map_err(map_connector_err)?;
    let tcp = framed.into_inner_no_leftover();

    // TLS handshake with permissive verification: it only CAPTURES the certificate. The
    // real decision is the hook below, which runs before any credential leaves the client.
    let (tls, cert) = ironrdp_tls::upgrade_with_certificate_validation(
        tcp,
        &o.server_name,
        CertificateValidation::DangerouslyAcceptInvalidCertificate,
    )
    .await
    .map_err(|e| ConnectError::Other(anyhow!("tls upgrade: {e}")))?;

    let der = cert
        .to_der()
        .map_err(|e| ConnectError::Other(anyhow!("cert der: {e}")))?;
    let fp = trust::fingerprint(&der);
    let chain: Vec<_> = tls
        .get_ref()
        .1
        .peer_certificates()
        .map(|c| c.iter().map(|d| d.clone().into_owned()).collect())
        .unwrap_or_default();
    let chain_res = trust::verify_chain(&chain, &o.server_name);
    let negotiated = ironrdp_tls::negotiated(&tls);

    // Let in-flight client writes (TLS Finished) drain so a relay counter snapshot taken by the
    // caller after this point is a clean "bytes sent before the decision" figure.
    tokio::time::sleep(Duration::from_millis(250)).await;

    let decision = trust::decide(o.trust.stored_pin.as_ref(), &fp, chain_res.is_ok());
    let verdict: Result<&'static str, String> = match decision {
        Decision::AcceptPinned => Ok("accept: pin match"),
        Decision::AcceptChain => Ok("accept: chain valid"),
        Decision::RejectPinMismatch => Err("pin mismatch (chain not consulted)".to_owned()),
        Decision::AskUser => match o.trust.on_unknown {
            UserAnswer::Accept => Ok("accept: user accepted unknown cert"),
            UserAnswer::Reject => Err("user rejected unknown cert".to_owned()),
        },
    };
    if let Ok(mut h) = hook.lock() {
        *h = HookRecord {
            fingerprint: Some(trust::hex(&fp)),
            chain_error: chain_res.err(),
            decision: match &verdict {
                Ok(s) => (*s).to_owned(),
                Err(s) => format!("reject: {s}"),
            },
            tls_version: negotiated.version,
            cipher: negotiated.cipher_suite,
            hook_ms: t0.elapsed().as_millis(),
            c2s_at_decision: o.relay.as_ref().map(|r| r.c2s_bytes()),
        };
    }
    if let Err(why) = verdict {
        // Dropping `tls` + `connector` closes the socket. connect_finalize is never called.
        return Err(ConnectError::TrustRejected(why));
    }

    let upgraded = mark_as_upgraded(should_upgrade, &mut connector);
    let spk = ironrdp_tls::extract_tls_server_public_key(&cert)
        .ok_or_else(|| ConnectError::Other(anyhow!("no server public key in certificate")))?
        .to_owned();
    let mut framed = TokioFramed::new(tls);
    let outcome = connect_finalize(
        upgraded,
        connector,
        &mut framed,
        &mut NoNetwork,
        ServerName::new(o.server_name.clone()),
        spk,
        None,
    )
    .await
    .map_err(map_connector_err)?;
    match outcome {
        connector::ConnectionOutcome::Connected(result) => Ok(Connected { framed, result }),
        connector::ConnectionOutcome::Redirected(_) => Err(ConnectError::Other(anyhow!(
            "server redirection not handled in spike"
        ))),
    }
}
