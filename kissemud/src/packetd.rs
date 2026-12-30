// SPDX-License-Identifier: ISC

//! The client side of packetd's session interface: placing calls,
//! sending UI frames and monitoring a port.

use std::fmt;
use std::iter;
use std::num::NonZeroU16;
use std::str::FromStr;

use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use urf::ax25;
use urf::ax25::wire::ClientPid;
use urf::monitor::wire::{Ax25Filter, Direction, Watch, Watched};
use urf::packet;
use urf::packet::calls::{Ax25, Cause, Figures};
use urf::packet::wire::{Bounded, Setting as _, Settings};
use urf::port;
use urf::station;

use crate::path::Path;

/// The number of received events queued for the emulator before the task
/// that reads the circuit waits.
const QUEUE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Paclen(NonZeroU16);

impl Paclen {
    const MAX: u16 = 256;

    pub(crate) fn get(self) -> usize {
        usize::from(self.0.get())
    }
}

impl Default for Paclen {
    fn default() -> Self {
        Self(NonZeroU16::new(236).unwrap())
    }
}

impl FromStr for Paclen {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        match text.parse::<u16>() {
            Ok(0) => Ok(Self(NonZeroU16::new(Self::MAX).unwrap())),
            Ok(n) if n < Self::MAX => Ok(Self(NonZeroU16::new(n).unwrap())),
            _ => Err(()),
        }
    }
}

impl fmt::Display for Paclen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.get() == Self::MAX { f.write_str("0") } else { self.0.fmt(f) }
    }
}

impl From<Paclen> for u32 {
    fn from(paclen: Paclen) -> Self {
        u32::from(paclen.0.get())
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("packetd refused: {0}")]
    Refused(#[from] packet::Error),
    #[error("the call failed: {0}")]
    Failed(String),
    #[error("the far end is busy: {0}")]
    Busy(String),
}

impl From<port::NameError> for Error {
    fn from(why: port::NameError) -> Self {
        Self::Failed(why.to_string())
    }
}

impl From<packet::NotConnected<Ax25>> for Error {
    fn from(why: packet::NotConnected<Ax25>) -> Self {
        match why {
            packet::NotConnected::Error(why) => Self::Refused(why),
            packet::NotConnected::Failed(Cause::Protocol(ax25::wire::NotConnected::Refused)) => {
                Self::Busy(why.to_string())
            }
            packet::NotConnected::Failed(_) => Self::Failed(why.to_string()),
        }
    }
}

pub(crate) type Client = packet::Handle;

pub(crate) async fn dial(address: &urf::dial::Address) -> Client {
    Client::attach(urf::dial::dial_lazy(address)).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Outstanding {
    pub(crate) unsent: u32,
    pub(crate) unacked: u32,
    pub(crate) sent_again: u64,
}

impl From<Figures> for Outstanding {
    fn from(figures: Figures) -> Self {
        Self {
            unsent: figures.unsent,
            unacked: figures.unacknowledged,
            sent_again: figures.retransmissions,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Data(Vec<u8>),
    Reset(String),
    Lost(String),
    Closed(String),
}

pub(crate) struct Uplink {
    writer: packet::Writer<Ax25>,
}

impl Uplink {
    pub(crate) async fn send(&self, data: Vec<u8>) {
        if self.writer.send(data.into()).await.is_ok() {
            let _ = self.writer.flush().await;
        }
    }

    pub(crate) async fn outstanding(&self) -> Result<Outstanding, Error> {
        Ok(self.writer.status().await?.figures.into())
    }

    pub(crate) async fn disconnect(&self) {
        self.writer.disconnect(None).await;
    }
}

pub(crate) struct Circuit {
    pub(crate) remote: station::Id,
    pub(crate) up: Uplink,
    pub(crate) events: ReceiverStream<Event>,
}

fn asked(port: &str, path: &Path, paclen: Option<Paclen>) -> Result<ax25::wire::Dial, Error> {
    let paclen =
        paclen.and_then(|paclen| Bounded::new(paclen.into())).map(ax25::wire::Setting::Paclen);
    let options = iter::once(ax25::wire::Setting::STREAM).chain(paclen).collect();
    Ok(ax25::wire::Dial {
        destination: path.dst,
        ssid: None,
        via: path.via.clone(),
        port: Some(port.parse::<port::Name>()?),
        mode: None,
        options: Settings::new(options).map_err(|why| Error::Failed(why.to_string()))?,
        behalf: None,
    })
}

pub(crate) async fn call(
    client: &Client,
    port: &str,
    from: station::Id,
    path: &Path,
    paclen: Option<Paclen>,
) -> Result<Circuit, Error> {
    let dial = asked(port, path, paclen)?;
    let name = ax25::wire::Name::new(from.into(), dial.port.iter().cloned().collect());
    let dialing = client.dial::<Ax25>(name, dial).await?;
    let mut placed = dialing.connected().await?;
    let remote = placed.established().remote;
    let up = Uplink { writer: placed.writer() };
    let (events_tx, events) = mpsc::channel(QUEUE);
    tokio::spawn(async move {
        loop {
            let event = event_of(placed.recv().await);
            let over = matches!(event, Event::Closed(_));
            if events_tx.send(event).await.is_err() || over {
                break;
            }
        }
    });
    Ok(Circuit { remote, up, events: ReceiverStream::new(events) })
}

fn event_of(received: packet::Received<Ax25>) -> Event {
    match received {
        packet::Received::Packet(data) => Event::Data(data.to_vec()),
        packet::Received::Under(packet) => Event::Data(packet.data.to_vec()),
        packet::Received::Qualified(never)
        | packet::Received::Interrupt(never)
        | packet::Received::Through(never) => match never {},
        packet::Received::Reset(why) => Event::Reset(why.to_string()),
        packet::Received::Lost(why) => Event::Lost(why.to_string()),
        packet::Received::Dropped(count) => Event::Lost(format!("{count} packets dropped")),
        packet::Received::Closed(why) => Event::Closed(why.to_string()),
    }
}

pub(crate) async fn send_ui(
    client: &Client,
    port: &str,
    src: station::Id,
    path: &Path,
    data: &[u8],
) -> Result<(), Error> {
    let ui = ax25::wire::Send {
        port: port.parse::<port::Name>()?,
        source: src,
        destination: path.dst,
        via: path.via.clone(),
        pid: ClientPid::TEXT,
        info: data.to_vec().into(),
        mode: None,
    };
    Ok(client.send(ui).await?)
}

pub(crate) async fn monitor(client: &Client, port: &str) -> Result<packet::Monitor, Error> {
    let watch = Watch {
        watched: Watched::Frames,
        ports: vec![port.parse::<port::Name>()?],
        directions: vec![Direction::Received, Direction::Transmitted],
        ax25: Some(Ax25Filter::default()),
        arngll: None,
    };
    Ok(client.monitor(watch).await?)
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn a_call_is_a_stream_by_the_path_typed_at_the_tncs_paclen() {
        let path = "W1AW VIA N1CALL".parse::<Path>().unwrap();
        let id = |call: &str| call.parse::<station::Id>().unwrap();
        let paclen = "128".parse::<Paclen>().unwrap();
        assert_eq!(
            asked("vhf", &path, Some(paclen)).unwrap(),
            ax25::wire::Dial {
                destination: id("W1AW"),
                ssid: None,
                via: ax25::wire::Path::new(vec![id("N1CALL")]).unwrap(),
                port: Some("vhf".parse::<port::Name>().unwrap()),
                mode: None,
                options: Settings::new(vec![
                    ax25::wire::Setting::Stream(true),
                    ax25::wire::Setting::Paclen(Bounded::new(128).unwrap()),
                ])
                .unwrap(),
                behalf: None,
            }
        );
        assert_eq!(asked("vhf", &path, None).unwrap().options, Settings::stream());
    }

    #[test]
    fn a_paclen_as_a_number_of_octets_is_the_one_typed_and_0_is_256() {
        let octets = |typed: &str| NonZeroU16::from(typed.parse::<Paclen>().unwrap()).get();
        assert_eq!(octets("1"), 1);
        assert_eq!(octets("128"), 128);
        assert_eq!(octets("0"), 256);
    }

    #[test]
    fn a_station_that_refuses_is_busy_and_one_that_does_not_answer_is_not() {
        let failed = |why| {
            Error::from(packet::NotConnected::<Ax25>::Failed(Cause::Protocol(why))).to_string()
        };
        assert_eq!(failed(ax25::wire::NotConnected::Refused), "the far end is busy: busy");
        assert_eq!(failed(ax25::wire::NotConnected::TimedOut), "the call failed: timed out");
    }

    #[test]
    fn a_circuit_says_its_data_its_resets_and_its_close() {
        use packet::{Closed, Received};
        assert_eq!(
            event_of(Received::Packet(b"hi\r".to_vec().into())),
            Event::Data(b"hi\r".to_vec())
        );
        assert_eq!(
            event_of(Received::Reset(ax25::wire::Restarted::Remote)),
            Event::Reset("by remote".into())
        );
        assert_eq!(
            event_of(Received::Lost(ax25::wire::Lost::Reassembly)),
            Event::Lost("reassembly failed".into())
        );
        assert_eq!(
            event_of(Received::Closed(Closed::Ended(Cause::Protocol(
                ax25::wire::Ended::Disconnected
            )))),
            Event::Closed("disconnected".into())
        );
    }
}
