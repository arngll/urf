// SPDX-License-Identifier: ISC

//! INP3, the Internode Protocol (DB7KG): NET/ROM routing by measured
//! time instead of guessed quality.
//!
//! Two neighbors with a link between them measure it: each sends an
//! RTT message, a NET/ROM Information frame to `L3RTT` with a text
//! block in it, and the other reflects it unchanged, so half the round
//! trip is the link's transport time.  Until the first reflection comes
//! back the interlink is only being established, and nothing else is
//! sent on it.  Routes are then told in RIFs, I-frames whose first
//! byte is 0xFF, each RIP naming a node, the hops to it and the target
//! time in 10 ms, with optional fields (alias, IP address) that are
//! kept as received for propagation.  A target time of 600 s is the
//! horizon: such a route is negative, the node unreachable.
//!
//! The wire formats are LinBPQ's (BPQINP3.c), which is what the network
//! runs: the RTT text is its 236-byte `_RTTMSG` with the four stamps
//! right-aligned in ten columns, the RIF is `BuildRIF`, and an option's
//! length byte counts itself.  The RTT message is an Information
//! frame (opcode 0x05) with circuit 0/0, not the opcode 0x00 family
//! TheNet uses.
//!
//! The probe machine is sans-IO with an injected clock: told the time,
//! it says what to send and when the neighbor is lost.

use std::fmt;
use std::time::{Duration, Instant};

use winnow::combinator::{preceded, repeat, seq, terminated};
use winnow::error::{EmptyError, FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::stream::Stream;
use winnow::{binary, token};

use crate::station::DecodeError;
use crate::wire::{self, Input};
use urf::types::station;

use super::header::NodeAddress;
use urf::types::netrom::Alias;

// ---------------------------------------------------------------------------
// Target time
// ---------------------------------------------------------------------------

/// A route's time to a node, in 10 ms, up to the horizon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TargetTime(u16);

impl TargetTime {
    /// 600 s: nothing slower is sent, and a route this slow is
    /// negative.
    pub(crate) const HORIZON: Self = Self(60_000);

    /// A time in 10 ms units, no further than the horizon.
    pub const fn new(ticks: u16) -> Self {
        if ticks > 60_000 {
            Self::HORIZON
        } else {
            Self(ticks)
        }
    }

    /// From a duration, rounded to 10 ms, no further than the horizon.
    pub fn from_duration(time: Duration) -> Self {
        let ticks = time.as_millis() / 10;
        Self::new(ticks.min(60_000) as u16)
    }

    /// The time in 10 ms units.
    pub const fn ticks(self) -> u16 {
        self.0
    }

    /// At the horizon: the node is not reachable this way.
    pub const fn is_negative(self) -> bool {
        self.0 >= 60_000
    }

    /// This much slower, no further than the horizon.
    #[must_use]
    pub fn plus(self, ticks: u16) -> Self {
        Self::new(self.0.saturating_add(ticks))
    }
}

impl fmt::Display for TargetTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_negative() {
            f.write_str("unreachable")
        } else {
            write!(f, "{}.{:02}s", self.0 / 100, self.0 % 100)
        }
    }
}

// ---------------------------------------------------------------------------
// RIF and RIP
// ---------------------------------------------------------------------------

/// The first byte of a RIF.
pub const RIF_SIGNATURE: u8 = 0xFF;

/// What a RIP says of a node besides the way to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RipOption {
    /// Type 0x00: the node's alias.
    Alias(Alias),
    /// Type 0x01: the node's IP address and the mask of its network.
    Ip {
        /// The address.
        address: [u8; 4],
        /// The mask of its network, as sent.
        mask: u8,
    },
    /// A type this node does not know, kept as received.
    Other {
        /// The type byte.
        kind: u8,
        /// The value as it came.
        data: Vec<u8>,
    },
}

/// `text` as an alias option carries one: one to six characters,
/// padded with spaces.
fn padded(text: &[u8]) -> Option<Alias> {
    let mut alias = [b' '; 6];
    alias
        .get_mut(..text.len())
        .filter(|_| !text.is_empty())?
        .copy_from_slice(text);
    Alias::try_from(alias).ok()
}

impl RipOption {
    const ALIAS: u8 = 0x00;
    const IP: u8 = 0x01;

    /// The option of type `kind` with `data`: as the tables define
    /// it when the value has the shape they say, and as it came
    /// otherwise.
    fn of(kind: u8, data: &[u8]) -> Self {
        match (kind, data) {
            (Self::ALIAS, text) => Self::alias(text),
            (Self::IP, &[a, b, c, d, mask]) => Self::Ip {
                address: [a, b, c, d],
                mask,
            },
            _ => Self::other(kind, data),
        }
    }

    /// An alias option: the alias, or the bytes as they came when
    /// they are not one.
    fn alias(text: &[u8]) -> Self {
        padded(text).map_or_else(|| Self::other(Self::ALIAS, text), Self::Alias)
    }

    /// The option of type `kind` as it came.
    fn other(kind: u8, data: &[u8]) -> Self {
        Self::Other {
            kind,
            data: data.to_vec(),
        }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        let (kind, data): (u8, Vec<u8>) = match self {
            Self::Alias(alias) => (Self::ALIAS, alias.trimmed().to_vec()),
            Self::Ip { address, mask } => {
                let mut data = address.to_vec();
                data.push(*mask);
                (Self::IP, data)
            }
            Self::Other { kind, data } => (*kind, data.clone()),
        };
        // The length counts itself and the type.
        out.push(u8::try_from(data.len() + 2).expect("an INP3 option fits its length byte"));
        out.push(kind);
        out.extend_from_slice(&data);
    }
}

/// A routing information packet: one node and the way to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rip {
    /// The node.
    pub node: station::Id,
    /// Routers between the sender and the node; 1 for the sender's
    /// own entry.
    pub hops: u8,
    /// The sender's target time to the node.
    pub time: TargetTime,
    /// What else the RIP says of the node.
    pub options: Vec<RipOption>,
}

impl Rip {
    /// How many bytes it takes in a RIF.
    pub fn encoded_len(&self) -> usize {
        7 + 1
            + 2
            + self
                .options
                .iter()
                .map(|o| match o {
                    RipOption::Alias(alias) => 2 + alias.trimmed().len(),
                    RipOption::Ip { .. } => 2 + 5,
                    RipOption::Other { data, .. } => 2 + data.len(),
                })
                .sum::<usize>()
            + 1
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&NodeAddress::from(self.node).encode());
        out.push(self.hops);
        out.extend_from_slice(&self.time.ticks().to_be_bytes());
        for option in &self.options {
            option.encode(out);
        }
        out.push(0x00);
    }

    /// The alias among the options, if one.
    pub fn alias(&self) -> Option<Alias> {
        self.options.iter().find_map(|o| match o {
            RipOption::Alias(alias) => Some(*alias),
            _ => None,
        })
    }
}

/// A routing information frame: RIPs, whole, in one I-frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rif {
    /// The RIPs, in the order sent.
    pub rips: Vec<Rip>,
}

/// Why bytes are not a RIF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The first byte is not 0xFF.
    #[error("not a RIF: first byte 0x{0:02X}")]
    NotRif(u8),
    /// A RIP that stops short, at this offset.
    #[error("RIF cut short at byte {0}")]
    Truncated(usize),
    /// A callsign that is not one, at this offset.
    #[error("RIF callsign at byte {0} is not one")]
    Callsign(usize),
    /// An option whose length is less than two or past the end, at
    /// this offset.
    #[error("RIF option at byte {0} has a bad length")]
    Option(usize),
    /// Not an RTT message.
    #[error("not an RTT message")]
    NotRtt,
}

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    /// Reached only when a byte of a RIF is wanted and none is left:
    /// this is where.
    fn from_input(input: &Input<'a>) -> Self {
        Self::Truncated(wire::at(input))
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

/// One RIP: the node, the hops, the target time, then its options to
/// the zero byte.  A RIP cut short in its fixed part is named by
/// where it starts, and so is a node that is not a callsign.
fn rip(input: &mut Input<'_>) -> Result<Rip, Error> {
    let at = wire::at(input);
    let (node, hops, ticks) = (token::take(7usize), binary::u8, binary::be_u16)
        .parse_next(input)
        .map_err(|_: Error| Error::Truncated(at))?;
    let node = NodeAddress::parser::<DecodeError>(&mut Input::new(node))
        .map_err(|_| Error::Callsign(at))?
        .id();
    let mut options = Vec::new();
    while let Some(option) = option(input)? {
        options.push(option);
    }
    Ok(Rip {
        node,
        hops,
        time: TargetTime::new(ticks),
        options,
    })
}

/// One option of a RIP: a length that counts itself and the type,
/// the type, and the value; `None` at the zero byte that ends them.
/// A length under two, or past the end, is a bad option, named by
/// where it is.
fn option(input: &mut Input<'_>) -> Result<Option<RipOption>, Error> {
    let at = wire::at(input);
    let len = binary::u8.parse_next(input)?;
    if len == 0 {
        return Ok(None);
    }
    let Some(value_len) = len.checked_sub(2) else {
        return Err(Error::Option(at));
    };
    let (kind, data) = (binary::u8, token::take(usize::from(value_len)))
        .parse_next(input)
        .map_err(|_: Error| Error::Option(at))?;
    Ok(Some(RipOption::of(kind, data)))
}

impl Rif {
    /// An I-frame's information field as a RIF.
    pub fn parse(payload: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(payload))
    }

    /// The signature, then RIPs to the end.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        let signature = binary::u8.parse_next(input)?;
        if signature != RIF_SIGNATURE {
            return Err(Error::NotRif(signature));
        }
        let mut rips = Vec::new();
        while !input.is_empty() {
            rips.push(rip(input)?);
        }
        Ok(Self { rips })
    }

    /// The RIF as an I-frame's information field.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![RIF_SIGNATURE];
        for rip in &self.rips {
            rip.encode(&mut out);
        }
        out
    }

    /// RIFs of at most `paclen` bytes each, RIPs whole; one RIP too
    /// big for any frame is left out.
    pub fn framed(rips: impl IntoIterator<Item = Rip>, paclen: usize) -> Vec<Self> {
        let mut frames = Vec::new();
        let mut current = Self::default();
        let mut len = 1;
        for rip in rips {
            let need = rip.encoded_len();
            if 1 + need > paclen {
                continue;
            }
            if len + need > paclen {
                frames.push(std::mem::take(&mut current));
                len = 1;
            }
            len += need;
            current.rips.push(rip);
        }
        if !current.rips.is_empty() {
            frames.push(current);
        }
        frames
    }
}

// ---------------------------------------------------------------------------
// The RTT message
// ---------------------------------------------------------------------------

/// Not an RTT message: the one way its parser fails, whatever did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NotRtt;

impl<I: Stream> ParserError<I> for NotRtt {
    type Inner = Self;

    fn from_input(_: &I) -> Self {
        NotRtt
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl<I, X> FromExternalError<I, X> for NotRtt {
    fn from_external_error(_: &I, _: X) -> Self {
        NotRtt
    }
}

/// Ten bytes of a stamp: a number, aligned either way.
fn stamp(input: &mut Input<'_>) -> Result<u32, NotRtt> {
    token::take(10usize)
        .try_map(|bytes: &[u8]| {
            std::str::from_utf8(bytes)
                .ok()
                .and_then(|text| text.trim().parse().ok())
                .ok_or(NotRtt)
        })
        .parse_next(input)
}

/// The text block as LinBPQ lays it out: the signature and four
/// stamps, each ten wide and followed by a space; six bytes of alias;
/// a seventh alias byte and the twelve of the version, which say
/// nothing this reads; nine of software; twenty of flags.
fn message(input: &mut Input<'_>) -> Result<RttMessage, NotRtt> {
    seq! {RttMessage {
        _: (b"L3RTT:", b' '),
        sent: terminated(stamp, b' '),
        srtt: terminated(stamp, b' '),
        last: terminated(stamp, b' '),
        id: terminated(stamp, b' '),
        alias: wire::array::<6, _>.try_map(Alias::try_from),
        _: token::take(13usize),
        software: wire::array::<9, _>,
        flags: token::take(20usize).and_then(Flags::parser),
    }}
    .parse_next(input)
}

/// The node an RTT message is addressed to.
pub fn l3rtt() -> station::Id {
    station::Id::try_from("L3RTT").expect("a callsign")
}

/// The TTL an RTT message goes out with: one hop, and one back.
pub const RTT_TTL: u8 = 2;

/// The length of the text block.
pub(crate) const RTT_LEN: usize = 236;

const VERSION: &[u8; 12] = b"LEVEL3_V2.1 ";

/// What an RTT message's flags say of the sender.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Flags {
    /// `$N`: does INP.
    pub inp: bool,
    /// `$M`: the longest target time it takes, in seconds (LinBPQ).
    pub max_rtt: Option<u32>,
    /// `$H`: the most hops it takes (LinBPQ).
    pub max_hops: Option<u8>,
    /// `$I`: IP frames of these versions are accepted on the interlink.
    pub ip: Option<String>,
}

impl Flags {
    /// The flags in `input`: words, those beginning `$` read, to the
    /// end.
    fn parser<'a, E: ParserError<&'a [u8]>>(input: &mut &'a [u8]) -> Result<Self, E> {
        let word = preceded(
            token::take_while(0.., b' '),
            token::take_while(1.., |b: u8| b != b' '),
        );
        repeat(0.., word)
            .fold(Self::default, |mut flags, word: &[u8]| {
                flags.set(word);
                flags
            })
            .parse_next(input)
    }

    /// One word: `$` and a letter say what, the rest how much.  Any
    /// other word says nothing.
    fn set(&mut self, word: &[u8]) {
        let flag: Result<(u8, &[u8]), EmptyError> =
            preceded(b'$', (token::any, token::rest)).parse_next(&mut { word });
        let Ok((kind, rest)) = flag else {
            return;
        };
        let rest = String::from_utf8_lossy(rest);
        match kind {
            b'N' => self.inp = true,
            b'M' => self.max_rtt = rest.parse().ok(),
            b'H' => self.max_hops = rest.parse().ok(),
            b'I' => self.ip = Some(rest.into_owned()),
            _ => {}
        }
    }

    fn encode(&self) -> String {
        let mut words = Vec::new();
        if let Some(max_rtt) = self.max_rtt {
            words.push(format!("$M{max_rtt}"));
        }
        if self.inp {
            words.push("$N".to_owned());
        }
        if let Some(max_hops) = self.max_hops {
            words.push(format!("$H{max_hops}"));
        }
        if let Some(ip) = &self.ip {
            words.push(format!("$I{ip}"));
        }
        words.join(" ")
    }
}

/// An RTT message: what a node sends its neighbor to have reflected,
/// and what a neighbor's says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RttMessage {
    /// The sender's clock when it was sent, in 10 ms.
    pub sent: u32,
    /// The sender's smoothed round trip to the neighbor, in 10 ms.
    pub srtt: u32,
    /// The sender's last measured round trip, in 10 ms.
    pub last: u32,
    /// Which message this is.
    pub id: u32,
    /// The sender's alias.
    pub alias: Alias,
    /// The sender's software, nine bytes.
    pub software: [u8; 9],
    /// The sender's flags.
    pub flags: Flags,
}

impl RttMessage {
    /// The text block, as LinBPQ lays it out.
    pub fn encode(&self) -> [u8; RTT_LEN] {
        let mut out = [b' '; RTT_LEN];
        out[..6].copy_from_slice(b"L3RTT:");
        let stamps = format!(
            "{:>10} {:>10} {:>10} {:>10} ",
            self.sent, self.srtt, self.last, self.id
        );
        out[7..51].copy_from_slice(&stamps.as_bytes()[..44]);
        let alias = self.alias.to_string();
        out[51..51 + alias.len().min(7)].copy_from_slice(&alias.as_bytes()[..alias.len().min(7)]);
        out[58..70].copy_from_slice(VERSION);
        out[70..79].copy_from_slice(&self.software);
        let flags = self.flags.encode();
        let n = flags.len().min(20);
        out[79..79 + n].copy_from_slice(&flags.as_bytes()[..n]);
        out
    }

    /// The text block off the wire.  The stamps are read as LinBPQ
    /// reads them, by `sscanf`, so a stamp aligned either way is
    /// taken.
    pub fn parse(text: &[u8]) -> Result<Self, Error> {
        message(&mut Input::new(text)).map_err(|NotRtt| Error::NotRtt)
    }
}

// ---------------------------------------------------------------------------
// The probe
// ---------------------------------------------------------------------------

/// How a neighbor is measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeParams {
    /// Between measurements.
    pub interval: Duration,
    /// How long a reflection is waited for.
    pub timeout: Duration,
    /// Unanswered messages in a row before the neighbor is lost.
    pub retries: u8,
    /// A round trip longer than this is not believed.
    pub max_rtt: Duration,
    /// What our messages say of us.
    pub alias: Alias,
    /// Our software, nine bytes, as our messages say it.
    pub software: [u8; 9],
    /// Our flags, as our messages say them.
    pub flags: Flags,
}

/// Where the interlink stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// No reflection yet: nothing else goes on the link.
    Establishing,
    /// Measured: routes may be exchanged.
    Established,
    /// Unanswered too long: the neighbor's routes are to be dropped,
    /// and measuring starts again.
    Lost,
}

/// What the probe wants done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Send this to the neighbor, in an Information frame to L3RTT.
    Send(RttMessage),
    /// The neighbor is lost.
    Lost,
}

/// What a reflection told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measured {
    /// The first: the interlink is established.
    Established,
    /// The transport time moved by more than 100 ms since routes were
    /// last told of it, by this many 10 ms (LinBPQ's threshold).
    Changed(i32),
    /// Nothing worth telling.
    Same,
}

/// The RTT measurement of one neighbor.
#[derive(Debug, Clone)]
pub struct Probe {
    params: ProbeParams,
    /// The epoch of the clock in our messages.
    epoch: Instant,
    phase: Phase,
    srtt: Option<u32>,
    last: u32,
    /// Half the smoothed round trip, never 0: the transport time.
    increment: u32,
    /// The transport time routes were last told.
    told: u32,
    /// What the neighbor said its smoothed round trip to us is.
    neighbor_srtt: Option<u32>,
    neighbor: Option<About>,
    next_id: u32,
    /// The message out, unanswered.
    waiting: Option<(u32, Instant)>,
    retries_left: u8,
    next_send: Instant,
}

/// What a neighbor's messages said of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    /// The neighbor's alias.
    pub alias: Alias,
    /// The neighbor's software, nine bytes.
    pub software: [u8; 9],
    /// The neighbor's flags.
    pub flags: Flags,
}

impl Probe {
    /// Measuring from `now`: the first message goes at once.
    pub fn new(params: ProbeParams, now: Instant) -> Self {
        Self {
            params,
            epoch: now,
            phase: Phase::Establishing,
            srtt: None,
            last: 0,
            increment: 0,
            told: 0,
            neighbor_srtt: None,
            neighbor: None,
            next_id: 1,
            waiting: None,
            retries_left: 0,
            next_send: now,
        }
    }

    /// Where the measurement stands.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The transport time to the neighbor, in 10 ms; 0 until measured.
    pub fn transport_time(&self) -> u32 {
        self.increment
    }

    /// The smoothed round trip, in 10 ms, once measured.
    pub fn srtt(&self) -> Option<u32> {
        self.srtt
    }

    /// The neighbor's smoothed round trip to us, in 10 ms, once it
    /// said.
    pub fn neighbor_srtt(&self) -> Option<u32> {
        self.neighbor_srtt
    }

    /// What the neighbor's messages said of it, once one has.
    pub fn neighbor(&self) -> Option<&About> {
        self.neighbor.as_ref()
    }

    /// When `tick` next has something to do.
    pub fn next_deadline(&self) -> Instant {
        match self.waiting {
            Some((_, sent)) => sent + self.params.timeout,
            None => self.next_send,
        }
    }

    fn ticks(&self, now: Instant) -> u32 {
        u32::try_from(now.duration_since(self.epoch).as_millis() / 10).unwrap_or(u32::MAX)
    }

    fn message(&mut self, now: Instant) -> RttMessage {
        let id = self.next_id;
        self.next_id += 1;
        self.waiting = Some((id, now));
        RttMessage {
            sent: self.ticks(now),
            srtt: self.srtt.unwrap_or(0),
            last: self.last,
            id,
            alias: self.params.alias,
            software: self.params.software,
            flags: self.params.flags.clone(),
        }
    }

    /// Time has passed: a message to send, or the neighbor lost.
    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        let mut actions = Vec::new();
        if let Some((_, sent)) = self.waiting {
            if now < sent + self.params.timeout {
                return actions;
            }
            // Unanswered.
            if self.retries_left > 0 {
                self.retries_left -= 1;
                actions.push(Action::Send(self.message(now)));
                return actions;
            }
            self.waiting = None;
            if self.phase != Phase::Lost {
                self.phase = Phase::Lost;
                actions.push(Action::Lost);
            }
            self.srtt = None;
            self.increment = 0;
            self.told = 0;
            self.next_send = now + self.params.interval;
            return actions;
        }
        if now >= self.next_send {
            self.retries_left = self.params.retries;
            self.next_send = now + self.params.interval;
            actions.push(Action::Send(self.message(now)));
        }
        actions
    }

    /// Our message came back.  The round trip is measured from the
    /// stamp; one too long to believe, or not ours, is ignored.
    pub fn reflected(&mut self, now: Instant, message: &RttMessage) -> Option<Measured> {
        let (id, _) = self.waiting?;
        if message.id != id {
            return None;
        }
        self.waiting = None;
        let rtt = self.ticks(now).saturating_sub(message.sent).max(1);
        if u128::from(rtt) * 10 > self.params.max_rtt.as_millis() {
            return None;
        }
        self.last = rtt;
        let srtt = match self.srtt {
            None => rtt,
            Some(srtt) => (srtt * 80) / 100 + (rtt * 20) / 100,
        };
        self.srtt = Some(srtt);
        self.increment = (srtt / 2).max(1);
        if self.phase != Phase::Established {
            self.phase = Phase::Established;
            self.told = self.increment;
            return Some(Measured::Established);
        }
        let change =
            i32::try_from(i64::from(self.increment) - i64::from(self.told)).unwrap_or(i32::MAX);
        if change.abs() > 10 {
            self.told = self.increment;
            Some(Measured::Changed(change))
        } else {
            Some(Measured::Same)
        }
    }

    /// The neighbor's message: what it says of itself is kept, and
    /// the message is reflected as it came.
    pub fn request(&mut self, message: &RttMessage) {
        if message.srtt < 60_000 {
            self.neighbor_srtt = Some(message.srtt);
        }
        self.neighbor = Some(About {
            alias: message.alias,
            software: message.software,
            flags: message.flags.clone(),
        });
    }
}

#[cfg(test)]
mod tests;
