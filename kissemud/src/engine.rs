// SPDX-License-Identifier: ISC

//! The engine, spoken to directly over its session interface: a TNC
//! places a call with `Connect`.  Nothing else of the interface is
//! needed.

use std::fmt;
use std::num::NonZeroU16;

use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use urf::types::station;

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
    #[error("the engine refused: {0}")]
    Refused(String),
    #[error("the call failed: {0}")]
    Failed(String),
    #[error("the far end is busy: {0}")]
    Busy(String),
}

pub(crate) type Client = urf::packet::Handle;

const FIRST_RETRY: std::time::Duration = std::time::Duration::from_millis(100);
const LONGEST_RETRY: std::time::Duration = std::time::Duration::from_secs(30);

pub(crate) async fn dial(address: &urf::dial::Address) -> Client {
    urf::retry::Backoff::doubling(FIRST_RETRY, LONGEST_RETRY)
        .until_ok("packetd is out of reach", || attach(address))
        .await
}

async fn attach(address: &urf::dial::Address) -> Result<Client, Error> {
    let channel = urf::dial::dial(address).await.map_err(|e| Error::Refused(e.to_string()))?;
    urf::packet::Handle::register(channel).await.map_err(|e| Error::Refused(e.to_string()))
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

pub(crate) struct Uplink(urf::packet::Writer);

impl Uplink {
    pub(crate) async fn send(&self, data: Vec<u8>) {
        let _ = self.0.send(data.into()).await;
    }

    pub(crate) async fn disconnect(&self) {
        self.0.disconnect().await;
    }
}

pub(crate) struct Circuit {
    pub(crate) remote: station::Id,
    pub(crate) up: Uplink,
    pub(crate) events: ReceiverStream<Event>,
}

pub(crate) async fn call(
    client: &Client,
    port: &str,
    from: &station::Id,
    path: &Path,
    _paclen: Option<Paclen>,
) -> Result<Circuit, Error> {
    let port = urf::types::port::Name::parse(port).map_err(|e| Error::Failed(e.to_string()))?;
    let to = urf::packet::Connect::Ax25 {
        destination: path.dst,
        source: *from,
        via: path.via.clone(),
        port: Some(port),
    };
    let mut placed = client.connect(to).await.map_err(|e| Error::Refused(e.to_string()))?;
    let established = placed.established().await.map_err(|why| match why {
        urf::packet::NotEstablished::Failed(urf::packet::ConnectFailed::Ax25(
            urf::packet::failed::Ax25::Refused,
        )) => Error::Busy(why.to_string()),
        _ => Error::Failed(why.to_string()),
    })?;
    let urf::packet::Ends::Ax25 { remote, .. } = established.ends else {
        return Err(Error::Failed("the far end is not an AX.25 station".to_owned()));
    };
    let up = Uplink(placed.writer());
    let (events_tx, events) = mpsc::channel(QUEUE);
    tokio::spawn(async move {
        loop {
            let Some(event) = event_of(placed.recv().await) else {
                continue;
            };
            let over = matches!(event, Event::Closed(_));
            if events_tx.send(event).await.is_err() || over {
                break;
            }
        }
    });
    Ok(Circuit { remote, up, events: ReceiverStream::new(events) })
}

fn event_of(event: urf::types::circuit::Received) -> Option<Event> {
    use urf::types::circuit::Received;
    Some(match event {
        Received::Data(data) => Event::Data(data.to_vec()),
        Received::Reset(reset) => Event::Reset(reset.to_string()),
        Received::Lost(loss) => Event::Lost(loss.to_string()),
        Received::Closed(closed) => Event::Closed(closed.to_string()),
        Received::Terminal(_) => return None,
    })
}

pub(crate) async fn send_ui(
    client: &Client,
    port: &str,
    src: &station::Id,
    path: &Path,
    data: &[u8],
) -> Result<(), Error> {
    let port = urf::types::port::Name::parse(port).map_err(|e| Error::Failed(e.to_string()))?;
    let bind = client
        .bind(port, urf::packet::Bound::Ax25 { address: *src, pids: Vec::new() })
        .await
        .map_err(|e| Error::Refused(e.to_string()))?;
    let pid = urf::packet::ClientPid::try_from(0xF0).map_err(|e| Error::Failed(e.to_string()))?;
    bind.send_ui(path.dst, &path.via, pid, data.to_vec().into())
        .await
        .map(|_| ())
        .map_err(|e| Error::Refused(e.to_string()))
}

pub(crate) async fn monitor(client: &Client, port: &str) -> Result<urf::packet::Monitor, Error> {
    let port = urf::types::port::Name::parse(port).map_err(|e| Error::Failed(e.to_string()))?;
    client.monitor(vec![port]).await.map_err(|e| Error::Refused(e.to_string()))
}

#[cfg(test)]
mod tests {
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
        urf::packet::double::serve_on(urf::packet::double::Double::default(), listener);
        let client = tokio::time::timeout(std::time::Duration::from_secs(10), dialling)
            .await
            .expect("the emulator attached once packetd started")
            .unwrap();
        assert_eq!(client.ports().await.unwrap(), [urf::types::port::Name::parse("vhf").unwrap()]);
    }

    #[test]
    fn a_circuit_says_its_data_its_resets_and_its_close() {
        use urf::types::circuit::{
            Close, Loss, LossReason, Received, Reset, ResetReason, Terminal,
        };
        assert_eq!(
            event_of(Received::Data(b"hi\r".to_vec().into())),
            Some(Event::Data(b"hi\r".to_vec()))
        );
        let reset = Reset { reason: ResetReason::Remote, detail: String::new() };
        assert_eq!(event_of(Received::Reset(reset)), Some(Event::Reset("by remote".into())));
        let loss = Loss { reason: LossReason::Detached, detail: "3 bytes".into() };
        assert_eq!(
            event_of(Received::Lost(loss)),
            Some(Event::Lost("lost while detached: 3 bytes".into()))
        );
        assert_eq!(
            event_of(Received::Closed(Close::normal())),
            Some(Event::Closed("by remote".into()))
        );
        assert_eq!(event_of(Received::Terminal(Terminal::Binary(true))), None);
    }
}
