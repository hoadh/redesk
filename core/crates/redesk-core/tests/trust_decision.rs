//! Trust decision table (full branch coverage), two-step resolution and the persisted store.

use std::sync::Arc;

use redesk_core::ErrorCode;
use redesk_core::profile::model::Protocol;
use redesk_core::trust::{
    ChainValidation as Chain, EndpointRecord, Fingerprint, PinEntry, RdpSecurity, Resolution,
    SecurityLevel, StoreUpdate, TrustDecision, TrustEndpoint, TrustInput, TrustStore, UserChoice,
    decide, resolve,
};

fn ep() -> TrustEndpoint {
    TrustEndpoint::new(Protocol::Rdp, "Server.Example.com", 3389)
}

fn fp(n: u8) -> Fingerprint {
    Fingerprint::of_der(&[n])
}

fn record(
    pin: Option<u8>,
    confirmed: bool,
    strongest: Option<RdpSecurity>,
) -> Option<EndpointRecord> {
    Some(EndpointRecord {
        pin: pin.map(|n| PinEntry {
            fingerprint: fp(n),
            first_seen: 1,
            confirmed: 1,
            extra: toml::Table::new(),
        }),
        first_connect_confirmed: confirmed.then_some(1),
        strongest: strongest.map(RdpSecurity::level),
        extra: toml::Table::new(),
    })
}

fn input(
    stored: Option<EndpointRecord>,
    presented: u8,
    chain: Chain,
    negotiated: RdpSecurity,
) -> TrustInput {
    TrustInput {
        endpoint: ep(),
        presented: fp(presented),
        chain,
        negotiated: negotiated.level(),
        stored,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Trusted,
    First,
    Unknown,
    Changed,
    Downgrade,
}

fn kind(d: &TrustDecision) -> Kind {
    match d {
        TrustDecision::Trusted => Kind::Trusted,
        TrustDecision::ConfirmFirstConnect { .. } => Kind::First,
        TrustDecision::Unknown { .. } => Kind::Unknown,
        TrustDecision::Changed { .. } => Kind::Changed,
        TrustDecision::Downgrade { .. } => Kind::Downgrade,
    }
}

#[test]
fn decision_table() {
    use RdpSecurity::{Hybrid, HybridEx, Standard};
    let invalid = || Chain::Invalid("self signed".into());
    // (name, input, expected)
    let rows = vec![
        // pin first
        (
            "pin match, chain valid",
            input(
                record(Some(1), true, Some(HybridEx)),
                1,
                Chain::Valid,
                HybridEx,
            ),
            Kind::Trusted,
        ),
        (
            "pin match, chain invalid",
            input(
                record(Some(1), true, Some(HybridEx)),
                1,
                invalid(),
                HybridEx,
            ),
            Kind::Trusted,
        ),
        (
            "pin match, not checked",
            input(record(Some(1), false, None), 1, Chain::NotChecked, Hybrid),
            Kind::Trusted,
        ),
        (
            "pin match, stronger than memory",
            input(
                record(Some(1), true, Some(Hybrid)),
                1,
                Chain::Valid,
                HybridEx,
            ),
            Kind::Trusted,
        ),
        (
            "pin differs, chain valid",
            input(
                record(Some(1), true, Some(HybridEx)),
                2,
                Chain::Valid,
                HybridEx,
            ),
            Kind::Changed,
        ),
        (
            "pin differs, chain invalid",
            input(record(Some(1), true, None), 2, invalid(), Hybrid),
            Kind::Changed,
        ),
        (
            "pin differs, not checked",
            input(record(Some(1), true, None), 2, Chain::NotChecked, Hybrid),
            Kind::Changed,
        ),
        (
            "pin differs AND downgrade: Changed wins",
            input(
                record(Some(1), true, Some(HybridEx)),
                2,
                Chain::Valid,
                Standard,
            ),
            Kind::Changed,
        ),
        (
            "pin match but downgrade",
            input(record(Some(1), true, Some(HybridEx)), 1, invalid(), Hybrid),
            Kind::Downgrade,
        ),
        // not pinned, chain
        (
            "never seen, chain valid",
            input(None, 1, Chain::Valid, Hybrid),
            Kind::First,
        ),
        (
            "empty record, chain valid",
            input(record(None, false, None), 1, Chain::Valid, Hybrid),
            Kind::First,
        ),
        (
            "never seen, chain invalid",
            input(None, 1, invalid(), Hybrid),
            Kind::Unknown,
        ),
        (
            "never seen, not checked",
            input(None, 1, Chain::NotChecked, Hybrid),
            Kind::Unknown,
        ),
        (
            "confirmed earlier but chain now invalid",
            input(record(None, true, Some(Hybrid)), 1, invalid(), Hybrid),
            Kind::Unknown,
        ),
        (
            "unconfirmed + downgrade: first-connect first",
            input(
                record(None, false, Some(HybridEx)),
                1,
                Chain::Valid,
                Standard,
            ),
            Kind::First,
        ),
        // confirmed, not pinned
        (
            "confirmed, chain valid",
            input(record(None, true, Some(Hybrid)), 9, Chain::Valid, Hybrid),
            Kind::Trusted,
        ),
        (
            "confirmed, no memory",
            input(record(None, true, None), 9, Chain::Valid, Standard),
            Kind::Trusted,
        ),
        (
            "confirmed, chain valid, downgrade",
            input(record(None, true, Some(HybridEx)), 9, Chain::Valid, Hybrid),
            Kind::Downgrade,
        ),
    ];
    for (name, inp, expected) in rows {
        let got = decide(&inp);
        assert_eq!(kind(&got), expected, "{name}: {got:?}");
        assert_eq!(got.blocks(), expected != Kind::Trusted, "{name}");
    }
}

#[test]
fn decision_carries_display_data() {
    let changed = decide(&input(
        record(Some(1), true, None),
        2,
        Chain::Valid,
        RdpSecurity::Hybrid,
    ));
    let TrustDecision::Changed {
        old, new, endpoint, ..
    } = changed
    else {
        panic!("expected Changed")
    };
    assert_eq!((old, new, endpoint), (fp(1), fp(2), ep()));

    let down = decide(&input(
        record(Some(1), true, Some(RdpSecurity::HybridEx)),
        1,
        Chain::Valid,
        RdpSecurity::Tls,
    ));
    let TrustDecision::Downgrade {
        stored, negotiated, ..
    } = down
    else {
        panic!("expected Downgrade")
    };
    assert_eq!(stored, RdpSecurity::HybridEx.level());
    assert_eq!(negotiated, RdpSecurity::Tls.level());

    let unknown = decide(&input(
        None,
        1,
        Chain::Invalid("expired".into()),
        RdpSecurity::Tls,
    ));
    assert!(matches!(
        unknown,
        TrustDecision::Unknown { chain: Chain::Invalid(ref r), fingerprint, .. } if r == "expired" && fingerprint == fp(1)
    ));
}

fn changed_decision() -> TrustDecision {
    decide(&input(
        record(Some(1), true, None),
        2,
        Chain::Valid,
        RdpSecurity::Hybrid,
    ))
}

fn downgrade_decision() -> TrustDecision {
    decide(&input(
        record(Some(1), true, Some(RdpSecurity::HybridEx)),
        1,
        Chain::Valid,
        RdpSecurity::Tls,
    ))
}

fn token_of(d: &TrustDecision) -> redesk_core::trust::ReplaceToken {
    match d {
        TrustDecision::Changed { token, .. } | TrustDecision::Downgrade { token, .. } => {
            token.clone()
        }
        other => panic!("no token on {other:?}"),
    }
}

#[test]
fn resolve_first_connect_and_unknown() {
    let first = decide(&input(None, 1, Chain::Valid, RdpSecurity::Hybrid));
    assert_eq!(
        resolve(&first, UserChoice::Accept).unwrap(),
        Resolution::Proceed(StoreUpdate::ConfirmFirstConnect { endpoint: ep() })
    );
    assert_eq!(
        resolve(&first, UserChoice::Reject).unwrap(),
        Resolution::Abort
    );

    let unknown = decide(&input(None, 1, Chain::NotChecked, RdpSecurity::Hybrid));
    assert_eq!(
        resolve(&unknown, UserChoice::Accept).unwrap(),
        Resolution::Proceed(StoreUpdate::Pin {
            endpoint: ep(),
            fingerprint: fp(1)
        })
    );
    assert_eq!(
        resolve(&unknown, UserChoice::Reject).unwrap(),
        Resolution::Abort
    );
    // nothing to replace
    let stray = token_of(&changed_decision());
    for d in [&first, &unknown] {
        assert!(resolve(d, UserChoice::Replace(stray.clone())).is_err());
    }
}

#[test]
fn resolve_blocking_decisions_need_explicit_replace() {
    for (d, make) in [
        (changed_decision(), StoreUpdate::ReplacePin as fn(_) -> _),
        (
            downgrade_decision(),
            StoreUpdate::AcceptDowngrade as fn(_) -> _,
        ),
    ] {
        // plain accept can never replace
        assert_eq!(
            resolve(&d, UserChoice::Accept).unwrap_err().code(),
            ErrorCode::InvalidInput
        );
        assert_eq!(resolve(&d, UserChoice::Reject).unwrap(), Resolution::Abort);
        let token = token_of(&d);
        assert_eq!(
            resolve(&d, UserChoice::Replace(token.clone())).unwrap(),
            Resolution::Proceed(make(token))
        );
    }
    // token from another decision is refused (cross-use between Changed and Downgrade)
    let wrong = token_of(&downgrade_decision());
    let err = resolve(&changed_decision(), UserChoice::Replace(wrong)).unwrap_err();
    assert_eq!(err.code(), ErrorCode::Conflict);
    // token for another endpoint is refused
    let other = TrustInput {
        endpoint: TrustEndpoint::new(Protocol::Rdp, "other.example.com", 3389),
        ..input(
            record(Some(1), true, None),
            2,
            Chain::Valid,
            RdpSecurity::Hybrid,
        )
    };
    let foreign = token_of(&decide(&other));
    assert!(resolve(&changed_decision(), UserChoice::Replace(foreign)).is_err());
}

#[test]
fn trusted_needs_no_choice() {
    for c in [UserChoice::Accept, UserChoice::Reject] {
        assert_eq!(
            resolve(&TrustDecision::Trusted, c).unwrap(),
            Resolution::Proceed(StoreUpdate::None)
        );
    }
}

// ---- store ----

fn store(dir: &tempfile::TempDir) -> TrustStore {
    TrustStore::load(dir.path().join("trusted-certs.toml"))
        .unwrap()
        .0
}

#[test]
fn full_flow_pin_change_replace_and_downgrade() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let e = ep();

    // unknown -> accept -> pinned; next time Trusted
    let d = decide(&input(
        s.lookup(&e),
        1,
        Chain::NotChecked,
        RdpSecurity::Hybrid,
    ));
    let Resolution::Proceed(u) = resolve(&d, UserChoice::Accept).unwrap() else {
        panic!()
    };
    s.apply(&u).unwrap();
    assert!(
        s.record_security(&e, &RdpSecurity::HybridEx.level())
            .unwrap()
    );
    let d = decide(&input(
        s.lookup(&e),
        1,
        Chain::NotChecked,
        RdpSecurity::HybridEx,
    ));
    assert_eq!(kind(&d), Kind::Trusted);

    // cert changes -> Changed; plain pin attempt refused; replace works once
    let d = decide(&input(s.lookup(&e), 2, Chain::Valid, RdpSecurity::HybridEx));
    assert_eq!(kind(&d), Kind::Changed);
    assert_eq!(
        s.record_pin(&e, fp(2)).unwrap_err().code(),
        ErrorCode::Conflict
    );
    let token = token_of(&d);
    s.replace_pin(&token).unwrap();
    assert_eq!(
        s.replace_pin(&token).unwrap_err().code(),
        ErrorCode::Conflict,
        "stale token"
    );
    let d = decide(&input(s.lookup(&e), 2, Chain::Valid, RdpSecurity::HybridEx));
    assert_eq!(kind(&d), Kind::Trusted);

    // downgrade -> blocked -> accept lowers the memory
    let d = decide(&input(s.lookup(&e), 2, Chain::Valid, RdpSecurity::Tls));
    assert_eq!(kind(&d), Kind::Downgrade);
    let Resolution::Proceed(u) = resolve(&d, UserChoice::Replace(token_of(&d))).unwrap() else {
        panic!()
    };
    s.apply(&u).unwrap();
    let d = decide(&input(s.lookup(&e), 2, Chain::Valid, RdpSecurity::Tls));
    assert_eq!(kind(&d), Kind::Trusted);

    // survives reload
    let (reloaded, warn) = TrustStore::load(s.path()).unwrap();
    assert!(warn.is_none());
    assert_eq!(reloaded.lookup(&e), s.lookup(&e));
}

#[test]
fn first_connect_confirmation_is_one_time_and_does_not_pin() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let e = ep();
    assert_eq!(
        kind(&decide(&input(
            s.lookup(&e),
            1,
            Chain::Valid,
            RdpSecurity::Hybrid
        ))),
        Kind::First
    );
    s.confirm_first_connect(&e).unwrap();
    let rec = s.lookup(&e).unwrap();
    assert!(rec.pin.is_none() && rec.first_connect_confirmed.is_some());
    // renewed CA certificate: silent
    assert_eq!(
        kind(&decide(&input(
            s.lookup(&e),
            7,
            Chain::Valid,
            RdpSecurity::Hybrid
        ))),
        Kind::Trusted
    );
    // different port is a different endpoint
    let other = TrustEndpoint::new(Protocol::Rdp, "server.example.com", 3390);
    assert!(s.lookup(&other).is_none());
}

#[test]
fn security_memory_only_raises_and_validates_protocol() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let e = ep();
    assert!(s.record_security(&e, &RdpSecurity::Hybrid.level()).unwrap());
    assert!(!s.record_security(&e, &RdpSecurity::Tls.level()).unwrap());
    assert!(!s.record_security(&e, &RdpSecurity::Hybrid.level()).unwrap());
    assert_eq!(
        s.lookup(&e).unwrap().strongest,
        Some(RdpSecurity::Hybrid.level())
    );
    assert!(
        s.record_security(&e, &RdpSecurity::HybridEx.level())
            .unwrap()
    );
    let bad = SecurityLevel::new(Protocol::Vnc, 3, "vencrypt-x509");
    assert_eq!(
        s.record_security(&e, &bad).unwrap_err().code(),
        ErrorCode::InvalidInput
    );
}

#[test]
fn forget_removes_everything() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let e = ep();
    s.record_pin(&e, fp(1)).unwrap();
    assert!(s.forget(&e).unwrap());
    assert!(!s.forget(&e).unwrap());
    assert!(s.is_empty());
    assert_eq!(
        kind(&decide(&input(
            s.lookup(&e),
            1,
            Chain::NotChecked,
            RdpSecurity::Tls
        ))),
        Kind::Unknown
    );
}

#[test]
fn tokens_of_the_wrong_kind_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.record_pin(&ep(), fp(1)).unwrap();
    s.record_security(&ep(), &RdpSecurity::HybridEx.level())
        .unwrap();
    let pin_token = token_of(&changed_decision());
    let sec_token = token_of(&downgrade_decision());
    assert_eq!(
        s.accept_downgrade(&pin_token).unwrap_err().code(),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        s.replace_pin(&sec_token).unwrap_err().code(),
        ErrorCode::InvalidInput
    );
}

#[test]
fn unknown_fields_round_trip_and_file_is_additive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trusted-certs.toml");
    let fp1 = fp(1);
    std::fs::write(
        &path,
        format!(
            r#"
schema_version = 2
schema_origin = "redesk-mac"
future_top = "keep"

[endpoints."rdp://server.example.com:3389"]
future_ep = 5

[endpoints."rdp://server.example.com:3389".pin]
fingerprint = "{fp1:?}"
first_seen = 10
confirmed = 11
future_pin = true
"#
        ),
    )
    .unwrap();
    let (s, warn) = TrustStore::load(&path).unwrap();
    assert!(warn.is_none());
    s.record_security(&ep(), &RdpSecurity::Hybrid.level())
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    for needle in [
        "future_top",
        "future_ep",
        "future_pin",
        "schema_version = 2",
    ] {
        assert!(text.contains(needle), "{needle} lost:\n{text}");
    }
}

#[test]
fn corrupt_file_is_quarantined_and_store_starts_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trusted-certs.toml");
    std::fs::write(&path, "endpoints = [[[").unwrap();
    let (s, warn) = TrustStore::load(&path).unwrap();
    assert_eq!(warn.unwrap().code(), ErrorCode::Corrupt);
    assert!(s.is_empty());
}

#[test]
fn failed_write_rolls_back_memory() {
    let dir = tempfile::tempdir().unwrap();
    // The parent directory does not exist, so the temp file cannot be created.
    let (s, _) = TrustStore::load(dir.path().join("missing-dir").join("t.toml")).unwrap();
    assert_eq!(
        s.record_pin(&ep(), fp(1)).unwrap_err().code(),
        ErrorCode::Io
    );
    assert!(s.lookup(&ep()).is_none());
}

#[test]
fn concurrent_writers_keep_every_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let s = Arc::new(store(&dir));
    let handles: Vec<_> = (0..8u8)
        .map(|i| {
            let s = Arc::clone(&s);
            std::thread::spawn(move || {
                let e = TrustEndpoint::new(Protocol::Rdp, &format!("host{i}.example.com"), 3389);
                s.record_pin(&e, fp(i)).unwrap();
                s.record_security(&e, &RdpSecurity::Hybrid.level()).unwrap();
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let (reloaded, _) = TrustStore::load(s.path()).unwrap();
    assert_eq!(reloaded.len(), 8);
}

#[test]
fn security_only_decision_blocks_only_downgrades() {
    use redesk_core::trust::{VncSecurity, decide_security_only};
    let vnc_ep = TrustEndpoint::new(Protocol::Vnc, "vnc.example.com", 5900);
    let stored = |s: Option<VncSecurity>| EndpointRecord {
        pin: None,
        first_connect_confirmed: None,
        strongest: s.map(VncSecurity::level),
        extra: toml::Table::new(),
    };
    // Never seen / same / stronger: silent.
    let none = VncSecurity::None.level();
    let auth = VncSecurity::VncAuth.level();
    assert_eq!(
        decide_security_only(&vnc_ep, &auth, None),
        TrustDecision::Trusted
    );
    assert_eq!(
        decide_security_only(&vnc_ep, &auth, Some(&stored(Some(VncSecurity::VncAuth)))),
        TrustDecision::Trusted
    );
    assert_eq!(
        decide_security_only(&vnc_ep, &auth, Some(&stored(Some(VncSecurity::None)))),
        TrustDecision::Trusted
    );
    assert_eq!(
        decide_security_only(&vnc_ep, &none, Some(&stored(None))),
        TrustDecision::Trusted
    );
    // A host that once used X509 and now offers none: blocked, and only a Replace token lifts it.
    let d = decide_security_only(
        &vnc_ep,
        &auth,
        Some(&stored(Some(VncSecurity::VeNCryptX509))),
    );
    assert!(matches!(d, TrustDecision::Downgrade { .. }));
    assert_eq!(resolve(&d, UserChoice::Reject).unwrap(), Resolution::Abort);
    assert!(resolve(&d, UserChoice::Accept).is_err());
    let token = token_of(&d);
    assert!(matches!(
        resolve(&d, UserChoice::Replace(token)).unwrap(),
        Resolution::Proceed(StoreUpdate::AcceptDowngrade(_))
    ));
}
