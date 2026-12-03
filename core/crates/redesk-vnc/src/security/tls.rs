//! TLS upgrade for VeNCrypt X509 subtypes (rustls with the aws-lc-rs provider only, ADR 0005).
//!
//! The server certificate is judged by the core trust store, not by rustls alone. The
//! [`CaptureVerifier`] runs inside the TLS poll, so it must be cheap and must not block: it only
//! records the end-entity certificate, the intermediates, the OCSP bytes and the time, and lets
//! the handshake finish. The chain validation (platform verifier: on Windows CryptoAPI, which can
//! fetch CRL / AIA over the network) runs afterwards on the blocking pool, before the connector
//! calls `TrustHook::check`, which in turn runs before any credential is sent. Handshake
//! signatures are still verified inline for real (the server must hold the key of the
//! certificate it presented).
//!
//! Anonymous-DH TLS (VeNCrypt TLSNone/TLSVnc/TLSPlain) is not available: rustls has no anon
//! cipher suites.

use std::sync::{Arc, Mutex, PoisonError};

use redesk_core::trust::ChainValidation;
use rustls::DigitallySignedStruct;
use rustls::SignatureScheme;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::TlsConnector;

use crate::error::{Result, VncError};
use crate::stream::Stream;

/// What the verifier saw.
#[derive(Debug, Clone)]
pub struct Captured {
    pub leaf_der: Vec<u8>,
    pub chain: ChainValidation,
}

/// Extra trust anchors on top of the platform roots (tests use a private CA; the product passes
/// none).
#[derive(Debug, Clone, Default)]
pub struct TlsOptions {
    pub extra_roots: Vec<CertificateDer<'static>>,
}

/// Raw material for the deferred chain validation.
#[derive(Debug)]
struct Presented {
    end_entity: CertificateDer<'static>,
    intermediates: Vec<CertificateDer<'static>>,
    ocsp: Vec<u8>,
    now: UnixTime,
}

#[derive(Debug)]
struct CaptureVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    presented: Mutex<Option<Presented>>,
}

impl ServerCertVerifier for CaptureVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        *self
            .presented
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Presented {
            end_entity: end_entity.clone().into_owned(),
            intermediates: intermediates
                .iter()
                .map(|c| c.clone().into_owned())
                .collect(),
            ocsp: ocsp_response.to_vec(),
            now,
        });
        // Validated afterwards, off the runtime worker; the trust hook decides.
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// Runs the TLS handshake over `stream` and returns the encrypted stream plus what the server
/// presented. `server_name` is the profile host (DNS name or IP literal). The caller bounds the
/// network wait (`within`).
pub async fn upgrade(
    stream: Stream,
    server_name: &str,
    options: &TlsOptions,
) -> Result<(Stream, Captured)> {
    let provider: Arc<CryptoProvider> = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let inner: Arc<dyn ServerCertVerifier> = Arc::new(
        rustls_platform_verifier::Verifier::new_with_extra_roots(
            options.extra_roots.iter().cloned(),
            Arc::clone(&provider),
        )
        .map_err(|e| VncError::unsupported(format!("platform certificate verifier: {e}")))?,
    );
    let verifier = Arc::new(CaptureVerifier {
        inner: Arc::clone(&inner),
        presented: Mutex::new(None),
    });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| VncError::unsupported(format!("tls versions: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::clone(&verifier) as Arc<dyn ServerCertVerifier>)
        .with_no_client_auth();
    let name = ServerName::try_from(server_name.to_owned())
        .map_err(|e| VncError::protocol(format!("invalid TLS server name: {e}")))?;
    let tls = TlsConnector::from(Arc::new(config))
        .connect(name.clone(), stream)
        .await
        .map_err(|e| match e.kind() {
            // rustls protocol failures surface as InvalidData; network trouble keeps its kind.
            std::io::ErrorKind::InvalidData => VncError::protocol(format!("tls handshake: {e}")),
            _ => VncError::Io(e),
        })?;
    let presented = verifier
        .presented
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or_else(|| VncError::protocol("tls finished without a server certificate"))?;
    let leaf_der = presented.end_entity.as_ref().to_vec();
    let chain = tokio::task::spawn_blocking(move || {
        match inner.verify_server_cert(
            &presented.end_entity,
            &presented.intermediates,
            &name,
            &presented.ocsp,
            presented.now,
        ) {
            Ok(_) => ChainValidation::Valid,
            Err(e) => ChainValidation::Invalid(e.to_string()),
        }
    })
    .await
    .map_err(|e| VncError::protocol(format!("certificate validation task: {e}")))?;
    Ok((Box::new(tls), Captured { leaf_der, chain }))
}
