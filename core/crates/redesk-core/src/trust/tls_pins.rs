//! `trusted-certs.toml`: pins, first-connect confirmations and strongest-security memory.
//!
//! One file for every protocol, keyed by `protocol://host:port`. Additive schema: unknown keys
//! (file level and per endpoint) round-trip through `extra`, so an older build never drops data
//! written by a newer one. The file holds public data only (fingerprints, labels), no secrets.
//!
//! Each endpoint has at most one active pin. Servers behind a load balancer with different
//! certificates need one pin per member; that is not supported yet (they would show `Changed`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use super::fingerprint::{Fingerprint, TrustEndpoint};
use super::security_memory::SecurityLevel;
use super::trust_decision::{ReplaceToken, StoreUpdate, TokenKind};
use crate::atomic_file::{load_or_default, write_toml};
use crate::error::{RedeskError, Result};
use crate::profile::model::unix_now;

pub const TRUST_SCHEMA_VERSION: u32 = 1;
const SCHEMA_ORIGIN: &str = "redesk-win";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinEntry {
    pub fingerprint: Fingerprint,
    /// Unix seconds when this fingerprint was first pinned.
    pub first_seen: i64,
    /// Unix seconds when the user confirmed it (pin or replace).
    pub confirmed: i64,
    #[serde(flatten)]
    pub extra: toml::Table,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EndpointRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<PinEntry>,
    /// Unix seconds of the one-time first-connect confirmation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_connect_confirmed: Option<i64>,
    /// Strongest security ever negotiated with this endpoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strongest: Option<SecurityLevel>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct TrustFile {
    schema_version: u32,
    schema_origin: String,
    endpoints: BTreeMap<String, EndpointRecord>,
    #[serde(flatten)]
    extra: toml::Table,
}

impl Default for TrustFile {
    fn default() -> Self {
        Self {
            schema_version: TRUST_SCHEMA_VERSION,
            schema_origin: SCHEMA_ORIGIN.to_owned(),
            endpoints: BTreeMap::new(),
            extra: toml::Table::new(),
        }
    }
}

/// Thread-safe, write-through trust store. Every mutation is atomic on disk and rolled back in
/// memory when the write fails.
#[derive(Debug)]
pub struct TrustStore {
    path: PathBuf,
    /// In-memory copy. Held only for a clone or an assignment, never across disk I/O, so
    /// `lookup` is never blocked by an fsync or a retry sleep.
    state: Mutex<TrustFile>,
    /// Serializes mutations (snapshot, apply, write, publish) without blocking readers.
    writer: Mutex<()>,
}

impl TrustStore {
    /// Loads the file. A missing file is an empty store. A corrupt file is moved aside and the
    /// store starts empty (fail safe: every host asks again); the warning is returned.
    pub fn load(path: impl Into<PathBuf>) -> Result<(Self, Option<RedeskError>)> {
        let path = path.into();
        let (file, warning) = load_or_default::<TrustFile>(&path)?;
        let store = Self {
            path,
            state: Mutex::new(file),
            writer: Mutex::new(()),
        };
        Ok((store, warning))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn guard(&self) -> MutexGuard<'_, TrustFile> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Input for `decide`: the stored record of `endpoint`, if any.
    pub fn lookup(&self, endpoint: &TrustEndpoint) -> Option<EndpointRecord> {
        self.guard().endpoints.get(&endpoint.key()).cloned()
    }

    pub fn len(&self) -> usize {
        self.guard().endpoints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn mutate<R>(&self, f: impl FnOnce(&mut TrustFile) -> Result<R>) -> Result<R> {
        let _writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let current = self.guard().clone();
        let mut next = current.clone();
        let out = f(&mut next)?;
        if next != current {
            // Disk first, outside the state lock; memory only changes when the write succeeded.
            write_toml(&self.path, &next)?;
            *self.guard() = next;
        }
        Ok(out)
    }

    /// Pins `fingerprint` for a host without a pin (idempotent for the same fingerprint).
    /// A different existing pin is `Conflict`: use the two-step [`Self::replace_pin`].
    pub fn record_pin(&self, endpoint: &TrustEndpoint, fingerprint: Fingerprint) -> Result<()> {
        self.mutate(|file| {
            let rec = file.endpoints.entry(endpoint.key()).or_default();
            match &rec.pin {
                Some(p) if p.fingerprint == fingerprint => return Ok(()),
                Some(_) => {
                    return Err(RedeskError::Conflict {
                        detail: format!("{endpoint} already pinned; replace requires a token"),
                    });
                }
                None => {}
            }
            let now = unix_now();
            rec.pin = Some(new_pin(fingerprint, now));
            rec.first_connect_confirmed.get_or_insert(now);
            Ok(())
        })
    }

    /// Replaces a pin with the fingerprint from a `Changed` decision's token. The stored pin
    /// must still equal the token's `old` value (stale tokens are `Conflict`).
    pub fn replace_pin(&self, token: &ReplaceToken) -> Result<()> {
        let TokenKind::Pin { old, new } = &token.kind else {
            return Err(RedeskError::invalid("token", "not a pin replacement token"));
        };
        self.mutate(|file| {
            let current = file
                .endpoints
                .get_mut(&token.endpoint.key())
                .and_then(|r| r.pin.as_mut())
                .ok_or_else(|| RedeskError::not_found(format!("pin for {}", token.endpoint)))?;
            if current.fingerprint != *old {
                return Err(RedeskError::Conflict {
                    detail: "pin changed since the decision was made".into(),
                });
            }
            *current = new_pin(*new, unix_now());
            Ok(())
        })
    }

    /// Lowers the strongest-security memory to the negotiated level of a `Downgrade` token.
    pub fn accept_downgrade(&self, token: &ReplaceToken) -> Result<()> {
        let TokenKind::Security { stored, negotiated } = &token.kind else {
            return Err(RedeskError::invalid("token", "not a downgrade token"));
        };
        self.mutate(|file| {
            let current = file
                .endpoints
                .get_mut(&token.endpoint.key())
                .and_then(|r| r.strongest.as_mut())
                .ok_or_else(|| {
                    RedeskError::not_found(format!("security for {}", token.endpoint))
                })?;
            if current != stored {
                return Err(RedeskError::Conflict {
                    detail: "security memory changed since the decision was made".into(),
                });
            }
            *current = negotiated.clone();
            Ok(())
        })
    }

    /// Records the one-time first-connect confirmation (no pin).
    pub fn confirm_first_connect(&self, endpoint: &TrustEndpoint) -> Result<()> {
        self.mutate(|file| {
            let rec = file.endpoints.entry(endpoint.key()).or_default();
            rec.first_connect_confirmed.get_or_insert_with(unix_now);
            Ok(())
        })
    }

    /// Raises the strongest-security memory; weaker or equal levels are ignored. Call after a
    /// successful authentication. Returns whether the memory changed.
    pub fn record_security(&self, endpoint: &TrustEndpoint, level: &SecurityLevel) -> Result<bool> {
        if level.protocol != endpoint.protocol {
            return Err(RedeskError::invalid("level", "protocol mismatch"));
        }
        self.mutate(|file| {
            let rec = file.endpoints.entry(endpoint.key()).or_default();
            let raise = rec.strongest.as_ref().is_none_or(|s| level.rank > s.rank);
            if raise {
                rec.strongest = Some(level.clone());
            }
            Ok(raise)
        })
    }

    /// Removes everything known about `endpoint` (pin, confirmation, security memory).
    pub fn forget(&self, endpoint: &TrustEndpoint) -> Result<bool> {
        self.mutate(|file| Ok(file.endpoints.remove(&endpoint.key()).is_some()))
    }

    /// Applies the result of `resolve`.
    pub fn apply(&self, update: &StoreUpdate) -> Result<()> {
        match update {
            StoreUpdate::None => Ok(()),
            StoreUpdate::ConfirmFirstConnect { endpoint } => self.confirm_first_connect(endpoint),
            StoreUpdate::Pin {
                endpoint,
                fingerprint,
            } => self.record_pin(endpoint, *fingerprint),
            StoreUpdate::ReplacePin(token) => self.replace_pin(token),
            StoreUpdate::AcceptDowngrade(token) => self.accept_downgrade(token),
        }
    }
}

fn new_pin(fingerprint: Fingerprint, now: i64) -> PinEntry {
    PinEntry {
        fingerprint,
        first_seen: now,
        confirmed: now,
        extra: toml::Table::new(),
    }
}
