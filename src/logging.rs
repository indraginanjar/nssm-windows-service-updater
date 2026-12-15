//! Logging setup: human-readable stderr output plus an append-only audit log file.

use clap::ValueEnum;
use std::fs::OpenOptions;
use std::path::PathBuf;
use std::sync::Mutex;
use tracing_subscriber::{EnvFilter, Layer, layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Clone, Copy, Debug, ValueEnum, PartialEq, Eq)]
pub enum LogFormat {
    Text,
    Json,
}

pub struct LogOptions {
    /// `-v` count: 0 = warn, 1 = info, 2 = debug, 3+ = trace.
    pub verbosity: u8,
    /// Audit log file; `None` disables file logging.
    pub file: Option<PathBuf>,
    pub format: LogFormat,
}

/// Filter directive for a verbosity level (used when `RUST_LOG` is not set).
pub fn level_for(verbosity: u8) -> &'static str {
    match verbosity {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    }
}

/// Default audit log location: `%ProgramData%\nwsu\logs\nwsu.log`.
pub fn default_log_file() -> PathBuf {
    PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into()))
        .join("nwsu")
        .join("logs")
        .join("nwsu.log")
}

fn stderr_filter(verbosity: u8) -> EnvFilter {
    // Failures are already printed to the user; the "nwsu_audit" target only feeds the log file.
    EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(level_for(verbosity)))
        .add_directive("nwsu_audit=off".parse().expect("valid directive"))
}

/// Install the global subscriber. The file always records at least `info`, so
/// every backup, delete and install is auditable even without `-v`.
/// Returns a warning message if the log file could not be opened.
pub fn init(opts: &LogOptions) -> Option<String> {
    let mut warning = None;
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .without_time()
        .with_target(false)
        .with_filter(stderr_filter(opts.verbosity));

    let file_layer = opts.file.as_ref().and_then(|path| {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match OpenOptions::new().create(true).append(true).open(path) {
            Ok(f) => {
                let filter = EnvFilter::new(level_for(opts.verbosity.max(1)));
                let w = Mutex::new(f);
                let layer = match opts.format {
                    LogFormat::Json => tracing_subscriber::fmt::layer()
                        .json()
                        .with_ansi(false)
                        .with_writer(w)
                        .with_filter(filter)
                        .boxed(),
                    LogFormat::Text => tracing_subscriber::fmt::layer()
                        .with_ansi(false)
                        .with_writer(w)
                        .with_filter(filter)
                        .boxed(),
                };
                Some(layer)
            }
            Err(e) => {
                warning = Some(format!("cannot open log file {}: {e}", path.display()));
                None
            }
        }
    });

    let _ = tracing_subscriber::registry()
        .with(stderr)
        .with(file_layer)
        .try_init();
    warning
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbosity_levels() {
        assert_eq!(level_for(0), "warn");
        assert_eq!(level_for(1), "info");
        assert_eq!(level_for(2), "debug");
        assert_eq!(level_for(9), "trace");
    }

    #[test]
    fn default_file_is_under_nwsu_logs() {
        let p = default_log_file();
        assert!(p.ends_with(r"nwsu\logs\nwsu.log"));
    }

    #[test]
    fn init_reports_unwritable_file() {
        let dir = tempfile::tempdir().unwrap();
        // A directory path cannot be opened as a file.
        let w = init(&LogOptions {
            verbosity: 0,
            file: Some(dir.path().to_path_buf()),
            format: LogFormat::Text,
        });
        assert!(w.is_some());
    }
}
