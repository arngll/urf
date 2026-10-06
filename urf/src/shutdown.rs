// SPDX-License-Identifier: ISC

use tokio::signal::unix::{Signal, SignalKind, signal};

// SIGTERM is how service managers stop a daemon; both it and
// Ctrl-C must reach the graceful path so telemetry flushes and
// UPnP mappings are released.
pub struct Signals {
    interrupt: Signal,
    terminate: Signal,
}

impl Signals {
    pub fn register() -> std::io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    pub async fn received(mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
        }
    }
}
