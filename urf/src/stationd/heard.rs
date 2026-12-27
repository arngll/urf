// SPDX-License-Identifier: ISC

//! MHeard (heard stations) domain types.
//!
//! An [`Entry`] records a station heard on a given port, including the
//! packet count, last-heard timestamp, optional digipeater path, and
//! metadata from the driver (mode, frequency, locator).
//!
//! The [`Mode`] field matches LinBPQ's `MHDIGI` field semantics —
//! it discriminates how the station was heard, not whether digis
//! were used.

use std::os::unix::net::UnixStream;

use jiff::Timestamp;
use station_api::v1;
use station_api::v1::heard_client::HeardClient;
use tonic::transport::Channel;

use super::Error;
use crate::calls::{Calls, WITHIN};
use crate::dial::Address;
use crate::port;
use crate::station;
use crate::time;

/// How a station was heard.
///
/// Matches LinBPQ's `UpdateMH` mode parameter.  Used as part of
/// the entry key — the same station can appear multiple times
/// with different modes (e.g., heard via packet and connected).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Connected session (`+` in LinBPQ).
    Connected,
    /// Heard on frequency — session-oriented drivers (`!` in LinBPQ).
    Heard,
    /// Packet / AX.25 frame (`.` in LinBPQ).
    Packet,
    /// Monitor only — no connection attempted (` ` in LinBPQ).
    Monitor,
}

impl Mode {
    /// Single-character code matching LinBPQ's display format.
    pub fn as_char(self) -> char {
        match self {
            Self::Connected => '+',
            Self::Heard => '!',
            Self::Packet => '.',
            Self::Monitor => ' ',
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Connected => "conn",
            Self::Heard => "freq",
            Self::Packet => "pkt",
            Self::Monitor => "mon",
        }
    }

    /// Parse from LinBPQ's single-character code.
    pub fn from_char(ch: char) -> Option<Self> {
        match ch {
            '+' => Some(Self::Connected),
            '!' => Some(Self::Heard),
            '.' => Some(Self::Packet),
            ' ' => Some(Self::Monitor),
            _ => None,
        }
    }
}

/// Input for recording a heard station.
///
/// Bundles the parameters for `stationd::mheard::Handle::update` into
/// a single value, avoiding 8-argument function signatures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    /// Source station identifier.
    pub id: station::Id,
    /// The port the station was heard on, by name, if there was one.
    pub port: Option<port::Name>,
    /// How the station was heard.
    pub mode: Mode,
    /// When the station was heard.
    pub timestamp: Timestamp,
    /// Digipeater path (if any).
    pub digis: Vec<station::Id>,
    /// Frequency string (from rig controller).
    pub frequency: Option<String>,
    /// Maidenhead grid locator.
    pub locator: Option<String>,
}

/// A heard-station entry, suitable for display and persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Source station identifier.
    pub id: station::Id,
    /// The port the station was heard on, by name, if there was one.
    pub port: Option<port::Name>,
    /// Number of frames received from this station.
    pub count: u32,
    /// When this station was last heard.
    pub last_heard: Timestamp,
    /// How the station was heard.
    pub mode: Mode,
    /// Digipeater path (if any).
    pub digis: Vec<station::Id>,
    /// Frequency string (from rig controller, e.g. "14.076500").
    pub frequency: Option<String>,
    /// Maidenhead grid locator (up to 6 chars, e.g. "FN20").
    pub locator: Option<String>,
}

impl Entry {
    pub fn port(&self) -> &str {
        self.port.as_deref().unwrap_or("-")
    }
}

impl From<Mode> for v1::HeardMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Connected => Self::Connected,
            Mode::Heard => Self::Heard,
            Mode::Packet => Self::Packet,
            Mode::Monitor => Self::Monitor,
        }
    }
}

impl TryFrom<v1::HeardMode> for Mode {
    type Error = Error;

    fn try_from(mode: v1::HeardMode) -> Result<Self, Error> {
        match mode {
            v1::HeardMode::Unspecified => Err(Error::Malformed("mode")),
            v1::HeardMode::Connected => Ok(Self::Connected),
            v1::HeardMode::Heard => Ok(Self::Heard),
            v1::HeardMode::Packet => Ok(Self::Packet),
            v1::HeardMode::Monitor => Ok(Self::Monitor),
        }
    }
}

impl From<Entry> for v1::HeardStation {
    fn from(entry: Entry) -> Self {
        let Entry { id, port, count, last_heard, mode, digis, frequency, locator } = entry;
        Self {
            id: id.to_string(),
            port: port.map(|port| port.to_string()),
            count,
            last_heard: Some(time::wire_timestamp(last_heard)),
            mode: v1::HeardMode::from(mode).into(),
            digis: digis.iter().map(ToString::to_string).collect(),
            frequency,
            locator,
        }
    }
}

fn read_id(id: &str) -> Result<station::Id, Error> {
    id.parse::<station::Id>().map_err(|_| Error::Malformed("station ID"))
}

impl TryFrom<v1::HeardStation> for Entry {
    type Error = Error;

    fn try_from(station: v1::HeardStation) -> Result<Self, Error> {
        let mode = station.mode().try_into()?;
        let port = station.port.as_deref().map(str::parse::<port::Name>).transpose();
        let last_heard = station.last_heard.ok_or(Error::Malformed("time"))?;
        Ok(Self {
            id: read_id(&station.id)?,
            port: port.map_err(|_| Error::Malformed("port"))?,
            count: station.count,
            last_heard: time::timestamp(&last_heard).map_err(|_| Error::Malformed("time"))?,
            mode,
            digis: station.digis.iter().map(|id| read_id(id)).collect::<Result<_, _>>()?,
            frequency: station.frequency,
            locator: station.locator,
        })
    }
}

#[derive(Clone)]
pub struct List {
    calls: Calls,
    client: HeardClient<Channel>,
}

impl List {
    pub fn at(address: &Address) -> Self {
        Self::calling(Calls::at(address, WITHIN))
    }

    pub fn over(stream: UnixStream) -> std::io::Result<Self> {
        Ok(Self::calling(Calls::over(stream, WITHIN)?))
    }

    fn calling(calls: Calls) -> Self {
        let client = HeardClient::new(calls.channel()).max_decoding_message_size(usize::MAX);
        Self { calls, client }
    }

    pub async fn entries(&self, port: Option<&port::Name>) -> Result<Vec<Entry>, Error> {
        let request = v1::ListHeardRequest { port: port.map(ToString::to_string) };
        let mut client = self.client.clone();
        let reply = self.calls.ask(client.list(request)).await?.into_inner();
        reply.stations.into_iter().map(Entry::try_from).collect()
    }
}
