// SPDX-License-Identifier: ISC

//! packetd, spoken to directly over its session interface: a TNC
//! places a call.  Nothing else of the interface is needed.

use std::fmt;
use std::num::NonZeroU16;

use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use urf::packet;
use urf::types::{port, station};
use urf::wire::ax25::{self, ClientPid};
use urf::wire::calls::{Ax25, Cause};
use urf::wire::monitor::{Ax25Filter, Direction, Watch, Watched};
use urf::wire::{Bounded, Settings};

use crate::path::Path;

/// How much a circuit holds in either direction before it waits.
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

impl TryFrom<&str> for Paclen {
    type Error = ();

    fn try_from(text: &str) -> Result<Self, ()> {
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
    #[error("packetd is out of reach: {0}")]
    OutOfReach(String),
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
            packet::NotConnected::Failed(Cause::Protocol(ax25::NotConnected::Refused)) => {
                Self::Busy(why.to_string())
            }
            packet::NotConnected::Failed(_) => Self::Failed(why.to_string()),
        }
    }
}

pub(crate) type Client = packet::Handle;

const FIRST_RETRY: std::time::Duration = std::time::Duration::from_millis(100);
const LONGEST_RETRY: std::time::Duration = std::time::Duration::from_secs(30);

pub(crate) async fn dial(address: &urf::dial::Address) -> Client {
    urf::retry::Backoff::doubling(FIRST_RETRY, LONGEST_RETRY)
        .until_ok("packetd is out of reach", || attach(address))
        .await
}

async fn attach(address: &urf::dial::Address) -> Result<Client, Error> {
    let channel =
        urf::dial::dial(address).await.map_err(|why| Error::OutOfReach(why.to_string()))?;
    Ok(Client::register(channel).await?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Outstanding {
    pub(crate) unsent: u32,
    pub(crate) unacked: u32,
    pub(crate) tries: u32,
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
    paclen: u32,
}

impl Uplink {
    pub(crate) async fn send(&self, data: Vec<u8>) {
        let _ = self.writer.write(data.into(), self.paclen).await;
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

fn asked(port: &str, path: &Path, paclen: Option<Paclen>) -> Result<ax25::Dial, Error> {
    let paclen = paclen.and_then(|paclen| Bounded::new(paclen.into())).map(ax25::Setting::Paclen);
    Ok(ax25::Dial {
        destination: path.dst,
        ssid: None,
        via: path.via.clone(),
        port: Some(port::Name::parse(port)?),
        mode: None,
        options: Settings::new(paclen.into_iter().collect())
            .map_err(|why| Error::Failed(why.to_string()))?,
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
    let name = ax25::Name { station: from.into(), ports: dial.port.iter().cloned().collect() };
    let dialing = client.dial::<Ax25>(name, dial).await?;
    let mut placed = dialing.connected().await?;
    let ax25::Established { remote, ref effective, .. } = *placed.established();
    let up = Uplink { writer: placed.writer(), paclen: effective.paclen };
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
        packet::Received::Qualified(never) => match never {},
        packet::Received::Reset(why) => Event::Reset(why.to_string()),
        packet::Received::Lost { cause, bytes: Some(bytes) } => {
            Event::Lost(format!("{cause}: {bytes} bytes"))
        }
        packet::Received::Lost { cause, bytes: None } => Event::Lost(cause.to_string()),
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
    let ui = ax25::Send {
        port: port::Name::parse(port)?,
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
        ports: vec![port::Name::parse(port)?],
        directions: vec![Direction::Received, Direction::Transmitted],
        ax25: Some(Ax25Filter::default()),
        arngll: None,
    };
    Ok(client.monitor(watch).await?)
}

#[cfg(test)]
mod tests {
    use urf::wire::Local;

    use super::*;

    #[tokio::test]
    async fn the_emulator_attaches_to_a_packetd_that_starts_after_it() {
        let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = reserved.local_addr().unwrap();
        drop(reserved);
        let dialling = tokio::spawn(async move { dial(&at.into()).await });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!dialling.is_finished());
        let listener = tokio::net::TcpListener::bind(at).await.unwrap();
        packet::double::serve_on(packet::double::Double::default(), listener);
        let client = tokio::time::timeout(std::time::Duration::from_secs(10), dialling)
            .await
            .expect("the emulator attached once packetd started")
            .unwrap();
        let ports = client.ports().await.unwrap().into_iter().map(|port| port.name);
        assert_eq!(
            ports.collect::<Vec<_>>(),
            [port::Name::parse("vhf").unwrap(), port::Name::local()]
        );
    }

    #[test]
    fn a_call_goes_by_the_path_typed_at_the_tncs_paclen() {
        let path = Path::try_from("W1AW VIA N1CALL").unwrap();
        let id = |call| station::Id::parse(call).unwrap();
        let paclen = Paclen::try_from("128").unwrap();
        assert_eq!(
            asked("vhf", &path, Some(paclen)).unwrap(),
            ax25::Dial {
                destination: id("W1AW"),
                ssid: None,
                via: ax25::Path::new(vec![id("N1CALL")]).unwrap(),
                port: Some(port::Name::parse("vhf").unwrap()),
                mode: None,
                options: Settings::new(vec![ax25::Setting::Paclen(Bounded::new(128).unwrap())])
                    .unwrap(),
            }
        );
        assert_eq!(asked("vhf", &path, None).unwrap().options, Settings::default());
    }

    #[test]
    fn a_station_that_refuses_is_busy_and_one_that_does_not_answer_is_not() {
        let failed = |why| {
            Error::from(packet::NotConnected::<Ax25>::Failed(Cause::Protocol(why))).to_string()
        };
        assert_eq!(failed(ax25::NotConnected::Refused), "the far end is busy: busy");
        assert_eq!(failed(ax25::NotConnected::TimedOut), "the call failed: timed out");
    }

    #[test]
    fn a_circuit_says_its_data_its_resets_and_its_close() {
        use packet::{Closed, Received};
        assert_eq!(
            event_of(Received::Packet(b"hi\r".to_vec().into())),
            Event::Data(b"hi\r".to_vec())
        );
        assert_eq!(
            event_of(Received::Reset(ax25::Restarted::Remote)),
            Event::Reset("by remote".into())
        );
        assert_eq!(
            event_of(Received::Lost { cause: Cause::Local(Local::Detached), bytes: Some(3) }),
            Event::Lost("detached: 3 bytes".into())
        );
        assert_eq!(
            event_of(Received::Closed(Closed::Ended(Cause::Protocol(ax25::Ended::Disconnected)))),
            Event::Closed("disconnected".into())
        );
    }
}
