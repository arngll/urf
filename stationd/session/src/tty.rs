// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use urf::circuit::{self, Circuit, Reader, Received, Sender, Size, loss_shown, reset_shown};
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
    pub resets: watch::Receiver<u64>,
    pub hearing: AbortHandle,
}

pub fn attach(circuit: Circuit, terminal: Terminal) -> Attachment {
    let (sender, reader) = circuit.split();
    let (tty_reader, writer, feed) =
        urf_term::spawn(terminal.config, Network::new(sender.clone(), terminal.hold));
    let hung_up = CancellationToken::new();
    let (reset, resets) = watch::channel(0);
    let hearing =
        tokio::spawn(heard(reader, feed, sender.clone(), writer.clone(), hung_up.clone(), reset))
            .abort_handle();
    Attachment { reader: tty_reader, writer, sender, hung_up, resets, hearing }
}

async fn heard(
    mut reader: Box<dyn Reader>,
    feed: mpsc::Sender<Bytes>,
    circuit: Sender,
    writer: TtyWriter,
    hung_up: CancellationToken,
    resets: watch::Sender<u64>,
) {
    loop {
        let received = reader.recv().await;
        if matches!(received, Received::Reset(_) | Received::Lost(_))
            && circuit.unless_given_up(is_raw(&writer)).await == Some(true)
        {
            circuit.disconnect();
            break;
        }
        match received {
            Received::Data(data) => {
                if !matches!(circuit.unless_given_up(feed.send(data)).await, Some(Ok(()))) {
                    break;
                }
            }
            Received::Terminal(circuit::Terminal::LocalEcho(local)) => {
                let echo = (!local).then_some(EchoPolicy::Character);
                let _ = writer.set_echo(echo).await;
            }
            Received::Reset(reset) => {
                resets.send_modify(|heard| *heard += 1);
                circuit.unless_given_up(show(&writer, reset_shown(reset))).await;
            }
            Received::Lost(loss) => {
                circuit.unless_given_up(show(&writer, loss_shown(loss))).await;
            }
            Received::Terminal(_) => {}
            Received::Closed(_) => break,
        }
    }
    hung_up.cancel();
}

async fn is_raw(writer: &TtyWriter) -> bool {
    writer.settings().await.is_ok_and(|settings| settings.mode == Mode::Raw)
}

async fn show(writer: &TtyWriter, line: String) {
    let _ = writer.write_str(&(line + "\n")).await;
}

#[cfg(test)]
mod tests;
