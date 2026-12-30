// SPDX-License-Identifier: ISC

use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use tokio::sync::mpsc;
use tonic::Streaming;

use super::{Error, Gone, Handle, retrying};
use crate::monitor::wire::{Event, Watch};

const EVENTS: usize = 64;

pub struct Monitor {
    events: mpsc::Receiver<Event>,
}

struct Watching {
    handle: Handle,
    watch: Watch,
    seen: mpsc::Sender<Event>,
}

impl Handle {
    pub async fn monitor(&self, watch: Watch) -> Result<Monitor, Error> {
        let (seen, events) = mpsc::channel(EVENTS);
        let watching = Watching { handle: self.clone(), watch, seen };
        let opened = watching.open().await?;
        tokio::spawn(watching.run(opened));
        Ok(Monitor { events })
    }
}

impl Monitor {
    pub async fn next(&mut self) -> Option<Event> {
        self.events.recv().await
    }
}

impl Watching {
    async fn open(&self) -> Result<Streaming<v1::MonitorEvent>, Error> {
        let (_, events) = self
            .handle
            .ask(|line| {
                let request = v1::MonitorRequest::from(self.watch.clone());
                async move { PacketClient::new(line).monitor(request).await }
            })
            .await?;
        Ok(events)
    }

    async fn run(self, events: Streaming<v1::MonitorEvent>) {
        tokio::select! {
            () = self.follow(events) => {}
            () = self.seen.closed() => {}
        }
    }

    async fn follow(&self, events: Streaming<v1::MonitorEvent>) {
        let mut backoff = retrying();
        let mut opened = Ok(events);
        loop {
            match opened {
                Ok(events) => {
                    if self.pass_on(events).await {
                        backoff.reset();
                    }
                }
                Err(Error::Gone(Gone::Ended)) => return,
                Err(why) => ::log::debug!("monitoring again: {why}"),
            }
            tokio::time::sleep(backoff.wait()).await;
            opened = self.open().await;
        }
    }

    async fn pass_on(&self, mut events: Streaming<v1::MonitorEvent>) -> bool {
        let mut any = false;
        while let Ok(Some(event)) = events.message().await {
            any = true;
            match Event::try_from(event) {
                Ok(event) => {
                    let _ = self.seen.send(event).await;
                }
                Err(why) => ::log::warn!("a monitored frame is malformed: {why}"),
            }
        }
        any
    }
}
