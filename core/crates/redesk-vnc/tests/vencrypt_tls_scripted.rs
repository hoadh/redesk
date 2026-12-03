//! VeNCrypt X509 over a real in-process TLS server (rustls + a throw-away rcgen CA) behind a
//! tokio duplex pipe: certificate capture, trust-before-credentials ordering, sub-auth variants.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, SanType};
use redesk_core::profile::VncAuthMode;
use redesk_core::session::{DisconnectCode, SessionError, Transport};
use redesk_core::trust::{ChainValidation, Fingerprint, VncSecurity};
use redesk_secrets::SecretString;
use redesk_vnc::VncError;
use redesk_vnc::error_map::ConnectError;
use redesk_vnc::handshake::{self, HandshakeEnv};
use redesk_vnc::limits::Limits;
use redesk_vnc::security::tls::TlsOptions;
use redesk_vnc::security::vnc_des;
use redesk_vnc::security::{Credentials, Policy, SecurityHost};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio_rustls::TlsAcceptor;

struct Pki {
    ca_der: CertificateDer<'static>,
    leaf_der: CertificateDer<'static>,
    leaf_key: Vec<u8>,
}

fn pki() -> Pki {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "redesk test ca");
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca_params, ca_key);

    let leaf_key = KeyPair::generate().unwrap();
    let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
    p.subject_alt_names = vec![SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST))];
    p.distinguished_name.push(DnType::CommonName, "127.0.0.1");
    let leaf = p.signed_by(&leaf_key, &issuer).unwrap();
    Pki {
        ca_der: ca.der().clone(),
        leaf_der: leaf.der().clone(),
        leaf_key: leaf_key.serialize_der(),
    }
}

fn acceptor(pki: &Pki) -> TlsAcceptor {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![pki.leaf_der.clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pki.leaf_key.clone())),
        )
        .unwrap();
    TlsAcceptor::from(Arc::new(cfg))
}

#[derive(Default)]
struct Host {
    calls: Mutex<Vec<String>>,
    cert: Mutex<Option<(Fingerprint, ChainValidation)>>,
    abort_cert: bool,
}

impl Host {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
    fn log(&self, s: &str) {
        self.calls.lock().unwrap().push(s.to_owned());
    }
}

#[async_trait]
impl SecurityHost for Host {
    fn server_name(&self) -> &str {
        "127.0.0.1"
    }
    async fn trust_security(&self, _l: VncSecurity) -> Result<(), SessionError> {
        self.log("trust_security");
        Ok(())
    }
    async fn trust_certificate(
        &self,
        leaf: &[u8],
        chain: ChainValidation,
        level: VncSecurity,
    ) -> Result<(), SessionError> {
        assert_eq!(level, VncSecurity::VeNCryptX509);
        self.log("trust_certificate");
        *self.cert.lock().unwrap() = Some((Fingerprint::of_der(leaf), chain));
        if self.abort_cert {
            return Err(SessionError::new(DisconnectCode::TrustRejected, "scripted"));
        }
        Ok(())
    }
    async fn credentials(&self) -> Result<Credentials, SessionError> {
        self.log("credentials");
        Ok(Credentials {
            username: "alice".into(),
            password: Some(SecretString::new("hunter2".into())),
        })
    }
    fn authenticating(&self) {
        self.log("authenticating");
    }
}

/// Plain-text VeNCrypt prologue up to the subtype selection, then TLS; returns the TLS stream
/// and the subtype the client chose.
async fn server_prologue(
    s: tokio::io::DuplexStream,
    pki: &Pki,
    offer: &[u32],
) -> std::io::Result<(
    tokio_rustls::server::TlsStream<tokio::io::DuplexStream>,
    u32,
)> {
    let mut s = s;
    s.write_all(b"RFB 003.008\n\x01\x13").await.unwrap();
    let mut v = [0u8; 13];
    s.read_exact(&mut v).await.unwrap();
    assert_eq!(v[12], 19, "client selects VeNCrypt");
    s.write_all(&[0, 2]).await.unwrap();
    let mut ver = [0u8; 2];
    s.read_exact(&mut ver).await.unwrap();
    assert_eq!(ver, [0, 2]);
    s.write_all(&[0, offer.len() as u8]).await.unwrap();
    for t in offer {
        s.write_all(&t.to_be_bytes()).await.unwrap();
    }
    let mut sub = [0u8; 4];
    s.read_exact(&mut sub).await.unwrap();
    s.write_all(&[1]).await.unwrap(); // subtype accepted
    let tls = acceptor(pki).accept(s).await?;
    Ok((tls, u32::from_be_bytes(sub)))
}

async fn client(
    host: &Host,
    auth: VncAuthMode,
    roots: Vec<CertificateDer<'static>>,
    stream: tokio::io::DuplexStream,
) -> Result<handshake::Handshake, ConnectError> {
    let policy = Policy {
        auth,
        allow_unencrypted: false,
        via_tunnel: false,
        has_username: true,
    };
    let limits = Limits::default();
    let tls = TlsOptions { extra_roots: roots };
    let stream: Box<dyn Transport> = Box::new(stream);
    let env = HandshakeEnv {
        policy: &policy,
        host,
        limits: &limits,
        tls: &tls,
    };
    handshake::run(stream, &env).await
}

#[tokio::test]
async fn x509_plain_checks_trust_before_sending_user_and_password() {
    let pki = pki();
    let (c, s) = duplex(64 * 1024);
    let server_pki = Pki {
        ca_der: pki.ca_der.clone(),
        leaf_der: pki.leaf_der.clone(),
        leaf_key: pki.leaf_key.clone(),
    };
    let server = tokio::spawn(async move {
        let (mut tls, sub) = server_prologue(s, &server_pki, &[260, 261, 262])
            .await
            .unwrap();
        assert_eq!(sub, 262, "X509Plain is the strongest");
        let mut head = [0u8; 8];
        tls.read_exact(&mut head).await.unwrap();
        let ulen = u32::from_be_bytes(head[..4].try_into().unwrap()) as usize;
        let plen = u32::from_be_bytes(head[4..].try_into().unwrap()) as usize;
        let mut body = vec![0u8; ulen + plen];
        tls.read_exact(&mut body).await.unwrap();
        assert_eq!(&body[..ulen], b"alice");
        assert_eq!(&body[ulen..], b"hunter2");
        tls.write_all(&[0, 0, 0, 0]).await.unwrap();
        tls.flush().await.unwrap();
        tls
    });
    let host = Host::default();
    let hs = client(&host, VncAuthMode::Password, vec![pki.ca_der.clone()], c)
        .await
        .expect("handshake");
    assert_eq!(hs.security, VncSecurity::VeNCryptX509);
    assert_eq!(
        host.calls(),
        ["trust_certificate", "credentials", "authenticating"]
    );
    let (fp, chain) = host.cert.lock().unwrap().clone().unwrap();
    assert_eq!(fp, Fingerprint::of_der(pki.leaf_der.as_ref()));
    assert_eq!(
        chain,
        ChainValidation::Valid,
        "private CA given as extra root"
    );
    server.await.unwrap();
}

#[tokio::test]
async fn unknown_ca_is_reported_as_invalid_chain_but_handshake_reaches_the_trust_hook() {
    let pki = pki();
    let (c, s) = duplex(64 * 1024);
    let server = tokio::spawn(async move {
        // The client aborts at the trust hook: the server sees the connection close.
        // The client may drop the pipe before the server finished its side of the handshake.
        if let Ok((mut tls, _)) = server_prologue(s, &pki, &[261]).await {
            let mut rest = Vec::new();
            let _ = tls.read_to_end(&mut rest).await;
            assert!(rest.is_empty(), "no credential may be sent");
        }
    });
    let host = Host {
        abort_cert: true,
        ..Host::default()
    };
    let err = client(&host, VncAuthMode::Password, vec![], c)
        .await
        .expect_err("aborted");
    let ConnectError::Session(e) = err else {
        panic!("expected the trust error");
    };
    assert_eq!(e.code(), DisconnectCode::TrustRejected);
    let (_, chain) = host.cert.lock().unwrap().clone().unwrap();
    assert!(matches!(chain, ChainValidation::Invalid(_)), "{chain:?}");
    assert_eq!(host.calls(), ["trust_certificate"]);
    server.await.unwrap();
}

#[tokio::test]
async fn x509_vnc_runs_vnc_auth_inside_tls() {
    let pki = pki();
    let (c, s) = duplex(64 * 1024);
    let challenge = [7u8; 16];
    let expect = vnc_des::response(b"hunter2", &challenge);
    let server = tokio::spawn(async move {
        let (mut tls, sub) = server_prologue(s, &pki, &[261]).await.unwrap();
        assert_eq!(sub, 261);
        tls.write_all(&challenge).await.unwrap();
        let mut resp = [0u8; 16];
        tls.read_exact(&mut resp).await.unwrap();
        assert_eq!(resp, expect);
        tls.write_all(&[0, 0, 0, 0]).await.unwrap();
        tls.flush().await.unwrap();
        tls
    });
    let host = Host::default();
    client(&host, VncAuthMode::Password, vec![], c)
        .await
        .expect("handshake");
    assert_eq!(
        host.calls(),
        ["trust_certificate", "credentials", "authenticating"]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn x509_none_for_a_none_profile_needs_no_credentials() {
    let pki = pki();
    let (c, s) = duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let (mut tls, sub) = server_prologue(s, &pki, &[260, 261]).await.unwrap();
        assert_eq!(sub, 260);
        tls.write_all(&[0, 0, 0, 0]).await.unwrap();
        tls.flush().await.unwrap();
        tls
    });
    let host = Host::default();
    client(&host, VncAuthMode::None, vec![], c)
        .await
        .expect("handshake");
    assert_eq!(host.calls(), ["trust_certificate"]);
    server.await.unwrap();
}

#[tokio::test]
async fn x509_failed_login_is_auth_failed_with_reason() {
    let pki = pki();
    let (c, s) = duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let (mut tls, _) = server_prologue(s, &pki, &[262]).await.unwrap();
        let mut sink = [0u8; 64];
        let _ = tls.read(&mut sink).await.unwrap();
        tls.write_all(&[0, 0, 0, 1, 0, 0, 0, 4]).await.unwrap();
        tls.write_all(b"nope").await.unwrap();
        tls.flush().await.unwrap();
        tls
    });
    let host = Host::default();
    let err = client(&host, VncAuthMode::Password, vec![], c)
        .await
        .expect_err("failed");
    assert!(
        matches!(err, ConnectError::Vnc(VncError::AuthFailed(ref r)) if r == "nope"),
        "{err:?}"
    );
    server.await.unwrap();
}
