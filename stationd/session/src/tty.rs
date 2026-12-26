// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use urf::circuit::{self, Circuit, Reader, Received, Sender, Size};
use urf_term::{Charset, Config, EchoPolicy, LineEnding, Mode, TtyReader, TtyWriter};

mod network;

use network::Network;

#[derive(Clone, Copy)]
pub struct Terminal {
    pub config: Config,
    pub hold: Duration,
    pub size: Option<Size>,
}

impl Terminal {
    pub fn radio(hold: Duration) -> Self {
        let config = Config {
            echo: None,
            line_ending: LineEnding::Cr,
            mode: Mode::Cooked,
            charset: Charset::Ascii,
        };
        Self { config, hold, size: None }
    }
}

pub struct Attachment {
    pub reader: TtyReader,
    pub writer: TtyWriter,
    pub sender: Sender,
    pub hung_up: CancellationToken,
    pub hearing: AbortHandle,
}

pub fn attach(circuit: Circuit, terminal: Terminal) -> Attachment {
    let (sender, reader) = circuit.split();
    let (tty_reader, writer, feed) =
        urf_term::spawn(terminal.config, Network::new(sender.clone(), terminal.hold));
    let hung_up = CancellationToken::new();
    let hearing =
        tokio::spawn(heard(reader, feed, sender.clone(), writer.clone(), hung_up.clone()))
            .abort_handle();
    Attachment { reader: tty_reader, writer, sender, hung_up, hearing }
}

async fn heard(
    mut reader: Box<dyn Reader>,
    feed: mpsc::Sender<Bytes>,
    circuit: Sender,
    writer: TtyWriter,
    hung_up: CancellationToken,
) {
    loop {
        match reader.recv().await {
            Ok(Received::Data(data)) => {
                if !matches!(circuit.unless_given_up(feed.send(data)).await, Some(Ok(()))) {
                    break;
                }
            }
            Ok(Received::Terminal(circuit::Terminal::LocalEcho(local))) => {
                let echo = (!local).then_some(EchoPolicy::Character);
                let _ = writer.set_echo(echo).await;
            }
            Ok(Received::Terminal(_) | Received::Reset(_) | Received::Lost(_)) => {}
            Ok(Received::Closed(_)) | Err(_) => break,
        }
    }
    hung_up.cancel();
}

#[cfg(test)]
mod tests;
