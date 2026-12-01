//! Local-only logging: rolling daily file, non-blocking writer, redaction, panic hook.
//!
//! Files are `redesk.YYYY-MM-DD.log` (UTC date) in `AppPaths::logs_dir()`, the newest
//! [`KEEP_FILES`] are kept. Nothing is sent anywhere.
//!
//! Level policy: release builds clamp to INFO at runtime ([`AppSettings::effective_log_level`]
//! and again in [`build`]). The compile-time `tracing/release_max_level_info` feature is
//! deliberately not enabled here: it is global to the final binary and would also strip
//! DEBUG from dependencies; the shipping app crate may enable it if the size win matters.

mod panic_hook;
mod redaction;

use std::path::PathBuf;

use tracing::Dispatch;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{Registry, fmt};

use crate::error::{RedeskError, Result};
use crate::paths::AppPaths;
use crate::settings::{AppSettings, LogLevel};

pub use panic_hook::{CrashDumper, FALLBACK_FILE, PanicHookConfig, install_panic_hook};
pub use redaction::{REDACTED, Redacted, is_sensitive_key, redact, scrub_text};

/// Daily files retained.
pub const KEEP_FILES: usize = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogConfig {
    pub dir: PathBuf,
    pub level: LogLevel,
    pub keep_files: usize,
}

impl LogConfig {
    pub fn new(dir: impl Into<PathBuf>, level: LogLevel) -> Self {
        Self {
            dir: dir.into(),
            level,
            keep_files: KEEP_FILES,
        }
    }

    pub fn from_settings(paths: &AppPaths, settings: &AppSettings) -> Self {
        Self::new(paths.logs_dir(), settings.effective_log_level())
    }
}

/// Flushes buffered lines on drop. Keep it alive for the whole process.
#[derive(Debug)]
pub struct LogGuard {
    _worker: WorkerGuard,
}

fn level_filter(level: LogLevel) -> LevelFilter {
    // Release builds never exceed INFO, whatever the caller passed.
    let level = if cfg!(debug_assertions) {
        level
    } else {
        level.min(LogLevel::Info)
    };
    match level {
        LogLevel::Error => LevelFilter::ERROR,
        LogLevel::Warn => LevelFilter::WARN,
        LogLevel::Info => LevelFilter::INFO,
        LogLevel::Debug => LevelFilter::DEBUG,
        LogLevel::Trace => LevelFilter::TRACE,
    }
}

/// Builds the dispatcher without installing it (used by `init` and by scoped tests).
pub fn build(config: &LogConfig) -> Result<(Dispatch, LogGuard)> {
    std::fs::create_dir_all(&config.dir)
        .map_err(|e| RedeskError::io("create log directory", &e))?;
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("redesk")
        .filename_suffix("log")
        .max_log_files(config.keep_files)
        .build(&config.dir)
        .map_err(|e| RedeskError::internal(format!("log appender: {e}")))?;
    let (writer, worker) = tracing_appender::non_blocking(appender);
    let layer = fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .fmt_fields(redaction::redacting_fields());
    let subscriber = Registry::default()
        .with(level_filter(config.level))
        .with(layer);
    Ok((Dispatch::new(subscriber), LogGuard { _worker: worker }))
}

/// Installs the global subscriber. Fails if one is already set.
pub fn init(config: &LogConfig) -> Result<LogGuard> {
    let (dispatch, guard) = build(config)?;
    tracing::dispatcher::set_global_default(dispatch)
        .map_err(|_| RedeskError::internal("a global tracing subscriber is already installed"))?;
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_daily_named_file_and_redacts_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let (dispatch, guard) = build(&LogConfig::new(tmp.path(), LogLevel::Info)).unwrap();
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!(password = "p-1", host = "h", "connect token=t-1");
            tracing::debug!("filtered out");
        });
        drop(guard);
        drop(dispatch);

        let files: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("redesk.") && name.ends_with(".log"),
            "{name}"
        );
        let text = std::fs::read_to_string(&files[0]).unwrap();
        assert!(
            text.contains("password=[REDACTED]") && text.contains("host=\"h\""),
            "{text}"
        );
        assert!(text.contains("token=[REDACTED]"), "{text}");
        assert!(
            !text.contains("p-1") && !text.contains("t-1") && !text.contains("filtered"),
            "{text}"
        );
    }

    #[test]
    fn release_clamp_is_info() {
        let expected = if cfg!(debug_assertions) {
            LevelFilter::TRACE
        } else {
            LevelFilter::INFO
        };
        assert_eq!(level_filter(LogLevel::Trace), expected);
        assert_eq!(level_filter(LogLevel::Error), LevelFilter::ERROR);
    }
}
