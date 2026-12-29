// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast;
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use stationd_session::{station_socket, tty};
use urf::circuit::{Outbound, Sender};
use urf::monitor::wire::Event;
use urf::packetd::{Protocol as Packetd, handed};
use urf::retry::Backoff;
use urf::stationd::Socket;
use urf::transport::Protocol;
use urf_term::{Mode, Tty, TtyWriter};
use userd_client::sessions::{FIRST_WAIT, LONGEST_WAIT, Seat};

use crate::session::{Call, CallersCircuit, State};

const GRACE: Duration = Duration::from_secs(5);

pub(crate) struct Terminal {
    pub(crate) tty: Tty,
    pub(crate) line: Line,
    pub(crate) outbound: Option<Arc<dyn Outbound>>,
    pub(crate) call: Option<Call>,
    pub(crate) circuit: Option<CallersCircuit>,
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
}

pub(crate) async fn handed(
    hold: Duration,
    monitor: broadcast::Sender<Event>,
) -> anyhow::Result<Terminal> {
    let connection = urf::stationd::handed_connection()?;
    let handed::Call { info, circuit, link, protocol, .. } =
        handed::Call::answer(connection, monitor).await?;
    let outbound = circuit.outbound();
    let tty::Attachment { reader, writer, sender, hung_up, resets, hearing } =
        tty::attach(circuit, tty::Terminal::radio(hold));
    Ok(Terminal {
        tty: Tty::new(reader, writer),
        circuit: Some(CallersCircuit::new(sender.clone(), resets)),
        line: Line::Circuit(Carried { sender, hearing, hung_up }),
        outbound,
        protocol: info.protocol,
        call: Some(Call::new(&info, link)),
        packet: protocol,
    })
}

pub(crate) async fn relayed(
    socket: &Socket,
    mode: Mode,
    protocol: Protocol,
    monitor: broadcast::Sender<Event>,
) -> Terminal {
    let control = station_socket::tty::Tty::new(socket.channel());
    let tty = urf_term::remote::spawn(tokio::io::stdin(), tokio::io::stdout(), control, mode);
    let packet = Packetd::found_by(&socket.lookup(), monitor).await.unwrap_or_else(|e| {
        log::info!("cannot find packetd, so this session places no calls: {e}");
        Packetd::none()
    });
    Terminal {
        tty,
        line: Line::Relayed,
        outbound: None,
        call: None,
        circuit: None,
        protocol,
        packet,
    }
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

    pub(crate) async fn hang_up(self, tty: &Tty, state: &mut State) {
        let ended = match self {
            Self::Relayed => state.drain(tty).await.map(drop),
            Self::Circuit(Carried { sender, hearing, .. }) => {
                state.touch();
                let output = state.circuit_output();
                let leaving = async {
                    let flushed = tty.writer().flush().await;
                    hearing.abort();
                    sender.leave().await;
                    flushed
                };
                state.unless_idle(output, leaving).await
            }
        };
        if let Err(stopped) = ended {
            log::info!("hung up on {} with output they had not taken: {stopped}", state.id);
        }
    }
}

async fn long_after(hung_up: &CancellationToken) {
    hung_up.cancelled().await;
    tokio::time::sleep(GRACE).await;
}

async fn hear(seat: Seat, writer: TtyWriter) {
    let writer = &writer;
    let what = format!("hearing what session {} is told", seat.number());
    let mut backoff = Backoff::doubling(FIRST_WAIT, LONGEST_WAIT);
    loop {
        let mut told = backoff.until_ok(&what, || seat.hear()).await;
        backoff.reset();
        told.show(|text| async move {
            writer.write_text(Vec::from(text).into()).await.is_ok() && writer.flush().await.is_ok()
        })
        .await;
        drop(told);
        tokio::time::sleep(backoff.wait()).await;
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use tokio::time::Instant;
    use urf::circuit::{Circuit, IdleLimit, Received, pair};
    use urf_term::{Applied, Change, EchoPolicy, Error};

    use super::*;
    use crate::test_util::{OnePacketEvery, test_state, within_an_hour};

    const IDLE_LIMIT: Duration = Duration::from_secs(300);

    struct Called {
        tty: Tty,
        line: Line,
        far: Circuit,
    }

    fn called() -> Called {
        let (ours, far) = pair(4);
        let tty::Attachment { reader, writer, sender, hung_up, hearing, .. } =
            tty::attach(ours, tty::Terminal::radio(Duration::ZERO));
        let line = Line::Circuit(Carried { sender, hearing, hung_up });
        Called { tty: Tty::new(reader, writer), line, far }
    }

    fn state_with(outbound: Option<OnePacketEvery>) -> State {
        let outbound = outbound.map(|outbound| Arc::new(outbound) as Arc<dyn Outbound>);
        let mut state = test_state().carried_by(outbound);
        state.idle_limit = IdleLimit::After(IDLE_LIMIT);
        state
    }

    struct Stalled;

    impl urf_term::remote::Control for Stalled {
        async fn apply(&mut self, _: Change, _: u64) -> Result<Applied, Error> {
            Err(Error::Disconnected)
        }

        async fn drain(&mut self, _: u64) -> Result<(), Error> {
            std::future::pending().await
        }

        async fn echo(&mut self) -> Result<Option<EchoPolicy>, Error> {
            Ok(None)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_relayed_session_whose_caller_has_stalled_ends_at_the_idle_limit() {
        let (_parent, ours) = tokio::io::duplex(64);
        let (input, output) = tokio::io::split(ours);
        let tty = urf_term::remote::spawn(input, output, Stalled, Mode::Cooked);
        let mut state = state_with(None);
        let began = Instant::now();
        within_an_hour(Line::Relayed.hang_up(&tty, &mut state)).await;
        assert_eq!(began.elapsed().as_secs(), 300);
    }

    async fn heard_by(mut far: Circuit) -> Vec<Bytes> {
        let mut heard = Vec::new();
        while let Received::Data(data) = far.recv().await {
            heard.push(data);
        }
        heard
    }

    fn a_packet_a_minute_for_ten_minutes() -> OnePacketEvery {
        OnePacketEvery { interval: Duration::from_secs(60), packets: 10, began: Instant::now() }
    }

    fn stuck() -> OnePacketEvery {
        OnePacketEvery { interval: Duration::from_secs(86_400), packets: 10, began: Instant::now() }
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_who_has_acknowledged_nothing_is_left_to_packetd_at_once() {
        let Called { mut tty, line, far } = called();
        let mut state = state_with(Some(stuck()));
        let heard = tokio::spawn(heard_by(far));
        tty.send("73 de N7LEM\n").await.unwrap();
        let began = Instant::now();
        within_an_hour(line.hang_up(&tty, &mut state)).await;
        assert_eq!(began.elapsed().as_secs(), 0);
        assert_eq!(heard.await.unwrap(), [&b"73 de N7LEM\r"[..]]);
    }

    #[tokio::test(start_paused = true)]
    async fn output_that_packetd_has_yet_to_take_is_waited_for_while_the_caller_takes_what_it_has()
    {
        let Called { mut tty, line, far } = called();
        let mut state = state_with(Some(a_packet_a_minute_for_ten_minutes()));
        let heard = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(600)).await;
            heard_by(far).await
        });
        tty.send("73 de N7LEM\n").await.unwrap();
        let began = Instant::now();
        within_an_hour(line.hang_up(&tty, &mut state)).await;
        assert_eq!(began.elapsed().as_secs(), 600);
        assert_eq!(heard.await.unwrap(), [&b"73 de N7LEM\r"[..]]);
    }

    #[tokio::test(start_paused = true)]
    async fn output_that_packetd_does_not_take_is_waited_for_until_the_idle_limit() {
        let Called { mut tty, line, far: _far } = called();
        let mut state = state_with(Some(stuck()));
        tokio::time::sleep(IDLE_LIMIT).await;
        tty.send("Timeout\n").await.unwrap();
        let began = Instant::now();
        within_an_hour(line.hang_up(&tty, &mut state)).await;
        assert_eq!(began.elapsed().as_secs(), 300);
    }
}
