// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::sync::broadcast;
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use urf::circuit::{Sender, tty};
use urf::packetd::{Protocol as Packetd, handed};
use urf::retry::Backoff;
use urf::stationd::Socket;
use urf::stationd::lookup::Service;
use urf::transport::Protocol;
use urf::wire::monitor::Event;
use urf_term::{Mode, Tty, TtyWriter};
use userd_client::sessions::{Seat, Told};

const GRACE: Duration = Duration::from_secs(5);
const FIRST_WAIT: Duration = Duration::from_millis(100);
const LONGEST_WAIT: Duration = Duration::from_secs(10);

pub(crate) struct Terminal {
    pub(crate) tty: Tty,
    pub(crate) line: Line,
    pub(crate) protocol: Protocol,
    pub(crate) packet: Packetd,
}

pub(crate) enum Line {
    Relayed,
    Circuit(Carried),
}

pub(crate) struct Carried {
    sender: Sender,
    hearing: AbortHandle,
    hung_up: CancellationToken,
    over: CancellationToken,
}

pub(crate) async fn handed(
    hold: Duration,
    monitor: broadcast::Sender<Event>,
) -> anyhow::Result<Terminal> {
    let connection = urf::stationd::handed_connection()?;
    let handed::Call { info, circuit, over, protocol, .. } =
        handed::Call::answer(connection, monitor).await?;
    let tty::Attachment { reader, writer, sender, hung_up, hearing } =
        tty::attach(circuit, tty::Terminal::radio(hold));
    Ok(Terminal {
        tty: Tty::new(reader, writer),
        line: Line::Circuit(Carried { sender, hearing, hung_up, over }),
        protocol: info.protocol,
        packet: protocol,
    })
}

pub(crate) async fn relayed(
    socket: &Socket,
    mode: Mode,
    protocol: Protocol,
    monitor: broadcast::Sender<Event>,
) -> Terminal {
    let tty = urf_term::remote::spawn(tokio::io::stdin(), tokio::io::stdout(), socket.tty(), mode);
    let packet = match socket.lookup().find(Service::Packetd).await {
        Ok(address) => Packetd::attach(&address, monitor),
        Err(e) => {
            log::info!("cannot find packetd, so this session places no calls: {e}");
            Packetd::none()
        }
    };
    Terminal { tty, line: Line::Relayed, protocol, packet }
}

impl Line {
    pub(crate) async fn carry(&self, session: impl Future<Output = ()>) {
        match self {
            Self::Relayed => session.await,
            Self::Circuit(Carried { hung_up, .. }) => tokio::select! {
                () = session => {}
                () = long_after(hung_up) => log::info!("the session outlasted its circuit"),
            },
        }
    }

    pub(crate) fn hears(&self, seat: Seat, writer: TtyWriter, ended: CancellationToken) {
        match self {
            Self::Relayed => {}
            Self::Circuit(_) => {
                tokio::spawn(ended.run_until_cancelled_owned(hear(seat, writer)));
            }
        }
    }

    pub(crate) async fn hang_up(self) {
        match self {
            Self::Relayed => {}
            Self::Circuit(Carried { sender, hearing, over, .. }) => {
                sender.disconnect();
                hearing.abort();
                over.cancelled().await;
            }
        }
    }
}

async fn long_after(hung_up: &CancellationToken) {
    hung_up.cancelled().await;
    tokio::time::sleep(GRACE).await;
}

async fn hear(seat: Seat, writer: TtyWriter) {
    let what = format!("hearing what session {} is told", seat.number());
    let mut backoff = Backoff::doubling(FIRST_WAIT, LONGEST_WAIT);
    loop {
        let told = backoff.until_ok(&what, || seat.hear()).await;
        backoff.reset();
        show(told, &writer).await;
        tokio::time::sleep(backoff.wait()).await;
    }
}

async fn show(mut told: Told, writer: &TtyWriter) {
    loop {
        match told.next().await {
            Ok(Some(text)) => {
                if writer.write_str(&text).await.is_err() || writer.flush().await.is_err() {
                    log::debug!("a session was told something after its terminal had gone");
                }
            }
            Ok(None) => return,
            Err(e) => {
                log::warn!("{e}");
                return;
            }
        }
    }
}
