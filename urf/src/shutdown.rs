// SPDX-License-Identifier: ISC

use tokio::signal::unix::{Signal, SignalKind, signal};

// Service managers stop a daemon with SIGTERM.  Both it and Ctrl-C must
// take the graceful path, so that telemetry is flushed and UPnP mappings
// are released.
pub struct Signals {
    interrupt: Signal,
    terminate: Signal,
    hangup: Option<Signal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Stop,
    Reload,
}

impl Signals {
    pub fn register() -> std::io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: None,
        })
    }

    pub fn register_with_reload() -> std::io::Result<Self> {
        Ok(Self { hangup: Some(signal(SignalKind::hangup())?), ..Self::register()? })
    }

    pub async fn received(mut self) {
        while self.next().await != Asked::Stop {}
    }

    pub async fn next(&mut self) -> Asked {
        let hangup = async {
            match &mut self.hangup {
                Some(hangup) => hangup.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = self.interrupt.recv() => Asked::Stop,
            _ = self.terminate.recv() => Asked::Stop,
            _ = hangup => Asked::Reload,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_hangup_asks_for_a_reload_where_reload_is_registered() {
        let mut signals = Signals::register_with_reload().unwrap();
        let sent = std::process::Command::new("kill")
            .args(["-HUP", &std::process::id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let asked = tokio::time::timeout(std::time::Duration::from_secs(5), signals.next()).await;
        assert_eq!(asked, Ok(Asked::Reload));
    }
}
