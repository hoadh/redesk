//! G2a IronRDP capability spike. Never shipped.
//!
//! ```text
//! ironrdp-capability --server 127.0.0.1:13389 --user redesk --check all --out out/
//! ```
//!
//! Password: env `REDESK_LAB_RDP_PASSWORD`, or `--password-file <path>` (outside the repo).
//! It is never accepted on argv and never logged.

mod checks;
mod clip_backend;
mod conn;
mod gfx;
#[cfg(windows)]
mod h264_bench;
mod relay;
mod report;
mod session;
mod trust;
mod types;
mod wiretap;

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use tracing_subscriber::EnvFilter;
use types::{CheckResult, Ctx, Status};

const USAGE: &str = "usage: ironrdp-capability --server HOST:PORT --user U [--domain D] \
[--check <1..13|all>] [--out DIR] [--password-file PATH] [--lab]\n\
password: env REDESK_LAB_RDP_PASSWORD or --password-file (never argv)";

struct Args {
    server: String,
    user: String,
    domain: Option<String>,
    check: String,
    out: PathBuf,
    password_file: Option<PathBuf>,
    lab: bool,
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Args> {
    let mut a = Args {
        server: "127.0.0.1:13389".into(),
        user: String::new(),
        domain: None,
        check: "all".into(),
        out: PathBuf::from("out"),
        password_file: None,
        lab: false,
    };
    while let Some(flag) = it.next() {
        let mut val = |name: &str| {
            it.next()
                .with_context(|| format!("{name} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--server" => a.server = val("--server")?,
            "--user" => a.user = val("--user")?,
            "--domain" => a.domain = Some(val("--domain")?),
            "--check" => a.check = val("--check")?,
            "--out" => a.out = PathBuf::from(val("--out")?),
            "--password-file" => a.password_file = Some(PathBuf::from(val("--password-file")?)),
            "--lab" => a.lab = true,
            "--password" => bail!(
                "passwords on argv are refused; use REDESK_LAB_RDP_PASSWORD or --password-file"
            ),
            "-h" | "--help" => bail!("{USAGE}"),
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    if a.user.is_empty() {
        bail!("--user is required\n{USAGE}");
    }
    Ok(a)
}

fn read_password(file: Option<&PathBuf>) -> Result<String> {
    if let Some(p) = file {
        let s = std::fs::read_to_string(p)
            .with_context(|| format!("read password file {}", p.display()))?;
        return Ok(s.trim_end_matches(['\r', '\n']).to_owned());
    }
    std::env::var("REDESK_LAB_RDP_PASSWORD")
        .context("set REDESK_LAB_RDP_PASSWORD or pass --password-file")
}

fn init_tracing(out: &std::path::Path, tag: &str) -> Result<()> {
    use tracing_subscriber::filter::Targets;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;
    use tracing_subscriber::Layer as _;

    let file =
        std::fs::File::create(out.join(format!("run-{tag}.log"))).context("create run log")?;
    let fmt = tracing_subscriber::fmt::layer()
        .with_writer(std::sync::Mutex::new(file))
        .with_ansi(false)
        .with_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,ironrdp_connector=debug")),
        );
    // Graphics-path counters need ironrdp_session trace events, which are not written to the file.
    let tap = wiretap::Tap
        .with_filter(Targets::new().with_target("ironrdp_session", tracing::Level::TRACE));
    tracing_subscriber::registry().with(fmt).with(tap).init();
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args(std::env::args().skip(1))?;
    let password = read_password(args.password_file.as_ref())?;
    std::fs::create_dir_all(&args.out).context("create out dir")?;
    init_tracing(&args.out, &args.check)?;
    let ctx = Ctx::new(
        args.server,
        args.user,
        args.domain,
        password,
        args.out.clone(),
        args.lab,
    );
    tracing::info!(?ctx, check = %args.check, "start");

    let ids: Vec<u8> = if args.check == "all" {
        (1..=13).collect()
    } else {
        vec![args.check.parse().context("--check must be 1..13 or all")?]
    };
    let mut results: Vec<CheckResult> = Vec::new();
    for id in ids {
        let res = checks::run(id, &ctx).await;
        println!(
            "row {:>2}: {:<12} {}",
            res.id,
            res.status.to_string(),
            res.name
        );
        results.push(res);
    }
    let path = report::write_markdown(&args.out, &args.check, &results)?;
    println!("report: {}", path.display());
    if results.iter().any(|r| r.status == Status::Fail) {
        std::process::exit(1);
    }
    Ok(())
}
