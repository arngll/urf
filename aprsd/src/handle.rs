// SPDX-License-Identifier: ISC

use aprsd::igate::ReceiveOnly;
use aprsd::types::MessageText;
use aprsd_client::Station;
use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};
use urf::monitor::wire::Observed;

pub(crate) const COMMANDS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the APRS task is gone")]
pub(crate) struct Gone;

pub(crate) enum Command {
    Stations {
        reply: oneshot::Sender<Vec<Station>>,
    },
    Station {
        call: String,
        reply: oneshot::Sender<Option<Station>>,
    },
    MessagesPending {
        reply: oneshot::Sender<usize>,
    },
    SendMessage {
        addressee: String,
        text: MessageText,
        reply: oneshot::Sender<Result<String, ReceiveOnly>>,
    },
    KillObject {
        name: String,
        reply: oneshot::Sender<bool>,
    },
    Weather {
        report: aprsd::types::WeatherReport,
        wanted: aprsd::igate::WeatherFor,
    },
    Fix(aprsd::gps::Fix),
    IsLine(Bytes),
    Heard(Box<Observed>),
}

/// Sends requests to the APRS task.
#[derive(Clone)]
pub(crate) struct Handle {
    tx: mpsc::Sender<Command>,
    killed: Option<std::path::PathBuf>,
}

impl Handle {
    pub(crate) fn new(tx: mpsc::Sender<Command>, killed: Option<std::path::PathBuf>) -> Self {
        Self { tx, killed }
    }

    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Result<T, Gone> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(command(reply)).await.map_err(|_| Gone)?;
        rx.await.map_err(|_| Gone)
    }

    pub(crate) async fn stations(&self) -> Result<Vec<Station>, Gone> {
        self.ask(|reply| Command::Stations { reply }).await
    }

    pub(crate) async fn station(&self, call: &str) -> Result<Option<Station>, Gone> {
        self.ask(|reply| Command::Station { call: call.to_owned(), reply }).await
    }

    pub(crate) async fn messages_pending(&self) -> Result<usize, Gone> {
        self.ask(|reply| Command::MessagesPending { reply }).await
    }

    pub(crate) async fn send_message(
        &self,
        addressee: String,
        text: MessageText,
    ) -> Result<Result<String, ReceiveOnly>, Gone> {
        self.ask(|reply| Command::SendMessage { addressee, text, reply }).await
    }

    pub(crate) async fn kill_object(&self, name: String) -> Result<bool, Gone> {
        let killed = self.ask(|reply| Command::KillObject { name: name.clone(), reply }).await;
        if killed == Ok(true) {
            self.record_killed(&name);
        }
        killed
    }

    fn record_killed(&self, name: &str) {
        if let Some(path) = &self.killed
            && let Err(e) = aprsd::killed::record(path, name)
        {
            tracing::warn!("object {name} killed, but not recorded in {}: {e}", path.display());
        }
    }

    pub(crate) async fn fix(&self, fix: aprsd::gps::Fix) -> Result<(), Gone> {
        self.tx.send(Command::Fix(fix)).await.map_err(|_| Gone)
    }

    pub(crate) async fn heard(&self, observed: Box<Observed>) -> Result<(), Gone> {
        self.tx.send(Command::Heard(observed)).await.map_err(|_| Gone)
    }

    /// Returns a channel for lines received from APRS-IS, which are
    /// forwarded to the task as commands.
    pub(crate) fn is_lines(&self) -> mpsc::Sender<Bytes> {
        let (tx, mut rx) = mpsc::channel::<Bytes>(COMMANDS);
        let commands = self.tx.clone();
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if commands.send(Command::IsLine(line)).await.is_err() {
                    break;
                }
            }
        });
        tx
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, Handle};

    #[tokio::test]
    async fn an_object_killed_is_recorded_in_the_killed_objects_file() {
        let (tx, mut commands) = tokio::sync::mpsc::channel(1);
        tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                if let Command::KillObject { name, reply } = command {
                    let _ = reply.send(name == "LEMFEST");
                }
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("killed");
        let handle = Handle::new(tx, Some(path.clone()));
        assert_eq!(handle.kill_object("NOSUCH".into()).await, Ok(false));
        assert_eq!(handle.kill_object("LEMFEST".into()).await, Ok(true));
        assert_eq!(
            aprsd::killed::load(&path).unwrap(),
            std::collections::HashSet::from(["LEMFEST".to_owned()])
        );
    }
}
