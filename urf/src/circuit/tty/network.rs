// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::circuit;
use crate::circuit::Terminal;
use urf_term::{Error, Mode, NetworkHandle};

const QUEUE: usize = 4;
const MOST_HELD: usize = 4096;

enum Output {
    Write(Bytes),
    Flush(oneshot::Sender<()>),
    Mode(Mode),
}

pub(super) struct Network {
    output: mpsc::Sender<Output>,
}

impl Network {
    pub(super) fn new(sender: circuit::Sender, hold: Duration) -> Self {
        let (output, queued) = mpsc::channel(QUEUE);
        let held = Held { sender, hold, bytes: BytesMut::new(), due: None };
        tokio::spawn(held.run(queued));
        Self { output }
    }
}

impl NetworkHandle for Network {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.output.send(Output::Write(Bytes::copy_from_slice(data))).await;
    }

    async fn flush(&mut self) -> Result<(), Error> {
        let (done, flushed) = oneshot::channel();
        self.output.send(Output::Flush(done)).await.map_err(|_| Error::Disconnected)?;
        flushed.await.map_err(|_| Error::Disconnected)
    }

    async fn set_mode(&mut self, mode: Mode) {
        let _ = self.output.send(Output::Mode(mode)).await;
    }
}

struct Held {
    sender: circuit::Sender,
    hold: Duration,
    bytes: BytesMut,
    due: Option<Instant>,
}

impl Held {
    async fn run(mut self, mut queued: mpsc::Receiver<Output>) {
        loop {
            tokio::select! {
                biased;
                () = wait_until(self.due) => self.send().await,
                output = queued.recv() => match output {
                    Some(output) => self.take(output).await,
                    None => break,
                },
            }
        }
        self.send().await;
    }

    async fn take(&mut self, output: Output) {
        match output {
            Output::Write(data) => self.write(&data).await,
            Output::Flush(done) => {
                self.send().await;
                if !self.sender.is_closed() {
                    let _ = done.send(());
                }
            }
            Output::Mode(mode) => {
                self.send().await;
                let _ = self.sender.set_terminal(Terminal::Binary(mode == Mode::Raw)).await;
            }
        }
    }

    async fn write(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
        if self.hold.is_zero() || self.bytes.len() >= MOST_HELD {
            self.send().await;
        } else if self.due.is_none() {
            self.due = Some(Instant::now() + self.hold);
        }
    }

    async fn send(&mut self) {
        self.due = None;
        if !self.bytes.is_empty() {
            let _ = self.sender.send(self.bytes.split().freeze()).await;
        }
    }
}

async fn wait_until(due: Option<Instant>) {
    match due {
        Some(due) => tokio::time::sleep_until(due).await,
        None => std::future::pending().await,
    }
}
