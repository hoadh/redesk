//! Real Windows Credential Manager round-trips under a random per-test profile id.
#![cfg(windows)]

use redesk_secrets::{
    CredentialManagerStore, HostBinding, SecretError, SecretField, SecretKey, SecretStore,
    SecretString,
};
use windows::Win32::Security::Credentials::CRED_PERSIST_LOCAL_MACHINE;

/// Unique profile id; deletes everything under it on drop, even when the test panics.
struct Profile {
    id: String,
    store: CredentialManagerStore,
}

impl Profile {
    fn new() -> Self {
        Self {
            id: format!("it-{}", uuid::Uuid::new_v4()),
            store: CredentialManagerStore::new(),
        }
    }
    fn key(&self, field: SecretField, host: &str) -> SecretKey {
        SecretKey::new(&self.id, field, &HostBinding::new(host, 3389, "alice")).unwrap()
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = self.store.delete_profile(&self.id);
    }
}

fn secret(s: &str) -> SecretString {
    SecretString::from(s.to_owned())
}

#[test]
fn roundtrip_unicode_and_persist_is_local_machine() {
    let p = Profile::new();
    let k = p.key(SecretField::Password, "host-a");
    assert!(p.store.get(&k).unwrap().is_none());
    let pw = "p\u{e4}ss w\u{f6}rd \u{1F512}";
    p.store.set(&k, &secret(pw)).unwrap();
    assert_eq!(p.store.get(&k).unwrap().unwrap().expose(), pw);
    assert_eq!(
        p.store.persist_value(&k).unwrap(),
        Some(CRED_PERSIST_LOCAL_MACHINE.0)
    );
    p.store.set(&k, &secret("")).unwrap(); // overwrite, empty secret
    assert_eq!(p.store.get(&k).unwrap().unwrap().expose(), "");
    p.store.delete(&k).unwrap();
    p.store.delete(&k).unwrap(); // idempotent
    assert!(p.store.get(&k).unwrap().is_none());
}

#[test]
fn every_written_entry_is_local_machine() {
    let p = Profile::new();
    for (f, h) in [
        (SecretField::Password, "h1"),
        (SecretField::Passphrase, "h1"),
        (SecretField::Token, "h2"),
    ] {
        let k = p.key(f, h);
        p.store.set(&k, &secret("x")).unwrap();
        assert_eq!(
            p.store.persist_value(&k).unwrap(),
            Some(CRED_PERSIST_LOCAL_MACHINE.0)
        );
    }
    assert_eq!(p.store.list_for_profile(&p.id).unwrap().len(), 3);
}

#[test]
fn host_change_never_replays_and_deletes_stale_entry() {
    let p = Profile::new();
    let old = p.key(SecretField::Password, "old-host");
    p.store.save_bound(&old, &secret("old-pw")).unwrap();
    let new = p.key(SecretField::Password, "new-host");
    assert!(
        p.store.get(&new).unwrap().is_none(),
        "new endpoint must not see old secret"
    );
    p.store.save_bound(&new, &secret("new-pw")).unwrap();
    assert!(p.store.get(&old).unwrap().is_none(), "stale entry deleted");
    assert_eq!(p.store.get(&new).unwrap().unwrap().expose(), "new-pw");
    assert_eq!(p.store.list_for_profile(&p.id).unwrap(), vec![new]);
}

#[test]
fn delete_profile_cascades_and_spares_other_profiles() {
    let a = Profile::new();
    let b = Profile::new();
    a.store
        .set(&a.key(SecretField::Password, "h"), &secret("a"))
        .unwrap();
    a.store
        .set(&a.key(SecretField::Token, "h"), &secret("a"))
        .unwrap();
    b.store
        .set(&b.key(SecretField::Password, "h"), &secret("b"))
        .unwrap();
    a.store.delete_profile(&a.id).unwrap();
    assert!(a.store.list_for_profile(&a.id).unwrap().is_empty());
    assert_eq!(b.store.list_for_profile(&b.id).unwrap().len(), 1);
}

#[test]
fn oversized_secret_is_rejected_without_writing() {
    let p = Profile::new();
    let k = p.key(SecretField::Token, "h");
    let big = secret(&"x".repeat(1281));
    assert_eq!(p.store.set(&k, &big), Err(SecretError::TooLarge));
    assert!(p.store.get(&k).unwrap().is_none());
    p.store.set(&k, &secret(&"x".repeat(1280))).unwrap(); // exact limit fits
}

/// Regression for the flake: concurrent Credential Manager calls used to lose or hide writes
/// (`set` returned Ok, the next read/enumerate found nothing). The store now serializes them.
#[test]
fn concurrent_writers_never_lose_or_hide_entries() {
    let workers: Vec<_> = (0..4)
        .map(|t| {
            std::thread::spawn(move || {
                let p = Profile::new();
                for i in 0..6 {
                    let k = p.key(SecretField::Password, &format!("host-{t}-{i}"));
                    p.store.set(&k, &secret("x")).unwrap();
                    assert!(
                        p.store.get(&k).unwrap().is_some(),
                        "write not visible to get"
                    );
                    assert_eq!(
                        p.store.list_for_profile(&p.id).unwrap().len(),
                        1,
                        "write not visible to enumerate"
                    );
                    p.store.save_bound(&k, &secret("y")).unwrap();
                    p.store.delete(&k).unwrap();
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
}

#[test]
fn concurrent_save_bound_of_one_profile_keeps_exactly_one_entry() {
    let p = std::sync::Arc::new(Profile::new());
    let workers: Vec<_> = (0..4)
        .map(|t| {
            let p = std::sync::Arc::clone(&p);
            std::thread::spawn(move || {
                for i in 0..5 {
                    let k = p.key(SecretField::Password, &format!("host-{t}-{i}"));
                    p.store.save_bound(&k, &secret("pw")).unwrap();
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    assert_eq!(p.store.list_for_profile(&p.id).unwrap().len(), 1);
}
