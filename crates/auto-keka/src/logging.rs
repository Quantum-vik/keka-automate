use std::fs::{self, File, OpenOptions};
use std::path::Path;
use std::sync::Mutex;

use tracing::{Level, Metadata};
use tracing_subscriber::filter::{FilterExt as _, LevelFilter, Targets, filter_fn};
use tracing_subscriber::fmt::time::ChronoLocal;
use tracing_subscriber::layer::{Filter, Layer, SubscriberExt as _};
use tracing_subscriber::util::SubscriberInitExt as _;

// 1.0.24's `auto-keka.log` rotation: 1 MB, `.1` to `.3` kept.
const APP_LOG_BYTES: u64 = 1_000_000;
const OWN_TARGETS: [&str; 2] = ["keka_", "auto_keka"];

// Every failure here is ignored: a run that can't log must still punch.
// The window logs to `auto-keka.log` only, as 1.0.24 does; a command-line run also has its own.
pub fn start_logging(data_dir: &Path, run_log_name: Option<&str>) {
    let logs_dir = data_dir.join("logs");
    let _ = fs::create_dir_all(&logs_dir);
    let app_log_path = logs_dir.join("auto-keka.log");
    // Renames only, so 1.0.24 rotating the same file at the same time can't break this run.
    if fs::metadata(&app_log_path).is_ok_and(|metadata| metadata.len() >= APP_LOG_BYTES) {
        for (from, to) in [
            ("auto-keka.log.2", "auto-keka.log.3"),
            ("auto-keka.log.1", "auto-keka.log.2"),
        ] {
            let _ = fs::rename(logs_dir.join(from), logs_dir.join(to));
        }
        let _ = fs::rename(&app_log_path, logs_dir.join("auto-keka.log.1"));
    }
    let open_for_append = |path: &Path| -> Option<File> {
        OpenOptions::new().create(true).append(true).open(path).ok()
    };
    let file_layer = |file: File| {
        tracing_subscriber::fmt::layer()
            .with_timer(ChronoLocal::rfc_3339())
            .with_writer(Mutex::new(file))
    };
    let app_layer = open_for_append(&app_log_path).map(file_layer);
    let run_layer = run_log_name
        .and_then(|run_log_name| open_for_append(&logs_dir.join(run_log_name)))
        .map(file_layer);
    let filter = build_log_filter(std::env::var("RUST_LOG").ok().as_deref());
    let _ = tracing_subscriber::registry()
        .with(Layer::and_then(app_layer, run_layer).with_filter(filter))
        .try_init();
}

// RUST_LOG raises only Auto-Keka's own crates. Others stay at WARN, and chromiumoxide at ERROR:
// its debug output carries CDP results, tokens included.
pub fn build_log_filter<Subscriber>(
    rust_log: Option<&str>,
) -> impl Filter<Subscriber> + use<Subscriber> {
    let levels = rust_log
        .and_then(|directives| directives.parse::<Targets>().ok())
        .unwrap_or_else(|| Targets::new().with_default(LevelFilter::INFO));
    levels.and(filter_fn(is_within_level_cap))
}

fn is_within_level_cap(metadata: &Metadata<'_>) -> bool {
    let target = metadata.target();
    if target.starts_with("chromiumoxide") {
        *metadata.level() <= Level::ERROR
    } else if OWN_TARGETS.iter().any(|own| target.starts_with(own)) {
        true
    } else {
        *metadata.level() <= Level::WARN
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::Arc;

    use super::*;

    #[derive(Clone, Default)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn rust_log_raises_only_auto_kekas_own_crates_and_never_chromiumoxide() {
        let buffer = SharedBuffer::default();
        let writer = buffer.clone();
        let layer = tracing_subscriber::fmt::layer()
            .with_writer(move || writer.clone())
            .with_filter(build_log_filter(Some("trace")));
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            tracing::debug!(target: "chromiumoxide::conn", "hidden: cdp result");
            tracing::warn!(target: "chromiumoxide_cdp::handler", "hidden: cdp warning");
            tracing::error!(target: "chromiumoxide::handler", "shown: browser crashed");
            tracing::debug!(target: "hyper::proto", "hidden: request headers");
            tracing::warn!(target: "hyper::proto", "shown: connection reset");
            tracing::trace!(target: "keka_app::punch", "shown: own trace line");
            tracing::trace!(target: "auto_keka::cli", "shown: binary trace line");
        });
        let output = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        assert!(!output.contains("hidden"), "{output}");
        assert_eq!(output.matches("shown").count(), 4, "{output}");
    }
}
