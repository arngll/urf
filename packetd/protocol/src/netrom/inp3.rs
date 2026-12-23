// SPDX-License-Identifier: ISC

//! INP3, the Internode Protocol, version 3, from DB7KG
//! ---------------------------------------------------
//!
//! INP3 estimates the quality of NET/ROM routes by tracking a smoothed
//! measure of the elapsed time taken for successive information exchanges
//! with a neighbor.
//!
//! Given two linked neighbors, they exchange a NET/ROM Information
//! frame addressed to `L3RTT` containing a text block.  The source
//! sends this to the destination, which in turn reflects it back
//! unchanged.  The source measures the RTT and incorporates it into
//! a running average, calculated as 4/5 of the old value plus 1/5
//! of the new value.  The result is called the Smoothed Round Trip
//! Time (SRTT).  Link transit time is estimated as half of SRTT, and
//! is called Smoothed Neighbor Transport Time (SNTT).
//!
//! Until the first such exchange is completed, the link is still being
//! established, and we do not send routing information over it.  Once
//! established, routes are passed in Routing Information Frames (RIFs),
//! which are I-frames marked with a leading 0xFF octet.  A RIF contains
//! zero or more Routing Information Packets (RIPs), and each RIP includes
//! a node, the number of hops to that node, its "target time" in multiples
//! of 10 ms, and possibly optional information (alias, or IPv4 address and
//! prefix length) about that node.
//!
//! When storing routes, we add a neighbor's SNTT to the "target time"
//! for every route heard from that neighbor.  A node that is more than
//! 30 hops away, or with a target time of 600 or more seconds, along
//! some route is unreachable via that route.  When passing routes to
//! neighbors, we add one to the hop count.
//!
//! The wire formats we use match LinBPQ: the RTT text is a 236-byte
//! `_RTTMSG` with the four time metrics represented as strings of
//! decimal characters, right-aligned into 10-column fields, separated
//! by a single space.  Options are preceded by two octets: the first
//! is the total length of the option, including the length octet itself,
//! and the second is a type tag.  RTT messages are exchanged in
//! Information frames (opcode 0x05) with circuit 0/0.  Note that this
//! differs from TheNet, which uses the opcode 0x00 family.
//!
//! The probe machine is injected with a clock: told the time, it says
//! what to send and when a neighbor is lost.

use std::net::Ipv4Addr;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use ipnet::Ipv4Net;
use winnow::combinator::{preceded, repeat, seq, terminated};
use winnow::error::{EmptyError, FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::stream::Stream;
use winnow::{binary, token};

use urf::codec::station::DecodeError;
use urf::codec::wire::{self, Input};
use urf::types::station;

use urf::codec::netrom::header::NodeAddress;
use urf::types::netrom::Alias;

// ---------------------------------------------------------------------------
// Target time
// ---------------------------------------------------------------------------

/// The maximum time "horizon" for an INP3 route is 600 seconds, at
/// which point the route is considered "negative" and its node
/// unreachable through it.
const HORIZON: Duration = Duration::from_secs(600);
const HORIZON_TICKS: u16 = 60_000;

fn of_ticks(ticks: u32) -> Duration {
    Duration::from_millis(10 * u64::from(ticks))
}

/// Hops at or beyond which an INP3 route is negative (LinBPQ sends 31).
const HOPS_NEGATIVE: u8 = 31;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TargetTime(Duration);

impl TargetTime {
    pub const fn duration(self) -> Duration {
        self.0
    }

    fn ticks(self) -> u16 {
        let ticks = self.0.as_millis() / 10;
        u16::try_from(ticks).expect("a target time is under the horizon")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hops(u8);

impl Hops {
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// A route's time and hops to a node, or unreachable, if the time
/// reaches the horizon or the hops reach 31.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Metric {
    Reachable {
        /// The target time to the node.
        time: TargetTime,
        /// Routers on the way to the node; 1 for a node's own entry.
        hops: Hops,
    },
    /// At the horizon: the node is not reachable this way.
    Unreachable,
}

impl Metric {
    pub const OWN: Self =
        Self::Reachable { time: TargetTime(Duration::from_millis(10)), hops: Hops(1) };

    pub fn new(time: Duration, hops: u8) -> Self {
        if time < HORIZON && hops < HOPS_NEGATIVE {
            Self::Reachable { time: TargetTime(time), hops: Hops(hops) }
        } else {
            Self::Unreachable
        }
    }

    /// This much slower, no further than the horizon.
    #[must_use]
    pub fn plus(self, time: Duration) -> Self {
        match self {
            Self::Reachable { time: so_far, hops } => {
                Self::new(so_far.0.saturating_add(time), hops.0)
            }
            Self::Unreachable => Self::Unreachable,
        }
    }

    #[must_use]
    pub fn a_hop_further(self) -> Self {
        match self {
            Self::Reachable { time, hops } => Self::new(time.0, hops.0 + 1),
            Self::Unreachable => Self::Unreachable,
        }
    }

    pub const fn target_time(self) -> Duration {
        match self {
            Self::Reachable { time, .. } => time.0,
            Self::Unreachable => HORIZON,
        }
    }
}

// ---------------------------------------------------------------------------
// RIF and RIP
// ---------------------------------------------------------------------------

/// The signature octet for a Routing Information Frame (RIF).
pub const RIF_SIGNATURE: u8 = 0xFF;

/// Optional node information from a RIP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RipOption {
    /// Type 0x00: the node's NET/ROM alias.
    Alias(Alias),
    /// Type 0x01: the node's IP network address and network prefix length.
    Ip(Ipv4Net),
    /// An unknown type: a pair consisting of the type tag and uninterpreted data.
    Other(u8, Vec<u8>),
}

const OPTION_HDR_LEN: usize = 2;
const ALIAS_OPTION: u8 = 0x00;
const IP_OPTION: u8 = 0x01;
const IP_OPTION_LEN: usize = 5;

impl RipOption {
    /// The option of type `kind` with `data`: as the tables define
    /// it when the value has the shape they say, and as it came
    /// otherwise.
    fn of(kind: u8, data: &[u8]) -> Self {
        match (kind, data) {
            (ALIAS_OPTION, text) => Self::alias(text),
            (IP_OPTION, &[a, b, c, d, prefix_len]) => {
                Ipv4Net::new(Ipv4Addr::new(a, b, c, d), prefix_len)
                    .map_or_else(|_| Self::other(kind, data), Self::Ip)
            }
            _ => Self::other(kind, data),
        }
    }

    /// An alias option: the alias, or the bytes as they came when
    /// they are not one.
    fn alias(text: &[u8]) -> Self {
        match std::str::from_utf8(text).ok().and_then(Alias::new) {
            Some(alias) => Self::Alias(alias),
            None => Self::other(ALIAS_OPTION, text),
        }
    }

    /// The option of type `kind` as it came.
    fn other(kind: u8, data: &[u8]) -> Self {
        Self::Other(kind, data.to_vec())
    }

    fn len(&self) -> usize {
        match self {
            Self::Alias(alias) => alias.trimmed().len(),
            Self::Ip(_) => IP_OPTION_LEN,
            Self::Other(_, data) => data.len(),
        }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Alias(alias) => {
                let alias = alias.trimmed();
                out.push(u8::try_from(OPTION_HDR_LEN + alias.len()).expect("alias fits"));
                out.push(ALIAS_OPTION);
                out.extend_from_slice(alias);
            }
            Self::Ip(network) => {
                out.push(u8::try_from(OPTION_HDR_LEN + IP_OPTION_LEN).expect("ip fits"));
                out.push(IP_OPTION);
                out.extend_from_slice(&network.addr().octets());
                out.push(network.prefix_len());
            }
            Self::Other(kind, data) => {
                out.push(u8::try_from(OPTION_HDR_LEN + data.len()).expect("other fits"));
                out.push(*kind);
                out.extend_from_slice(data);
            }
        }
    }
}

/// A routing information packet: one node and the way to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rip {
    /// The node.
    pub node: station::Id,
    pub metric: Metric,
    /// What else the RIP says of the node.
    pub options: Vec<RipOption>,
}

impl Rip {
    /// How many bytes it takes in a RIF.
    pub fn encoded_len(&self) -> usize {
        7 + 1 + 2 + self.options.iter().map(|o| OPTION_HDR_LEN + o.len()).sum::<usize>() + 1
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&NodeAddress::from(self.node).encode());
        let (hops, ticks) = match self.metric {
            Metric::Reachable { time, hops } => (hops.0, time.ticks()),
            Metric::Unreachable => (HOPS_NEGATIVE, HORIZON_TICKS),
        };
        out.push(hops);
        out.extend_from_slice(&ticks.to_be_bytes());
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
    let metric = Metric::new(of_ticks(u32::from(ticks)), hops);
    Ok(Rip { node, metric, options })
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
            std::str::from_utf8(bytes).ok().and_then(|text| text.trim().parse().ok()).ok_or(NotRtt)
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
    /// `$M`: the longest target time it takes, in units of 10 ms (LinBPQ).
    pub max_rtt: Option<Duration>,
    /// `$H`: the most hops it takes (LinBPQ).
    pub max_hops: Option<u8>,
    /// `$I`: IP frames of these versions are accepted on the interlink.
    pub ip: Option<String>,
}

impl Flags {
    /// The flags in `input`: words, those beginning `$` read, to the
    /// end.
    fn parser<'a, E: ParserError<&'a [u8]>>(input: &mut &'a [u8]) -> Result<Self, E> {
        let word =
            preceded(token::take_while(0.., b' '), token::take_while(1.., |b: u8| b != b' '));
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
            b'M' => self.max_rtt = rest.parse().ok().map(of_ticks),
            b'H' => self.max_hops = rest.parse().ok(),
            b'I' => self.ip = Some(rest.into_owned()),
            _ => {}
        }
    }

    fn encode(&self) -> String {
        let mut words = Vec::new();
        if let Some(max_rtt) = self.max_rtt {
            words.push(format!("$M{}", max_rtt.as_millis() / 10));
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
        let stamps =
            format!("{:>10} {:>10} {:>10} {:>10} ", self.sent, self.srtt, self.last, self.id);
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
    /// last told of it (LinBPQ's threshold).
    Changed,
    /// Nothing worth telling.
    Same,
}

fn smoothed(srtt: NonZeroU32, rtt: NonZeroU32) -> NonZeroU32 {
    let ticks = (srtt.get() * 80 + rtt.get() * 20) / 100;
    NonZeroU32::new(ticks).unwrap_or(NonZeroU32::MIN)
}

/// The RTT measurement of one neighbor.
#[derive(Debug, Clone)]
pub struct Probe {
    params: ProbeParams,
    /// The epoch of the clock in our messages.
    epoch: Instant,
    phase: Phase,
    srtt: Option<NonZeroU32>,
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

    /// The transport time to the neighbor; 0 until measured.
    pub fn transport_time(&self) -> Duration {
        of_ticks(self.increment)
    }

    /// The smoothed round trip, once measured.
    pub fn srtt(&self) -> Option<Duration> {
        self.srtt.map(|srtt| of_ticks(srtt.get()))
    }

    /// The neighbor's smoothed round trip to us, once it said.
    pub fn neighbor_srtt(&self) -> Option<Duration> {
        self.neighbor_srtt.map(of_ticks)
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
            srtt: self.srtt.map_or(0, NonZeroU32::get),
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
        let rtt = NonZeroU32::new(self.ticks(now).saturating_sub(message.sent))
            .unwrap_or(NonZeroU32::MIN);
        if u128::from(rtt.get()) * 10 > self.params.max_rtt.as_millis() {
            return None;
        }
        self.last = rtt.get();
        let srtt = self.srtt.map_or(rtt, |srtt| smoothed(srtt, rtt));
        self.srtt = Some(srtt);
        self.increment = (srtt.get() / 2).max(1);
        if self.phase != Phase::Established {
            self.phase = Phase::Established;
            self.told = self.increment;
            return Some(Measured::Established);
        }
        if self.increment.abs_diff(self.told) > 10 {
            self.told = self.increment;
            Some(Measured::Changed)
        } else {
            Some(Measured::Same)
        }
    }

    /// The neighbor's message: what it says of itself is kept, and
    /// the message is reflected as it came.
    pub fn request(&mut self, message: &RttMessage) {
        if message.srtt < u32::from(HORIZON_TICKS) {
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
