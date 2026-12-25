// SPDX-License-Identifier: ISC

use urf::monitor::wire::Event;
use urf::monitor::{DecodedFrame, Flow, Sink, subscribe};

#[derive(Clone, Default)]
pub struct Capture(std::sync::Arc<crate::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>);

impl Capture {
    pub fn toggle(
        &self,
        monitor_tx: &tokio::sync::broadcast::Sender<Event>,
        log_dir: std::path::PathBuf,
    ) -> bool {
        self.toggle_with(|| {
            let parent = tokio_util::sync::CancellationToken::new();
            spawn_monitor_to_file(monitor_tx, log_dir, &parent)
        })
    }

    fn toggle_with(&self, start: impl FnOnce() -> tokio_util::sync::CancellationToken) -> bool {
        let mut guard = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(running) = guard.take() {
            running.cancel();
            false
        } else {
            *guard = Some(start());
            true
        }
    }
}

/// Spawn a monitor-to-file subscriber task.
///
/// Subscribes to the monitor broadcast channel, shows each frame
/// observed, and appends the text to a daily-rotating
/// log file in `log_dir`.  Filenames follow the pattern
/// `PacketLog_YYYY-MM-DD.log`.  The directory is created if it does not
/// exist.
///
/// Returns a child `CancellationToken` — canceling either the returned
/// token or the parent `cancel` stops the task.
fn spawn_monitor_to_file(
    monitor_tx: &tokio::sync::broadcast::Sender<Event>,
    log_dir: std::path::PathBuf,
    cancel: &tokio_util::sync::CancellationToken,
) -> tokio_util::sync::CancellationToken {
    let child = cancel.child_token();
    subscribe(
        monitor_tx,
        "monitor-to-file",
        child.clone(),
        ToFile { log_dir, current_date: None, file: None },
    );
    child
}

struct ToFile {
    log_dir: std::path::PathBuf,
    // Track the currently open date so we rotate on day boundaries.
    current_date: Option<jiff::civil::Date>,
    file: Option<tokio::fs::File>,
}

impl Sink for ToFile {
    async fn take(&mut self, event: Event) -> Flow {
        use tokio::io::AsyncWriteExt;
        let Event::Observed(seen) = &event else {
            return Flow::Continue;
        };
        let Some(decoded) = DecodedFrame::read(seen) else {
            return Flow::Continue;
        };
        let today = seen.at.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();

        // Open or rotate the log file when the date changes.
        if self.current_date != Some(today) {
            // Ensure the directory exists.
            if let Err(e) = tokio::fs::create_dir_all(&self.log_dir).await {
                log::error!("monitor-to-file: cannot create log dir: {e}");
                return Flow::Stop;
            }
            let filename = today.strftime("PacketLog_%Y-%m-%d.log").to_string();
            let path = self.log_dir.join(filename);
            match tokio::fs::OpenOptions::new().create(true).append(true).open(&path).await {
                Ok(f) => {
                    self.file = Some(f);
                    self.current_date = Some(today);
                }
                Err(e) => {
                    log::error!("monitor-to-file: cannot open {}: {e}", path.display());
                    return Flow::Stop;
                }
            }
        }

        if let Some(f) = self.file.as_mut() {
            let mut line = decoded.full_text;
            if !line.ends_with('\n') {
                line.push('\n');
            }
            if let Err(e) = f.write_all(line.as_bytes()).await {
                log::error!("monitor-to-file: write error: {e}");
                return Flow::Stop;
            }
        }
        Flow::Continue
    }
}

#[cfg(all(test, ubbnode_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_capture_is_one_per_station_whoever_toggles_it() {
        let dir = tempfile::tempdir().unwrap();
        let (monitor_tx, _) = tokio::sync::broadcast::channel(4);
        let capture = Capture::default();
        assert!(capture.toggle(&monitor_tx, dir.path().to_path_buf()));
        let another_session = capture.clone();
        assert!(!another_session.toggle(&monitor_tx, dir.path().to_path_buf()));
        assert!(capture.toggle(&monitor_tx, dir.path().to_path_buf()));
    }
}
