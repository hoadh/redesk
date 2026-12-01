//! Shared result/context types for the capability checks.

use std::fmt;
use std::path::PathBuf;

/// Outcome vocabulary of the G2a matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pass,
    Partial,
    Fail,
    /// Needs a Win11/WS2025/domain lab server that is not reachable from this run.
    BlockedLab,
    Skipped,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Status::Pass => "PASS",
            Status::Partial => "PARTIAL",
            Status::Fail => "FAIL",
            Status::BlockedLab => "BLOCKED-LAB",
            Status::Skipped => "SKIPPED",
        })
    }
}

/// One row of the matrix.
#[derive(Debug)]
pub struct CheckResult {
    pub id: u8,
    pub name: &'static str,
    pub status: Status,
    pub evidence: Vec<String>,
    pub notes: Vec<String>,
    pub artifacts: Vec<PathBuf>,
}

impl CheckResult {
    pub fn new(id: u8, name: &'static str) -> Self {
        Self {
            id,
            name,
            status: Status::Skipped,
            evidence: vec![],
            notes: vec![],
            artifacts: vec![],
        }
    }

    pub fn ev(&mut self, line: impl Into<String>) {
        let line = line.into();
        tracing::info!(check = self.id, evidence = %line);
        self.evidence.push(line);
    }

    pub fn note(&mut self, line: impl Into<String>) {
        self.notes.push(line.into());
    }

    pub fn with(mut self, status: Status) -> Self {
        self.status = status;
        self
    }

    /// Rows that need a Windows lab server: without `--lab` the observed status on the
    /// stand-in server (xrdp) is recorded as evidence and the row is BLOCKED-LAB.
    pub fn lab_gated(mut self, ctx: &Ctx, observed: Status) -> Self {
        if ctx.lab {
            self.status = observed;
        } else {
            self.evidence
                .push(format!("stand-in server (xrdp) observation: {observed}"));
            self.status = Status::BlockedLab;
        }
        self
    }
}

/// Run context. The password never appears in `Debug` or logs.
pub struct Ctx {
    pub server: String,
    pub user: String,
    pub domain: Option<String>,
    password: String,
    pub out: PathBuf,
    /// True when `--server` is a Windows lab host (enables lab-gated rows).
    pub lab: bool,
}

impl Ctx {
    pub fn new(
        server: String,
        user: String,
        domain: Option<String>,
        password: String,
        out: PathBuf,
        lab: bool,
    ) -> Self {
        Self {
            server,
            user,
            domain,
            password,
            out,
            lab,
        }
    }

    pub fn password(&self) -> String {
        self.password.clone()
    }
}

impl fmt::Debug for Ctx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ctx")
            .field("server", &self.server)
            .field("user", &self.user)
            .field("domain", &self.domain)
            .field("password", &"<redacted>")
            .field("lab", &self.lab)
            .finish()
    }
}
