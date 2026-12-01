//! Windows Credential Manager store (own thin wrapper over `Cred*W`, no `keyring` crate).
//!
//! * Type `CRED_TYPE_GENERIC`, persistence fixed to `CRED_PERSIST_LOCAL_MACHINE`:
//!   secrets never roam with the user profile (ADR 0004).
//! * Blob = UTF-16LE text without terminator (what Windows' own credential UI expects).
//!   Limit: 2560 bytes (1280 UTF-16 units); larger secrets are rejected with `TooLarge`.
//! * `UserName` is the non-secret constant `redesk`; `TargetName` = `SecretKey::target_name()`.
//! * Temporary plaintext buffers are zeroized, including the OS-allocated read buffers
//!   (blob bytes are wiped before `CredFree`). Buffers are pre-sized so growth never leaves
//!   freed plaintext copies behind.
//! * Every Win32 credential call in this process runs under one lock (`VAULT_LOCK`):
//!   concurrent `CredWriteW`/`CredDeleteW` calls were observed to lose or hide writes
//!   (`set` returned `Ok`, a following `CredReadW`/`CredEnumerateW` found nothing, sometimes
//!   permanently), so the store serializes them. Cross-process races are out of scope (the app
//!   is single-instance).
#![allow(unsafe_code)] // Win32 FFI; every unsafe block carries a SAFETY comment

use crate::{SecretError, SecretKey, SecretStore, SecretString};
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW,
    CredFree, CredReadW, CredWriteW,
};
use windows::core::{PCWSTR, PWSTR};
use zeroize::{Zeroize, Zeroizing};

/// Non-secret `UserName` stored with every entry.
const USER_NAME: &str = "redesk";
/// Credential Manager blob limit (`CRED_MAX_CREDENTIAL_BLOB_SIZE` = 5 * 512).
const MAX_BLOB_BYTES: usize = 2560;

/// Serializes every credential call of the process (see module docs).
static VAULT_LOCK: Mutex<()> = Mutex::new(());

fn vault_lock() -> MutexGuard<'static, ()> {
    // The guarded section holds no state, so a poisoned lock is still safe to use.
    VAULT_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Credential Manager backed [`SecretStore`] (`CRED_PERSIST_LOCAL_MACHINE`).
#[derive(Debug, Default, Clone, Copy)]
pub struct CredentialManagerStore;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn backend(op: &'static str, e: &windows::core::Error) -> SecretError {
    SecretError::Backend {
        op,
        code: e.code().0 as u32,
    }
}

fn is_not_found(e: &windows::core::Error) -> bool {
    e.code() == ERROR_NOT_FOUND.to_hresult()
}

/// Wipes the blob of an OS-allocated credential in place.
///
/// # Safety
/// `c` must point to a live `CREDENTIALW` whose blob (if any) is writable for its size.
unsafe fn wipe_blob(c: *mut CREDENTIALW) {
    // SAFETY: caller guarantees `c` is live; the blob lives in the same OS allocation.
    unsafe {
        let blob = (*c).CredentialBlob;
        if !blob.is_null() {
            ptr::write_bytes(blob, 0, (*c).CredentialBlobSize as usize);
        }
    }
}

/// Owns one credential returned by `CredReadW`; wipes the blob then `CredFree`s it.
struct ReadGuard(*mut CREDENTIALW);

impl Drop for ReadGuard {
    fn drop(&mut self) {
        // SAFETY: pointer came from a successful CredReadW and is freed exactly once here.
        unsafe {
            wipe_blob(self.0);
            CredFree(self.0.cast::<c_void>());
        }
    }
}

impl CredentialManagerStore {
    /// New store handle (stateless).
    pub fn new() -> Self {
        Self
    }

    /// Reads the credential, `None` if absent. Caller holds the vault lock.
    fn read(key: &SecretKey) -> Result<Option<ReadGuard>, SecretError> {
        let target = wide(&key.target_name());
        let mut out: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is NUL-terminated and outlives the call; `out` is a valid out-pointer.
        let r = unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut out) };
        match r {
            Ok(()) => Ok(Some(ReadGuard(out))),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(backend("CredReadW", &e)),
        }
    }

    /// Raw `CREDENTIALW.Persist` of the stored entry (`None` if absent). Lets tests and
    /// diagnostics assert the entry is `CRED_PERSIST_LOCAL_MACHINE` (value 2).
    pub fn persist_value(&self, key: &SecretKey) -> Result<Option<u32>, SecretError> {
        let _vault = vault_lock();
        // SAFETY: guard holds a live credential returned by CredReadW.
        Ok(Self::read(key)?.map(|g| unsafe { (*g.0).Persist.0 }))
    }

    fn read_secret(key: &SecretKey) -> Result<Option<SecretString>, SecretError> {
        let Some(g) = Self::read(key)? else {
            return Ok(None);
        };
        // SAFETY: guard holds a live credential; blob pointer/size are valid for reads
        // for the lifetime of `g`.
        let bytes: &[u8] = unsafe {
            let (p, n) = ((*g.0).CredentialBlob, (*g.0).CredentialBlobSize as usize);
            if p.is_null() || n == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(p, n)
            }
        };
        if !bytes.len().is_multiple_of(2) {
            return Err(SecretError::Corrupt);
        }
        let mut units: Zeroizing<Vec<u16>> = Zeroizing::new(Vec::with_capacity(bytes.len() / 2));
        units.extend(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes(*b)),
        );
        // Worst case 3 UTF-8 bytes per UTF-16 unit, so the String never reallocates (a
        // reallocation would leave a freed plaintext copy behind).
        let mut text = String::with_capacity(units.len() * 3);
        for c in char::decode_utf16(units.iter().copied()) {
            match c {
                Ok(c) => text.push(c),
                Err(_) => {
                    text.zeroize();
                    return Err(SecretError::Corrupt);
                }
            }
        }
        Ok(Some(SecretString::from(text)))
    }

    fn write_secret(key: &SecretKey, secret: &SecretString) -> Result<(), SecretError> {
        let text = secret.expose();
        let mut units: Zeroizing<Vec<u16>> =
            Zeroizing::new(Vec::with_capacity(text.encode_utf16().count()));
        units.extend(text.encode_utf16());
        let size = units.len() * 2;
        if size > MAX_BLOB_BYTES {
            return Err(SecretError::TooLarge);
        }
        let mut target = wide(&key.target_name());
        let mut user = wide(USER_NAME);
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            CredentialBlobSize: size as u32,
            CredentialBlob: units.as_mut_ptr().cast::<u8>(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: all pointers in `cred` reference buffers that outlive the call; strings are
        // NUL-terminated; blob size matches the buffer; CredWriteW copies the data.
        unsafe { CredWriteW(&cred, 0) }.map_err(|e| backend("CredWriteW", &e))
    }

    fn remove(key: &SecretKey) -> Result<(), SecretError> {
        let target = wide(&key.target_name());
        // SAFETY: `target` is NUL-terminated and outlives the call.
        match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(()),
            Err(e) if is_not_found(&e) => Ok(()),
            Err(e) => Err(backend("CredDeleteW", &e)),
        }
    }

    fn enumerate(profile_id: &str) -> Result<Vec<SecretKey>, SecretError> {
        let filter = wide(&format!("{}*", SecretKey::profile_prefix(profile_id)?));
        let mut count = 0u32;
        let mut list: *mut *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `filter` is NUL-terminated; `count` and `list` are valid out-pointers.
        let r = unsafe { CredEnumerateW(PCWSTR(filter.as_ptr()), None, &mut count, &mut list) };
        match r {
            Ok(()) => {}
            Err(e) if is_not_found(&e) => return Ok(Vec::new()),
            Err(e) => return Err(backend("CredEnumerateW", &e)),
        }
        let mut keys = Vec::with_capacity(count as usize);
        // SAFETY: on success `list` points to `count` valid credential pointers, all within
        // one OS buffer that stays alive until CredFree below.
        unsafe {
            for &c in std::slice::from_raw_parts(list, count as usize) {
                if (*c).Type == CRED_TYPE_GENERIC
                    && let Ok(name) = (*c).TargetName.to_string()
                    && let Ok(k) = SecretKey::parse_target_name(&name)
                {
                    keys.push(k);
                }
                wipe_blob(c);
            }
            CredFree(list.cast::<c_void>());
        }
        keys.sort_by_key(SecretKey::target_name);
        Ok(keys)
    }
}

impl SecretStore for CredentialManagerStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretError> {
        let _vault = vault_lock();
        Self::read_secret(key)
    }

    fn set(&self, key: &SecretKey, secret: &SecretString) -> Result<(), SecretError> {
        let _vault = vault_lock();
        Self::write_secret(key, secret)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        let _vault = vault_lock();
        Self::remove(key)
    }

    fn list_for_profile(&self, profile_id: &str) -> Result<Vec<SecretKey>, SecretError> {
        let _vault = vault_lock();
        Self::enumerate(profile_id)
    }

    /// One critical section for the cascade, so no concurrent `save_bound` can interleave.
    fn delete_profile(&self, profile_id: &str) -> Result<(), SecretError> {
        let _vault = vault_lock();
        for key in Self::enumerate(profile_id)? {
            Self::remove(&key)?;
        }
        Ok(())
    }

    /// Write, list and stale cleanup under one lock: two concurrent saves of the same profile
    /// and field cannot delete each other's fresh entry.
    fn save_bound(&self, key: &SecretKey, secret: &SecretString) -> Result<(), SecretError> {
        let _vault = vault_lock();
        Self::write_secret(key, secret)?;
        let cleanup = || -> Result<(), SecretError> {
            for other in Self::enumerate(key.profile_id())? {
                if other.field() == key.field() && other.binding() != key.binding() {
                    Self::remove(&other)?;
                }
            }
            Ok(())
        };
        cleanup().map_err(|_| SecretError::StaleCleanupFailed)
    }
}
