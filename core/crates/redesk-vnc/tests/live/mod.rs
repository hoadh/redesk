//! Support for tests against the docker VNC servers (`tests/servers/vnc`): a real
//! `SessionManager` over TCP with the `VncConnector`, a frame sink that keeps the framebuffer,
//! and a raw protocol client for golden frames.
//!
//! Gating: tests are `#[ignore]`d and return early unless `REDESK_TEST_SERVERS=1`
//! (CI: `cargo test -- --include-ignored` with the variable set).
#![allow(dead_code)] // every test file uses a different subset

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use redesk_core::events::{Critical, EventBus, Sink, StateSnapshot};
use redesk_core::ids::SessionId;
use redesk_core::paths::AppPaths;
use redesk_core::profile::{Profile, ProfileStore, Protocol, VncAuthMode, VncSettings};
use redesk_core::prompt::{Prompt, PromptResponse};
use redesk_core::session::DisconnectReason;
use redesk_core::session::{
    Clipboard, DirectTransportFactory, FrameSink, FrameSinkFactory, FrameSource,
    ManualSystemEvents, PlatformServices, PointerUpdate, ProfileService, Rect, SessionError,
    SessionManager, SessionManagerConfig, SessionManagerDeps, SessionState, ViewHandle,
};
use redesk_core::trust::{ChainValidation, TrustStore, UserChoice, VncSecurity};
use redesk_secrets::{MemorySecretStore, SecretString};
use redesk_vnc::VncConnector;
use redesk_vnc::security::{Credentials, SecurityHost};
use rustls::pki_types::CertificateDer;
use tokio::sync::mpsc;

pub const HOST: &str = "127.0.0.1";
pub const PORT_NONE: u16 = 15900;
pub const PORT_VNCAUTH: u16 = 15901;
pub const PORT_TLSVNC: u16 = 15902;
pub const PORT_X509VNC: u16 = 15903;
pub const PORT_X509PLAIN: u16 = 15904;
pub const PORT_X509NONE: u16 = 15905;
pub const PORT_PLAIN: u16 = 15906;
pub const PORT_X11VNC: u16 = 15907;
/// `SECURITY: TLSVnc,VncAuth`: VeNCrypt with anonymous TLS only plus plain VNC auth.
pub const PORT_TLSVNC_VNCAUTH: u16 = 15908;
/// Test-only VNC password / PAM password of user `redesk` in the test image.
pub const PASSWORD: &str = "redesk-t";
pub const USER: &str = "redesk";

/// Serializes the tests of one test binary that read or change the desktop size of the shared
/// `PORT_NONE` server. Test threads run in parallel, so a resize in one test would otherwise
/// show up as a wrong initial size in another.
static SHARED_DESKTOP_GEOMETRY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn lock_shared_desktop_geometry() -> tokio::sync::MutexGuard<'static, ()> {
    SHARED_DESKTOP_GEOMETRY.lock().await
}

pub fn servers_enabled() -> bool {
    std::env::var("REDESK_TEST_SERVERS").is_ok_and(|v| v == "1")
}

/// `return` from the test when the docker servers are not available.
#[macro_export]
macro_rules! require_servers {
    () => {
        if !$crate::live::servers_enabled() {
            eprintln!("skipped: set REDESK_TEST_SERVERS=1 with tests/servers/vnc up");
            return;
        }
    };
}

pub fn test_ca() -> CertificateDer<'static> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/servers/vnc/pki/test-ca.pem");
    let pem = std::fs::read_to_string(&path).expect("read test CA");
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    CertificateDer::from(decode_base64(&b64))
}

fn decode_base64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|c| *c != b'=') {
        acc = (acc << 6) | u32::from(val(c));
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// Frame sink that keeps the latest framebuffer copy and counters.
#[derive(Default)]
pub struct Frames {
    inner: Mutex<FramesData>,
}

#[derive(Default)]
struct FramesData {
    sizes: Vec<(u32, u32)>,
    updates: usize,
    pointers: usize,
    last_pointer: Option<PointerUpdate>,
    fb: Option<(u32, u32, Vec<u8>)>,
}

impl Frames {
    fn data(&self) -> std::sync::MutexGuard<'_, FramesData> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn sizes(&self) -> Vec<(u32, u32)> {
        self.data().sizes.clone()
    }
    pub fn updates(&self) -> usize {
        self.data().updates
    }
    pub fn pointer_updates(&self) -> usize {
        self.data().pointers
    }
    pub fn last_pointer(&self) -> Option<PointerUpdate> {
        self.data().last_pointer.clone()
    }
    /// `(width, height, BGRA bytes)` of the latest frame.
    pub fn framebuffer(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.data().fb.clone()
    }
}

impl FrameSink for Frames {
    fn set_size(&self, w: u32, h: u32) {
        self.data().sizes.push((w, h));
    }
    fn update(&self, _rects: &[Rect], source: FrameSource<'_>) {
        let mut d = self.data();
        d.updates += 1;
        // `FrameSource` is non_exhaustive: new variants are ignored here.
        #[allow(irrefutable_let_patterns)]
        if let FrameSource::Bgra {
            width,
            height,
            data,
            ..
        } = source
        {
            d.fb = Some((width, height, data.to_vec()));
        }
    }
    fn pointer(&self, update: PointerUpdate) {
        let mut d = self.data();
        d.pointers += 1;
        d.last_pointer = Some(update);
    }
}

struct SingleSink(Arc<Frames>);
impl FrameSinkFactory for SingleSink {
    fn create(&self, _v: ViewHandle) -> redesk_core::Result<Arc<dyn FrameSink>> {
        Ok(self.0.clone())
    }
}

#[derive(Default)]
pub struct TextClip(Mutex<Option<String>>);
impl TextClip {
    pub fn set(&self, t: &str) {
        *self.0.lock().unwrap() = Some(t.to_owned());
    }
    pub fn get(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
}
impl Clipboard for TextClip {
    fn get_text(&self) -> Option<SecretString> {
        self.get().map(SecretString::new)
    }
    fn set_text(&self, text: SecretString) {
        *self.0.lock().unwrap() = Some(text.expose().clone());
    }
}

enum Event {
    State(SessionId, StateSnapshot),
    Critical(SessionId, Critical),
}

struct ChannelSink(mpsc::UnboundedSender<Event>);
impl Sink<StateSnapshot, Critical> for ChannelSink {
    fn deliver_state(&self, s: SessionId, st: StateSnapshot) {
        let _ = self.0.send(Event::State(s, st));
    }
    fn deliver_critical(&self, s: SessionId, c: Critical) {
        let _ = self.0.send(Event::Critical(s, c));
    }
}

/// How the test answers prompts.
#[derive(Clone)]
pub struct Answers {
    pub password: Option<String>,
    /// Answer to first-connect / unknown-certificate prompts.
    pub accept_trust: bool,
}

impl Answers {
    pub fn password(p: &str) -> Self {
        Self {
            password: Some(p.to_owned()),
            accept_trust: true,
        }
    }
    /// A prompt for credentials fails the test.
    pub fn none() -> Self {
        Self {
            password: None,
            accept_trust: true,
        }
    }
}

pub struct Lab {
    pub manager: SessionManager,
    pub trust: Arc<TrustStore>,
    pub frames: Arc<Frames>,
    pub clipboard: Arc<TextClip>,
    profiles: ProfileService,
    events: mpsc::UnboundedReceiver<Event>,
    /// Prompts seen, for assertions ("no credentials prompt").
    pub prompts_seen: Vec<String>,
    _dir: tempfile::TempDir,
    _bus: Arc<EventBus<StateSnapshot, Critical>>,
}

pub enum Outcome {
    Connected(StateSnapshot),
    Failed(DisconnectReason),
}

impl Lab {
    pub fn new(connector: VncConnector) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths::with_app_dirs(dir.path().join("roaming"), dir.path().join("local"));
        paths.ensure_dirs().expect("dirs");
        let profiles = Arc::new(
            ProfileStore::open(paths.profiles_dir())
                .expect("profiles")
                .0,
        );
        let trust = Arc::new(
            TrustStore::load(paths.trusted_certs_file())
                .expect("trust")
                .0,
        );
        let secrets = Arc::new(MemorySecretStore::new());
        let (tx, rx) = mpsc::unbounded_channel();
        let bus = Arc::new(EventBus::start(Arc::new(ChannelSink(tx))).expect("bus"));
        let frames = Arc::new(Frames::default());
        let clipboard = Arc::new(TextClip::default());
        let manager = SessionManager::new(
            SessionManagerDeps {
                profiles: Arc::clone(&profiles),
                secrets: secrets.clone(),
                trust: Arc::clone(&trust),
                transports: Arc::new(DirectTransportFactory::new(Duration::from_secs(5), None)),
                platform: PlatformServices {
                    frame_sinks: Arc::new(SingleSink(frames.clone())),
                    clipboard: clipboard.clone(),
                    system_events: Arc::new(ManualSystemEvents::new()),
                },
                bus: Arc::clone(&bus),
                runtime: tokio::runtime::Handle::current(),
            },
            SessionManagerConfig::default(),
        );
        manager.register_connector(Arc::new(connector));
        Self {
            manager,
            trust,
            frames,
            clipboard,
            profiles: ProfileService::new(profiles, secrets),
            events: rx,
            prompts_seen: Vec::new(),
            _dir: dir,
            _bus: bus,
        }
    }

    pub fn profile(
        &self,
        port: u16,
        auth: VncAuthMode,
        username: &str,
        tweak: impl FnOnce(&mut VncSettings),
    ) -> Profile {
        let mut p = Profile::new(format!("vnc {port}"), Protocol::Vnc, HOST);
        p.port = port;
        p.username = username.to_owned();
        let mut vnc = VncSettings {
            auth,
            ..VncSettings::default()
        };
        tweak(&mut vnc);
        p.vnc = Some(vnc);
        self.profiles.save(p).expect("save profile")
    }

    /// Opens a session and answers prompts until it is connected or ended.
    pub async fn open(&mut self, profile: &Profile, answers: &Answers) -> (SessionId, Outcome) {
        let id = self
            .manager
            .open(profile.id, self.frames.clone())
            .expect("open");
        let outcome = self.pump(id, answers).await;
        (id, outcome)
    }

    async fn pump(&mut self, id: SessionId, answers: &Answers) -> Outcome {
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(30), self.events.recv())
                .await
                .expect("timed out waiting for a session event")
                .expect("event channel closed");
            match ev {
                Event::State(s, snap) if s == id && snap.state == SessionState::Connected => {
                    return Outcome::Connected(snap);
                }
                Event::Critical(s, Critical::Disconnected(r)) if s == id => {
                    return Outcome::Failed(r);
                }
                Event::Critical(s, Critical::Cancelled) if s == id => {
                    panic!("session cancelled");
                }
                Event::Critical(s, Critical::PromptRaised(req)) if s == id => {
                    let (name, response) = match &req.prompt {
                        Prompt::Credentials(c) => {
                            let pw = answers
                                .password
                                .clone()
                                .expect("unexpected credentials prompt");
                            (
                                "credentials",
                                PromptResponse::Credentials {
                                    username: c.username.clone(),
                                    password: Some(SecretString::new(pw)),
                                    domain: None,
                                    save: false,
                                },
                            )
                        }
                        Prompt::ConfirmFirstConnect(_) | Prompt::Trust(_) => (
                            "trust",
                            PromptResponse::Trust(if answers.accept_trust {
                                UserChoice::Accept
                            } else {
                                UserChoice::Reject
                            }),
                        ),
                        _ => ("other", PromptResponse::Declined),
                    };
                    self.prompts_seen.push(name.to_owned());
                    self.manager
                        .prompts()
                        .respond(req.id, id, response)
                        .expect("respond");
                }
                _ => {}
            }
        }
    }

    /// Waits for the session's terminal event: `Some(reason)` for a disconnect, `None` when the
    /// session was closed by the user (cancelled).
    pub async fn finish(&mut self, id: SessionId) -> Option<DisconnectReason> {
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(15), self.events.recv())
                .await
                .expect("timed out waiting for the end")
                .expect("channel");
            match ev {
                Event::Critical(s, Critical::Disconnected(r)) if s == id => return Some(r),
                Event::Critical(s, Critical::Cancelled) if s == id => return None,
                _ => {}
            }
        }
    }

    pub async fn wait_frame(&self) {
        wait_until(
            || self.frames.updates() > 0,
            Duration::from_secs(10),
            "first frame",
        )
        .await;
    }
}

pub async fn wait_until(mut cond: impl FnMut() -> bool, limit: Duration, what: &str) {
    let start = std::time::Instant::now();
    while !cond() {
        assert!(start.elapsed() < limit, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

// ---- raw protocol client (golden frames) --------------------------------------------------

/// Security host for raw fetches: servers with security type None only.
pub struct NoSecurityHost;

#[async_trait]
impl SecurityHost for NoSecurityHost {
    fn server_name(&self) -> &str {
        HOST
    }
    async fn trust_security(&self, _l: VncSecurity) -> Result<(), SessionError> {
        Ok(())
    }
    async fn trust_certificate(
        &self,
        _d: &[u8],
        _c: ChainValidation,
        _l: VncSecurity,
    ) -> Result<(), SessionError> {
        panic!("no TLS expected")
    }
    async fn credentials(&self) -> Result<Credentials, SessionError> {
        panic!("no credentials expected")
    }
    fn authenticating(&self) {}
}

pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    /// BGRX, 4 bytes per pixel.
    pub bgrx: Vec<u8>,
}

/// Connects to a security-None server, asks for exactly `encodings` and returns the first full
/// frame the decoders produced.
pub async fn fetch_frame(port: u16, encodings: &[i32]) -> RawFrame {
    let tcp = tokio::net::TcpStream::connect((HOST, port))
        .await
        .expect("connect");
    tcp.set_nodelay(true).ok();
    drive_session(Box::new(tcp), encodings, None).await
}

/// Same over any stream, optionally for one region `(x, y, w, h)` only (small recordings).
/// Returns once the requested area was fully covered by updates.
pub async fn drive_session(
    stream: Box<dyn redesk_core::session::Transport>,
    encodings: &[i32],
    region: Option<(u16, u16, u16, u16)>,
) -> RawFrame {
    use redesk_vnc::client_messages::framebuffer_update_request;
    use redesk_vnc::encodings::Decoders;
    use redesk_vnc::framebuffer::Framebuffer;
    use redesk_vnc::handshake::{self, HandshakeEnv};
    use redesk_vnc::limits::Limits;
    use redesk_vnc::pixel_format::set_pixel_format_message;
    use redesk_vnc::quality_presets::set_encodings_message;
    use redesk_vnc::security::{Policy, tls::TlsOptions};
    use redesk_vnc::server_messages::{ServerMessage, read_message};

    let limits = Limits::default();
    let policy = Policy {
        auth: VncAuthMode::None,
        allow_unencrypted: false,
        via_tunnel: false,
        has_username: false,
    };
    let host = NoSecurityHost;
    let tls = TlsOptions::default();
    let env = HandshakeEnv {
        policy: &policy,
        host: &host,
        limits: &limits,
        tls: &tls,
    };
    let mut io = match handshake::run(stream, &env).await {
        Ok(h) => h.io,
        Err(e) => panic!("handshake: {e:?}"),
    };
    io.send(&[1]).await.unwrap();
    let w = u32::from(io.r.u16().await.unwrap());
    let h = u32::from(io.r.u16().await.unwrap());
    io.r.skip(16).await.unwrap();
    let name_len = io.r.u32().await.unwrap() as usize;
    io.r.skip(name_len).await.unwrap();
    let mut setup = set_pixel_format_message().to_vec();
    setup.extend_from_slice(&set_encodings_message(encodings));
    let (rx, ry, rw, rh) = region.unwrap_or((0, 0, w as u16, h as u16));
    setup.extend_from_slice(&framebuffer_update_request(false, rx, ry, rw, rh));
    io.send(&setup).await.unwrap();

    let mut fb = Framebuffer::new(w, h, &limits).unwrap();
    let mut decoders = Decoders::new(limits);
    let mut covered: u64 = 0;
    while covered < u64::from(rw) * u64::from(rh) {
        let msg = tokio::time::timeout(
            Duration::from_secs(20),
            read_message(&mut io.r, &mut decoders, &mut fb, &limits),
        )
        .await
        .expect("timed out reading the frame")
        .expect("decode");
        if let ServerMessage::Update(_) = msg {
            covered += fb
                .take_dirty()
                .iter()
                .map(|r| u64::from(r.width) * u64::from(r.height))
                .sum::<u64>();
        }
    }
    RawFrame {
        width: w,
        height: h,
        bgrx: fb.data().to_vec(),
    }
}

/// Copies server-to-client bytes of one connection into a buffer while forwarding everything
/// (the recorder of `recorded_streams.rs`). Returns the proxy port and the capture handle.
pub async fn recording_proxy(target: u16) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind((HOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        let server = tokio::net::TcpStream::connect((HOST, target))
            .await
            .unwrap();
        let (mut sr, mut sw) = server.into_split();
        let (mut cr, mut cw) = client.split();
        let mut captured = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        let up = async { tokio::io::copy(&mut cr, &mut sw).await.ok() };
        let down = async {
            loop {
                match sr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        captured.extend_from_slice(&buf[..n]);
                        if cw.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                }
            }
        };
        tokio::select! { _ = up => {}, () = down => {} }
        captured
    });
    (port, handle)
}
