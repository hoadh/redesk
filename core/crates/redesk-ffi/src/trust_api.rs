//! Inspecting and forgetting what the user trusted. Pinning and replacing happen through trust
//! prompts (`PromptApi::respond`); this API only reads and forgets. Both calls are `async`
//! because the store writes through to disk.

use std::sync::Arc;

use crate::blocking::run_blocking;
use crate::common_types::{FfiFingerprint, FfiSecurityLevel, FfiTrustEndpoint};
use crate::composition_root::CoreShared;
use crate::errors::CoreError;

/// What is stored for one endpoint. Timestamps are Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiTrustRecord {
    pub endpoint: FfiTrustEndpoint,
    pub pinned_fingerprint: Option<FfiFingerprint>,
    pub pinned_first_seen: Option<i64>,
    pub pin_confirmed: Option<i64>,
    pub first_connect_confirmed: Option<i64>,
    /// Strongest security ever negotiated; weaker later negotiations are blocked.
    pub strongest_security: Option<FfiSecurityLevel>,
}

/// Trust store access.
#[derive(Debug, uniffi::Object)]
pub struct TrustApi {
    shared: Arc<CoreShared>,
}

impl TrustApi {
    pub(crate) fn new(shared: Arc<CoreShared>) -> Arc<Self> {
        Arc::new(Self { shared })
    }
}

#[uniffi::export]
impl TrustApi {
    /// `None` when nothing is stored for the endpoint.
    pub async fn lookup(
        &self,
        endpoint: FfiTrustEndpoint,
    ) -> Result<Option<FfiTrustRecord>, CoreError> {
        let endpoint = endpoint.to_domain()?;
        let trust = Arc::clone(&self.shared.trust);
        run_blocking(move || {
            Ok(trust.lookup(&endpoint).map(|r| FfiTrustRecord {
                endpoint: (&endpoint).into(),
                pinned_fingerprint: r.pin.as_ref().map(|p| (&p.fingerprint).into()),
                pinned_first_seen: r.pin.as_ref().map(|p| p.first_seen),
                pin_confirmed: r.pin.as_ref().map(|p| p.confirmed),
                first_connect_confirmed: r.first_connect_confirmed,
                strongest_security: r.strongest.as_ref().map(Into::into),
            }))
        })
        .await
    }

    /// Removes the pin, first-connect confirmation and security memory of the endpoint, so the
    /// next connection asks again. Returns whether anything was stored.
    pub async fn forget(&self, endpoint: FfiTrustEndpoint) -> Result<bool, CoreError> {
        let endpoint = endpoint.to_domain()?;
        let trust = Arc::clone(&self.shared.trust);
        run_blocking(move || trust.forget(&endpoint)).await
    }
}
