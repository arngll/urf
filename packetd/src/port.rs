// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossbeam_channel::{Receiver, Sender};

use protocol::ax25::state::{DamaSlave, NegotiatedParams};
use protocol::ax25::{Version, n_n, preempt};
use protocol::hops::Hop;
use protocol::paclen::{self, Counts, Range, Tally};
use tokio::sync::watch;
use urf::arngll::HamAddr;
use urf::ax25::wire::Path;
use urf::flexnet::Addresses;
use urf::packet::link::{Loss, Mode, Offers};
use urf::rose::MaxCalls;
use urf::station;
use urf::station::wire::NeighborOptions;
use urf::{ax25, rose};
use urf_protocol::ax25::Modulus;
use urf_protocol::framing::overhead;

use crate::config::{Digipeat, PortArngll, PortConfig, SwitchName};
use crate::dama;
use crate::heard;
use crate::security::{NotSent, Outgoing};
use crate::switch::Owner;
use crate::sync::AtomicBool;

pub(crate) use urf::port::{LOCAL, LOCAL_NAME, Name, Num};

/// The port numbered `n`, for a number known not to be zero.
///
/// A zero panics.  Where the compiler evaluates the call -- a const
/// context -- that panic is a compile error; anywhere else it is the
/// test failing at the call, which is the point either way.
#[cfg(test)]
pub(crate) const fn num(n: u16) -> Num {
    match Num::new(n) {
        Some(id) => id,
        None => panic!("ports are numbered from one"),
    }
}

#[cfg(test)]
pub(crate) fn name(text: &str) -> Name {
    text.parse().unwrap()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Answers {
    pub(crate) address: Option<station::Id>,
    pub(crate) digipeat: Vec<station::Id>,
    pub(crate) layer3: BTreeMap<Owner, station::Id>,
    pub(crate) flexnet: Option<Addresses>,
    pub(crate) hamaddr: Option<HamAddr>,
}

/// A port as the session interface reports it: its number, the
/// operator's name for it, and the modem and channel it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Description {
    pub(crate) id: Num,
    pub(crate) name: Name,
    pub(crate) modem: crate::config::ModemName,
    pub(crate) channel: crate::config::ChannelName,
}

pub(crate) fn loopback_link() -> urf::packet::link::Link {
    urf::packet::link::Link {
        port: Name::local(),
        medium: urf::packet::link::Medium::Wire,
        bit_rate: 0,
        largest_frame: u32::from(u16::MAX),
    }
}

pub(crate) fn loopback() -> urf::packet::link::Port {
    let urf::packet::link::Link { port, bit_rate, largest_frame, .. } = loopback_link();
    urf::packet::link::Port {
        name: port,
        offers: Offers::Wire,
        bit_rate,
        largest_frame,
        largest_arngll_packet: NonZeroU16::MAX,
        paclen: NonZeroU16::MAX,
        arngll_protocol: None,
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    }
}

const LONG_INFO_FIELDS_LIMIT: u16 = 260;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub(crate) via: Path,
    pub(crate) mode: Option<Mode>,
    pub(crate) max_calls: Option<MaxCalls>,
    pub(crate) options: NeighborOptions,
}

impl Neighbor {
    fn is_relayed(&self) -> bool {
        self.via != Path::DIRECT
    }
}

#[derive(Debug, Default)]
struct Neighbors {
    configured: BTreeMap<station::Id, Neighbor>,
    flexnet_ranges: BTreeMap<station::Id, Addresses>,
}

impl Neighbors {
    fn neighbor_of(&self, address: station::Id) -> Option<station::Id> {
        if self.configured.contains_key(&address) {
            return Some(address);
        }
        self.flexnet_neighbor_of(address)
    }

    fn flexnet_neighbor_of(&self, address: station::Id) -> Option<station::Id> {
        if self.flexnet_ranges.contains_key(&address) {
            return Some(address);
        }
        let mut ranges = self.flexnet_ranges.iter();
        ranges.find(|(_, range)| range.contains(address)).map(|(&neighbor, _)| neighbor)
    }

    fn at(&self, address: station::Id) -> Option<&Neighbor> {
        self.configured.get(&self.neighbor_of(address)?)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Versions {
    /// Per-peer version overrides.
    pub(crate) peers: BTreeMap<station::Id, Version>,
    pub(crate) flexnet_neighbors: Option<Version>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoRoute;

#[derive(Debug, Clone)]
pub(crate) struct Leaving {
    pub(crate) frame: Bytes,
    pub(crate) modulus: Option<Modulus>,
    pub(crate) mode: Option<Mode>,
    pub(crate) link: Option<crossbeam_channel::Sender<NoRoute>>,
    pub(crate) waits: Waits,
}

#[derive(Debug, Clone)]
pub(crate) enum Waits {
    AsLongAsItTakes,
    SentOnUntil(Instant),
    HelloUntil { until: Instant, went_out: WentOut },
}

impl Waits {
    pub(crate) fn dropped_at(&self, now: Instant) -> Option<&'static str> {
        match self {
            Self::SentOnUntil(until) if now > *until => Some("switched_too_late"),
            Self::HelloUntil { until, .. } if now >= *until => Some("hello_too_late"),
            Self::AsLongAsItTakes | Self::SentOnUntil(_) | Self::HelloUntil { .. } => None,
        }
    }

    pub(crate) fn left_at(&self, now: Instant) -> Option<Duration> {
        match self {
            Self::AsLongAsItTakes => None,
            Self::SentOnUntil(until) | Self::HelloUntil { until, .. } => {
                Some(until.saturating_duration_since(now))
            }
        }
    }

    pub(crate) fn tell_went_out(&self) {
        if let Self::HelloUntil { went_out, .. } = self {
            went_out.tell();
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct WentOut(Arc<AtomicBool>);

impl Default for WentOut {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }
}

impl WentOut {
    pub(crate) fn tell(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn is_told(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// The port's typed face to upper layers.
///
/// Holds immutable port identity, configuration, and a hidden transmit
/// channel.  The switch holds `Arc<Mac>` per port — upper layers call
/// methods on Mac rather than sending on channels directly.
pub(crate) struct Mac {
    name: Name,
    /// The modem the port is on, by its name in the modem table.
    modem: crate::config::ModemName,
    /// The channel of that modem.
    channel: crate::config::ChannelName,
    answers: crate::sync::RwLock<Answers>,
    switch: Option<SwitchName>,
    bound: Vec<Hop>,
    /// Which frames the port repeats.
    digipeat: Digipeat,
    digipeat_n_n: Vec<n_n::Alias>,
    digipeat_preempt: Option<preempt::Preempt>,
    repeated: crate::dupe::Repeated,
    /// Default negotiated params for new links.
    default_params: NegotiatedParams,
    paclen: Range,
    counts: crate::sync::Mutex<Counts>,
    /// Physical link medium.
    medium: crate::config::Medium,
    modem_up: watch::Receiver<bool>,
    modem_lists: crate::sync::RwLock<Vec<Mode>>,
    announced: crate::sync::Mutex<crate::announced::Mtus>,
    neighbors: crate::sync::RwLock<Neighbors>,
    heard: crate::sync::Mutex<heard::Stations>,
    /// How long the medium may hold a copy of a frame, when it may.
    frame_lifetime: Option<Duration>,
    /// Kill timer duration for new links.
    kill_timeout: Option<Duration>,
    versions: Versions,
    /// Transmit channel (hidden — use [`Mac::transmit`]).
    tx: crossbeam_channel::Sender<Leaving>,
    busy: watch::Sender<crate::busy::Clock>,
    from_masters: (Sender<dama::Report>, Receiver<dama::Report>),
    /// How ARNGLL frames sent on this port are acknowledged.
    arngll: PortArngll,
    /// When the port's ARNGLL beacons go, and what they say.
    beacons: crate::beacon::Beacons,
    /// Whether the port is a DAMA slave.
    dama_slave: Option<DamaSlave>,
    long_info_fields: bool,
    find_flexnet_neighbors: bool,
    /// The keys and frame counters ARNGLL frames on this port are
    /// sealed and heard with, when the port is secured.
    security: Option<crate::security::Port>,
}

impl Mac {
    /// Construct a Mac from port configuration.
    ///
    /// Fails when the port is secured and its frame counter cannot be
    /// read or reserved.
    pub(crate) fn from_config(
        config: &PortConfig,
        versions: Versions,
        modem_up: watch::Receiver<bool>,
        tx: crossbeam_channel::Sender<Leaving>,
    ) -> std::io::Result<Self> {
        Ok(Self {
            name: config.name.clone(),
            modem: config.modem.clone(),
            channel: config.channel.clone(),
            answers: crate::sync::RwLock::new(Answers::default()),
            switch: config.switch.clone(),
            bound: config.bound.clone(),
            digipeat: config.digipeat,
            digipeat_n_n: config.digipeat_n_n.clone(),
            digipeat_preempt: config.digipeat_preempt,
            repeated: crate::dupe::Repeated::new(),
            default_params: NegotiatedParams::from(config.ax25.link),
            paclen: config.ax25.paclen,
            counts: crate::sync::Mutex::default(),
            medium: config.medium.clone(),
            modem_up,
            modem_lists: crate::sync::RwLock::new(Vec::new()),
            announced: crate::sync::Mutex::default(),
            neighbors: crate::sync::RwLock::new(Neighbors::default()),
            heard: crate::sync::Mutex::default(),
            kill_timeout: config.ax25.kill_timeout,
            frame_lifetime: config.ax25.frame_lifetime,
            versions,
            tx,
            busy: watch::Sender::default(),
            from_masters: crossbeam_channel::unbounded(),
            beacons: crate::beacon::Beacons::new(&config.arngll, Instant::now()),
            arngll: config.arngll.clone(),
            dama_slave: config.ax25.dama_slave,
            long_info_fields: config.long_info_fields,
            find_flexnet_neighbors: config.find_flexnet_neighbors,
            security: config
                .arngll
                .security
                .clone()
                .map(crate::security::Port::start)
                .transpose()?,
        })
    }

    /// Whether the port is a DAMA slave: a master coordinates the
    /// channel and a link sends only when polled.
    pub(crate) fn dama_slave(&self) -> Option<DamaSlave> {
        self.dama_slave
    }

    pub(crate) fn arngll_from_us<'a>(
        &'a self,
        info: &protocol::arngll::FrameInfo,
        payload: &'a [u8],
    ) -> Result<Outgoing<'a>, NotSent> {
        let info = info.clone().on_network(self.arngll.netid);
        match &self.security {
            Some(security) => security.ours(info, payload),
            None => Ok(Outgoing::unsecured(info, payload)),
        }
    }

    /// The payload of `frame`, an ARNGLL frame heard on this port: on
    /// the port's network, opened and fresh when the port is secured,
    /// and unsecured when it is not.
    pub(crate) fn hear_arngll<'a>(
        &self,
        frame: &protocol::arngll::relay::Arrived<'a>,
        now: Instant,
    ) -> Result<std::borrow::Cow<'a, [u8]>, crate::security::NotHeard> {
        let info = frame.info();
        if !self.on_our_network(info, frame.payload()) {
            return Err(crate::security::NotHeard::Network(info.network()));
        }
        match &self.security {
            Some(security) => security.hear(frame, now),
            None if info.security().is_some() => Err(crate::security::NotHeard::NoKey),
            None => Ok(std::borrow::Cow::Borrowed(frame.payload())),
        }
    }

    pub(crate) fn acknowledged(&self, info: &protocol::arngll::FrameInfo) {
        if let Some(security) = &self.security {
            security.acknowledged(info);
        }
    }

    pub(crate) fn on_our_network(
        &self,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
    ) -> bool {
        let asks_every_network = || {
            info.network_id().is_none()
                && info.security().is_none()
                && info.dst() == HamAddr::BROADCAST
                && crate::security::is_beacon_request(info, payload)
        };
        info.network() == self.arngll.netid || asks_every_network()
    }

    /// A nonce to ask `peer` for a beacon with, when this port is
    /// secured and no ask of `peer` stands; an unsecured port keeps no
    /// counters to repair.
    pub(crate) fn ask_for_beacon(
        &self,
        peer: HamAddr,
        now: Instant,
    ) -> Option<protocol::arngll::beacon::Nonce> {
        self.security.as_ref()?.ask(peer, now)
    }

    /// How ARNGLL frames sent on this port are acknowledged.
    pub(crate) fn arngll(&self) -> &PortArngll {
        &self.arngll
    }

    pub(crate) fn switch(&self) -> Option<&SwitchName> {
        self.switch.as_ref()
    }

    pub(crate) fn bound(&self) -> &[Hop] {
        &self.bound
    }

    /// When the port's ARNGLL beacons go.
    pub(crate) fn beacons(&self) -> &crate::beacon::Beacons {
        &self.beacons
    }

    /// The port's first HAM-64 address, the one its beacons are from.
    pub(crate) fn hamaddr(&self) -> Option<HamAddr> {
        self.answering().hamaddr
    }

    fn answering(&self) -> Answers {
        self.answers.read().clone()
    }

    pub(crate) fn answer(&self, answers: Answers) {
        *self.answers.write() = answers;
    }

    /// Transmit raw bytes on this port.
    pub(crate) fn transmit(&self, leaving: Leaving) {
        if let Err(e) = self.tx.try_send(leaving) {
            tracing::warn!(port = %self.name, "port transmit channel full: {e}");
        }
    }

    pub(crate) fn master_speaks(&self) -> dama::Master {
        dama::Master::speaks(self.from_masters.0.clone())
    }

    pub(crate) fn take_turn(&self, turn: dama::Turn) {
        let _ = self.from_masters.0.send(dama::Report::Turn(turn));
    }

    pub(crate) fn dama_reports(&self) -> Receiver<dama::Report> {
        self.from_masters.1.clone()
    }

    pub(crate) fn busy(&self, now: Instant) -> crate::busy::Seen {
        self.busy.borrow().read(now)
    }

    pub(crate) async fn clear(&self) -> crate::busy::Seen {
        let _ = self.busy.subscribe().wait_for(|clock| !clock.is_busy()).await;
        self.busy(Instant::now())
    }

    pub(crate) fn hears_of_channel(&self, report: crate::busy::Report, at: Instant) -> bool {
        self.busy.send_if_modified(|clock| clock.hear(report, at))
    }

    pub(crate) fn modem_is_up(&self) -> bool {
        *self.modem_up.borrow()
    }

    /// The port's name.
    pub(crate) fn name(&self) -> &Name {
        &self.name
    }

    /// The port as `Ports` reports it.
    pub(crate) fn description(&self, id: Num) -> Description {
        Description {
            id,
            name: self.name.clone(),
            modem: self.modem.clone(),
            channel: self.channel.clone(),
        }
    }

    /// Our AX.25 station ID on this port.
    pub(crate) fn local_id(&self) -> Option<station::Id> {
        self.answering().address
    }

    /// Our ARNGLL addresses.
    pub(crate) fn hamaddrs(&self) -> Vec<HamAddr> {
        self.answering().hamaddr.into_iter().collect()
    }

    /// Digipeat aliases for this port.
    pub(crate) fn digipeat_ids(&self) -> Vec<station::Id> {
        self.answering().digipeat
    }

    pub(crate) fn answers_as(&self, id: station::Id) -> bool {
        self.repeats_as(id) || self.runs_layer3_at(id)
    }

    pub(crate) fn repeats_as(&self, id: station::Id) -> bool {
        let answers = self.answering();
        answers.address == Some(id) || answers.digipeat.contains(&id)
    }

    pub(crate) fn runs_layer3_at(&self, id: station::Id) -> bool {
        self.answering().layer3.values().any(|&address| address == id)
    }

    pub(crate) fn runs(&self, owner: Owner) -> bool {
        self.answers.read().layer3.contains_key(&owner)
    }

    pub(crate) fn finds_flexnet_neighbors(&self) -> bool {
        self.find_flexnet_neighbors && self.runs(Owner::Flexnet)
    }

    pub(crate) fn takes_broadcast(&self, owner: Owner, path: &urf::ax25::codec::Path) -> bool {
        match owner {
            Owner::Netrom => self.runs(Owner::Netrom),
            Owner::Rose => false,
            Owner::Flexnet => self.finds_flexnet_neighbors() && path.digipeaters().is_empty(),
        }
    }

    pub(crate) fn flexnet_node(&self) -> Option<Addresses> {
        self.answers.read().flexnet
    }

    /// Which frames the port repeats.
    pub(crate) fn digipeat(&self) -> Digipeat {
        self.digipeat
    }

    #[cfg(test)]
    pub(crate) fn digipeat_n_n(&self) -> &[n_n::Alias] {
        &self.digipeat_n_n
    }

    pub(crate) fn passes(
        &self,
        frame: &mut urf::ax25::codec::Addressed,
        heard: &urf::ax25::codec::Ui,
        now: Instant,
    ) -> bool {
        let Some(passed) = self.passed(frame) else {
            return false;
        };
        let key = crate::dupe::Key {
            src: *heard.path().src_id(),
            dst: *heard.path().dst_id(),
            info: heard.info().clone(),
        };
        if !self.repeated.first(key, now) {
            return false;
        }
        *frame = passed;
        true
    }

    pub(crate) fn passed(
        &self,
        frame: &urf::ax25::codec::Addressed,
    ) -> Option<urf::ax25::codec::Addressed> {
        let local_id = self.local_id()?;
        let mut passed = frame.clone();
        let repeated = self.preempts(&mut passed, local_id)
            || n_n::repeat(passed.path_mut(), &self.digipeat_n_n, local_id);
        repeated.then_some(passed)
    }

    fn preempts(&self, frame: &mut urf::ax25::codec::Addressed, local_id: station::Id) -> bool {
        self.digipeat_preempt.is_some_and(|how| {
            let ours: Vec<station::Id> =
                std::iter::once(local_id).chain(self.digipeat_ids()).collect();
            preempt::preempt(frame.path_mut(), &ours, local_id, how)
        })
    }

    /// Default negotiated params for new links.
    pub(crate) fn default_params(&self) -> &NegotiatedParams {
        &self.default_params
    }

    pub(crate) fn params_in(&self, mode: Option<Mode>, digipeaters: usize) -> NegotiatedParams {
        let most = mode.and_then(|mode| mode.framing.largest_info(Modulus::Mod128, digipeaters));
        match most {
            Some(most) if most < self.default_params.max_info_len() => {
                self.default_params.with_max_info_len(most)
            }
            _ => self.default_params,
        }
    }

    pub(crate) fn paclen(&self) -> NonZeroU16 {
        self.paclen.ceiling()
    }

    pub(crate) fn paclen_in(&self, mode: Option<Mode>, digipeaters: usize) -> Range {
        let sure =
            mode.and_then(|mode| mode.framing.largest_sure_info(Modulus::Mod128, digipeaters));
        sure.map_or(self.paclen, |sure| self.paclen.held_to(sure))
    }

    pub(crate) fn counts(&self) -> Counts {
        *self.counts.lock()
    }

    pub(crate) fn tally(&self, tally: Tally, overhead: usize) {
        self.counts.lock().add(tally, overhead);
    }

    pub(crate) fn starting_size(&self, mode: Option<Mode>, digipeaters: usize) -> NonZeroU16 {
        let n1 = self.params_in(mode, digipeaters).max_info_len();
        let range = self.paclen_in(mode, digipeaters).held_to(n1);
        let loss = self.counts().loss().unwrap_or_default();
        paclen::effective(loss, overhead(Modulus::Mod8, digipeaters), range)
    }

    pub(crate) fn loss_and_starting_size(&self) -> (Option<Loss>, NonZeroU16) {
        let loss = self.counts().loss().and_then(Loss::new);
        (loss, self.starting_size(self.mode_to(None, None), 0))
    }

    pub(crate) fn neighbors_are(&self, neighbors: BTreeMap<station::Id, Neighbor>) {
        self.neighbors.write().configured = neighbors;
    }

    pub(crate) fn flexnet_ranges_are(&self, ranges: BTreeMap<station::Id, Addresses>) {
        self.neighbors.write().flexnet_ranges = ranges;
    }

    fn heard(&self) -> crate::sync::MutexGuard<'_, heard::Stations> {
        self.heard.lock()
    }

    pub(crate) fn hears(&self, path: &urf::ax25::codec::Path, arrival: heard::Arrival) {
        let neighbors = self.neighbors.read();
        let configured = |id| neighbors.configured.contains_key(&id);
        let (source, transmitter) = (*path.src_id(), n_n::transmitter(path));
        let mut heard = self.heard();
        if let Some(transmitter) = transmitter {
            heard.heard(transmitter, arrival, configured);
        }
        if transmitter != Some(source)
            && neighbors.configured.get(&source).is_some_and(Neighbor::is_relayed)
        {
            heard.heard(source, heard::Arrival { reception: None, ..arrival }, configured);
        }
    }

    pub(crate) fn sends(&self, path: &urf::ax25::codec::Path, bytes: usize, now: Instant) {
        let neighbors = self.neighbors.read();
        let configured = |id| neighbors.configured.contains_key(&id);
        let (destination, next) = (*path.dst_id(), path.next_hop());
        let mut heard = self.heard();
        heard.sent(next, bytes, configured, now);
        if next != destination
            && neighbors.configured.get(&destination).is_some_and(Neighbor::is_relayed)
        {
            heard.sent(destination, bytes, configured, now);
        }
    }

    pub(crate) fn sent_again(&self, to: station::Id, frames: u64, now: Instant) {
        self.heard().sent_again(to, frames, now);
    }

    pub(crate) fn last_heard(&self, station: station::Id) -> Option<Instant> {
        self.heard().last_heard(station)
    }

    pub(crate) fn observed(&self, now: Instant) -> BTreeMap<station::Id, heard::Observed> {
        let neighbors = self.neighbors.read();
        self.heard().observed(|id| neighbors.configured.contains_key(&id), now)
    }

    pub(crate) fn least_receive_limit(&self, neighbor: station::Id) -> u16 {
        let option = ax25::wire::Workaround::LongInfoFields;
        if self.long_info_fields || self.neighbor_has(neighbor, option) {
            LONG_INFO_FIELDS_LIMIT
        } else {
            protocol::ax25::LEAST_RECEIVE_LIMIT.get()
        }
    }

    pub(crate) fn neighbor_has(
        &self,
        neighbor: station::Id,
        option: ax25::wire::Workaround,
    ) -> bool {
        let neighbors = self.neighbors.read();
        neighbors.at(neighbor).is_some_and(|known| known.options.link.contains(&option))
    }

    pub(crate) fn call_options(&self, neighbor: station::Id) -> BTreeSet<rose::wire::Workaround> {
        let neighbors = self.neighbors.read();
        neighbors.at(neighbor).map(|known| known.options.call.clone()).unwrap_or_default()
    }

    pub(crate) fn no_diagnostics(&self, neighbor: station::Id) -> bool {
        let neighbors = self.neighbors.read();
        neighbors.at(neighbor).is_some_and(|known| known.options.no_diagnostics)
    }

    pub(crate) fn dce_when_restarts_cross(&self, neighbor: station::Id) -> bool {
        let neighbors = self.neighbors.read();
        neighbors.at(neighbor).is_some_and(|known| known.options.dce_when_restarts_cross)
    }

    pub(crate) fn calls_survive_link_reset(&self, neighbor: station::Id) -> bool {
        let neighbors = self.neighbors.read();
        neighbors.at(neighbor).is_some_and(|known| known.options.calls_survive_link_reset)
    }

    pub(crate) fn max_calls(&self, neighbor: station::Id) -> Option<MaxCalls> {
        let neighbors = self.neighbors.read();
        neighbors.at(neighbor)?.max_calls
    }

    pub(crate) fn neighbor_of(&self, station: station::Id) -> Option<station::Id> {
        self.neighbors.read().neighbor_of(station)
    }

    pub(crate) fn path_to(&self, neighbor: station::Id) -> Path {
        let neighbors = self.neighbors.read();
        neighbors.at(neighbor).map_or(Path::DIRECT, |known| known.via.clone())
    }

    pub(crate) fn mode_to(&self, next: Option<station::Id>, given: Option<Mode>) -> Option<Mode> {
        let default = match self.medium {
            crate::config::Medium::Radio(mode) => mode,
            crate::config::Medium::Wire { .. } => return None,
        };
        let neighbors = self.neighbors.read();
        let configured = next.and_then(|next| neighbors.at(next)?.mode);
        Some(given.or(configured).unwrap_or(default))
    }

    fn changing(&self, change: impl FnOnce(&Self)) -> Option<urf::packet::link::Port> {
        let before = self.described();
        change(self);
        let now = self.described();
        (now != before).then_some(now)
    }

    pub(crate) fn listed(&self, modes: Vec<Mode>) -> Option<urf::packet::link::Port> {
        self.changing(|mac| {
            *mac.modem_lists.write() = modes;
        })
    }

    pub(crate) fn hear_beacon(
        &self,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
        now: Instant,
    ) -> Option<urf::packet::link::Port> {
        use protocol::arngll::beacon::{Beacon, Param};
        let trusted = self.security.is_none() || info.security().is_some();
        if !trusted {
            return None;
        }
        let beacon = Beacon::parse(payload).ok()?;
        let mtu = beacon.params.iter().find_map(|param| match param {
            Param::PhyMtu(mtu) => Some(*mtu),
            _ => None,
        });
        self.changing(|mac| mac.announced().heard(info.src(), mtu, now))
    }

    pub(crate) fn announcements_lapse(&self, now: Instant) -> Option<urf::packet::link::Port> {
        self.changing(|mac| mac.announced().lapse(now))
    }

    fn announced(&self) -> crate::sync::MutexGuard<'_, crate::announced::Mtus> {
        self.announced.lock()
    }

    fn most_carried(&self) -> Option<NonZeroU16> {
        let announced = usize::from(self.announced().smallest()?.get());
        let mic = self.arngll.security.as_ref().map(|security| security.mic);
        let header = protocol::arngll::FrameInfo::longest_header(mic);
        let carried = u16::try_from(announced.checked_sub(header)?).ok()?;
        NonZeroU16::new(carried)
    }

    fn largest_frame(&self, mode: Option<Mode>) -> u32 {
        let ax25 = self.params_in(mode, 0).max_info_len();
        self.most_carried().map_or(ax25, |arngll| ax25.min(arngll)).get().into()
    }

    pub(crate) fn largest_arngll_packet(&self) -> NonZeroU16 {
        let configured = self.arngll.largest_packet;
        self.most_carried().map_or(configured, |most| most.min(configured))
    }

    fn offers(&self) -> Offers {
        let default = match self.medium {
            crate::config::Medium::Radio(mode) => mode,
            crate::config::Medium::Wire { .. } => return Offers::Wire,
        };
        let listed = self.modem_lists.read();
        let others = listed.iter().copied().filter(|mode| *mode != default);
        let modes = std::iter::once(default).chain(others).collect();
        Offers::Radio { default: Some(default), modes }
    }

    pub(crate) fn described(&self) -> urf::packet::link::Port {
        let mode = self.mode_to(None, None);
        let paclen = self.most_carried().map_or(self.paclen(), |most| most.min(self.paclen()));
        let arngll_protocol = urf::arngll::Protocol::new(self.arngll.protocol);
        urf::packet::link::Port {
            name: self.name.clone(),
            offers: self.offers(),
            bit_rate: self.baud_rate(mode).get(),
            largest_frame: self.largest_frame(mode),
            largest_arngll_packet: self.largest_arngll_packet(),
            paclen,
            arngll_protocol,
            loss: None,
            occupancy: None,
            effective_packet_size: None,
        }
    }

    /// Physical link baud rate.
    pub(crate) fn baud_rate(&self, mode: Option<Mode>) -> NonZeroU32 {
        mode.map_or(self.medium.rate(), |mode| mode.modulation.baud_rate())
    }

    pub(crate) fn link(&self, mode: Option<Mode>) -> urf::packet::link::Link {
        let mode = self.mode_to(None, mode);
        let medium = mode.map_or(urf::packet::link::Medium::Wire, |mode| {
            urf::packet::link::Medium::Radio(Some(mode))
        });
        urf::packet::link::Link {
            port: self.name.clone(),
            medium,
            bit_rate: self.baud_rate(mode).get(),
            largest_frame: self.largest_frame(mode),
        }
    }

    /// Kill timer duration.
    /// How long the port's medium may hold a copy of a frame, when it
    /// may duplicate or reorder them.
    pub(crate) fn frame_lifetime(&self) -> Option<Duration> {
        self.frame_lifetime
    }

    /// How long a link may go without user data before it is
    /// disconnected; none, for as long as it likes.
    pub(crate) fn kill_timeout(&self) -> Option<Duration> {
        self.kill_timeout
    }

    pub(crate) fn named_version_of(&self, station: station::Id) -> Option<Version> {
        if let Some(&version) = self.versions.peers.get(&station) {
            return Some(version);
        }
        self.neighbors.read().flexnet_neighbor_of(station)?;
        self.versions.flexnet_neighbors
    }

    pub(crate) fn version_of(&self, station: station::Id) -> Version {
        self.named_version_of(station).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests;
