//! Row 12: dependency reality. Shells out to `cargo tree` / `cargo deny` from the spike dir.
//! The committed raw outputs live in `deps/`; this check re-derives the verdict.

use std::path::Path;
use std::process::Command;

use crate::types::{CheckResult, Ctx, Status};

const WATCH: [&str; 11] = [
    "reqwest",
    "hyper",
    "hyper-util",
    "hyper-rustls",
    "aws-lc-rs",
    "aws-lc-sys",
    "ring",
    "tokio-tungstenite",
    "portpicker",
    "openssl-sys",
    "native-tls",
];

fn cargo(dir: &Path, args: &[&str]) -> Option<(bool, String)> {
    let out = Command::new("cargo")
        .current_dir(dir)
        .args(args)
        .output()
        .ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Some((out.status.success(), text))
}

fn present(tree: &str) -> Vec<&'static str> {
    WATCH
        .iter()
        .copied()
        .filter(|w| {
            tree.lines()
                .any(|l| l.split_whitespace().next() == Some(*w))
        })
        .collect()
}

pub async fn run(ctx: &Ctx) -> CheckResult {
    let _ = ctx;
    let mut r = CheckResult::new(
        12,
        "cargo tree -e features: must-have set + mstsgu; allowlist + crypto provider",
    );
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let target = "x86_64-pc-windows-msvc";
    let base = [
        "tree", "-e", "normal", "--prefix", "none", "--target", target,
    ];
    let Some((_, a)) = cargo(dir, &base) else {
        r.ev("cargo not runnable");
        return r.with(Status::Fail);
    };
    let mut with = base.to_vec();
    with.extend(["--features", "mstsgu"]);
    let b = cargo(dir, &with).map(|x| x.1).unwrap_or_default();
    r.ev(format!(
        "(a) must-have set: {} unique lines; watched crates present = {:?}",
        a.lines().collect::<std::collections::BTreeSet<_>>().len(),
        present(&a)
    ));
    r.ev(format!(
        "(b) + mstsgu: {} unique lines; watched crates present = {:?}",
        b.lines().collect::<std::collections::BTreeSet<_>>().len(),
        present(&b)
    ));

    let manifest = dir.join("Cargo.toml");
    let manifest = manifest.to_string_lossy().into_owned();
    let core = dir
        .join("../../core/deny.toml")
        .to_string_lossy()
        .into_owned();
    let proposed = dir
        .join("deps/deny-b-proposed.toml")
        .to_string_lossy()
        .into_owned();
    let run_deny = |cfg: &str| {
        cargo(
            dir,
            &[
                "deny",
                "--manifest-path",
                &manifest,
                "--config",
                cfg,
                "check",
                "licenses",
                "bans",
                "sources",
            ],
        )
    };
    let mut status = Status::Fail;
    match run_deny(&core) {
        Some((true, _)) => {
            r.ev("cargo deny with core/deny.toml (all-features): ok");
            status = Status::Pass;
        }
        Some((false, t)) => {
            let errs: Vec<&str> = t.lines().filter(|l| l.starts_with("error")).collect();
            r.ev(format!(
                "cargo deny with core/deny.toml (all-features, includes mstsgu): FAILED {errs:?}"
            ));
            if let Some((true, _)) = run_deny(&proposed) {
                r.ev("cargo deny with deps/deny-b-proposed.toml (hyper-rustls wrapper + portpicker Unlicense exception): ok");
                status = Status::Partial;
            }
        }
        None => r.ev("cargo-deny not runnable"),
    }
    r.note("See report for crypto provider analysis (aws-lc-rs vs ring) and the proposed core/deny.toml + ADR 0005 diff.");
    r.with(status)
}
