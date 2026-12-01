//! Panic hook: records message + location + thread locally, never uploads anything.
//!
//! The payload text is passed through [`scrub_text`] first (secrets without a sensitive key in
//! the text are not detected). The redacted line goes to three places: stderr (written here, so
//! a captured/redirected stderr never sees the raw payload), `tracing` at ERROR when a global
//! subscriber is installed (rolling log, redacted again by the field formatter), and
//! `redesk-panic.log` in the fallback directory.
//!
//! The previous hook is deliberately **not** chained: the std default hook prints the
//! *unredacted* payload to stderr. A host that installed its own hook earlier is replaced.
//!
//! A panic inside a panic hook aborts the process (`catch_unwind` cannot contain it), so
//! [`handle`] is written to be panic-free: no `unwrap`, no formatting of foreign `Debug`, and
//! only std string/IO operations whose errors are ignored.
//!
//! Minidumps: only the opt-in flag and the [`CrashDumper`] seam live here; the Win32
//! implementation belongs to the platform crate.

use std::fs::OpenOptions;
use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};

use super::redaction::scrub_text;

/// File name used when tracing is not initialized.
pub const FALLBACK_FILE: &str = "redesk-panic.log";

/// Platform seam for writing a minidump. Called from inside the panic hook, so it must be
/// quick, must not allocate unboundedly and **must not panic** (a panic inside a panic hook
/// aborts the process).
pub trait CrashDumper: Send + Sync + 'static {
    /// Writes a dump into `dumps_dir` (created by the implementation if missing).
    fn write_dump(&self, dumps_dir: &Path) -> std::io::Result<()>;
}

#[derive(Clone)]
pub struct PanicHookConfig {
    /// Where `redesk-panic.log` goes when tracing is not initialized.
    pub fallback_dir: PathBuf,
    /// From `AppSettings::minidump_opt_in`. Dumps are written only when true.
    pub minidump_opt_in: bool,
    pub dumps_dir: PathBuf,
    pub dumper: Option<Arc<dyn CrashDumper>>,
}

impl std::fmt::Debug for PanicHookConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PanicHookConfig")
            .field("fallback_dir", &self.fallback_dir)
            .field("minidump_opt_in", &self.minidump_opt_in)
            .field("has_dumper", &self.dumper.is_some())
            .finish_non_exhaustive()
    }
}

impl PanicHookConfig {
    pub fn new(fallback_dir: impl Into<PathBuf>, dumps_dir: impl Into<PathBuf>) -> Self {
        Self {
            fallback_dir: fallback_dir.into(),
            minidump_opt_in: false,
            dumps_dir: dumps_dir.into(),
            dumper: None,
        }
    }

    pub fn with_minidump(mut self, opt_in: bool, dumper: Arc<dyn CrashDumper>) -> Self {
        self.minidump_opt_in = opt_in;
        self.dumper = Some(dumper);
        self
    }
}

static INSTALL: Once = Once::new();

/// Installs the hook once per process; later calls are ignored. Replaces (does not chain) any
/// previous hook, see the module docs.
pub fn install_panic_hook(config: PanicHookConfig) {
    INSTALL.call_once(|| {
        std::panic::set_hook(Box::new(move |info| handle(&config, info)));
    });
}

fn payload_text(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_owned())
}

fn handle(config: &PanicHookConfig, info: &PanicHookInfo<'_>) {
    let message = scrub_text(&payload_text(info)).into_owned();
    let location = info.location().map_or_else(
        || "unknown".to_owned(),
        |l| format!("{}:{}", l.file(), l.line()),
    );
    let current = std::thread::current();
    let thread = current.name().unwrap_or("<unnamed>");
    let line = format!("panic at {location} on thread {thread}: {message}");

    // Our own redacted stderr line (errors ignored: a closed stderr must not matter).
    let _ = writeln!(std::io::stderr(), "{line}");
    if tracing::dispatcher::has_been_set() {
        tracing::error!(target: "panic", %location, thread, "panic: {message}");
    }
    append_fallback(&config.fallback_dir, &line);

    if config.minidump_opt_in
        && let Some(dumper) = &config.dumper
    {
        // Documented contract: the dumper must not panic.
        let _ = dumper.write_dump(&config.dumps_dir);
    }
}

fn append_fallback(dir: &Path, line: &str) {
    let _ = std::fs::create_dir_all(dir);
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(FALLBACK_FILE))
    {
        let _ = writeln!(file, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_appends_lines() {
        let tmp = tempfile::tempdir().unwrap();
        append_fallback(tmp.path(), "one");
        append_fallback(tmp.path(), "two");
        let text = std::fs::read_to_string(tmp.path().join(FALLBACK_FILE)).unwrap();
        assert_eq!(text, "one\ntwo\n");
    }
}
