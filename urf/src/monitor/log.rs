// SPDX-License-Identifier: ISC

use crate::monitor::DecodedFrame;
use crate::monitor::wire::Event;

// ── Monitor log subscriber ──────────────────────────────────────────

/// Default ring buffer capacity for the monitor log.
pub const MONITOR_LOG_CAPACITY: usize = 200;

/// Default capacity for the monitor broadcast channel.
pub const MONITOR_BROADCAST_CAPACITY: usize = 256;

/// The most recent decoded frames, up to `capacity` of them, for the
/// monitor pages and commands.
#[derive(Clone)]
pub struct MonitorLog {
    frames: std::sync::Arc<crate::sync::Mutex<std::collections::VecDeque<DecodedFrame>>>,
    capacity: usize,
}

impl MonitorLog {
    pub fn new(capacity: usize) -> Self {
        Self { frames: std::sync::Arc::default(), capacity }
    }

    fn push(&self, frame: DecodedFrame) {
        let mut frames = self.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        frames.push_back(frame);
        if frames.len() > self.capacity {
            frames.pop_front();
        }
    }

    /// The newest `n` frames, newest first.
    pub fn recent(&self, n: usize) -> Vec<DecodedFrame> {
        let frames = self.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        frames.iter().rev().take(n).cloned().collect()
    }
}

/// A subscriber that receives each event the monitor broadcasts.
pub trait Sink: Send + 'static {
    fn take(&mut self, event: Event) -> impl Future<Output = ()> + Send;
}

/// Run `sink` over the monitor broadcast until the channel closes or
/// `cancel` is canceled.  A subscriber that lags loses frames, and each
/// lag is logged once.
pub fn subscribe(
    monitor_tx: &tokio::sync::broadcast::Sender<Event>,
    name: &'static str,
    cancel: tokio_util::sync::CancellationToken,
    mut sink: impl Sink,
) {
    let mut rx = monitor_tx.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                result = rx.recv() => match result {
                    Ok(event) => sink.take(event).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        log::warn!("{name} subscriber lagged, dropped {n} frames");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    });
}

/// Spawn a monitor log subscriber task, which decodes every frame the
/// monitor broadcasts into `log`.
pub fn spawn_monitor_log(
    log: MonitorLog,
    monitor_tx: &tokio::sync::broadcast::Sender<Event>,
    cancel: tokio_util::sync::CancellationToken,
) {
    subscribe(monitor_tx, "monitor log", cancel, ToLog(log));
}

struct ToLog(MonitorLog);

impl Sink for ToLog {
    async fn take(&mut self, event: Event) {
        if let Event::Observed(seen) = &event
            && let Some(decoded) = DecodedFrame::read(seen)
        {
            self.0.push(decoded);
        }
    }
}

#[cfg(all(test, urf_loom))]
mod loom_models;
