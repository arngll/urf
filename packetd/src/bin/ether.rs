// SPDX-License-Identifier: MIT

//! A modem with no radio in it.
//!
//! ukza speaks to a modem over `modem.proto` and will not start
//! without one, so a station cannot be exercised — or two stations put
//! on the same channel — without hardware.  `ether` is that modem with
//! the radio taken out: every frame transmitted on a channel is
//! delivered to everyone listening on it.
//!
//! By default that is at once and without loss: a channel with no
//! propagation, no collisions, no noise and no delay, which isolates
//! the protocol and session machinery from the air.  Asked to, it
//! loses a share of a channel's frames, decided by a seeded pure
//! function so a run repeats exactly; links channels, so that
//! stations on different channels hear each other through the link
//! and a partition or a hidden terminal can be laid out; delays
//! delivery, with carrier detect up on the channel while a frame is
//! on the air; jitters each frame's delay by its own seeded share, so
//! frames overtake one another; and delivers a share of frames twice,
//! each copy with its own jitter.  It is still not a channel
//! simulator: nothing here will find a timing bug that only shows
//! up at 1200 baud.
//!
//! A station does not hear its own transmissions.  A half-duplex
//! radio cannot receive while it sends, and a station that did hear
//! itself would digipeat its own frames, acknowledge its own ARNGLL
//! frames, and count its own traffic as heard; so a frame is
//! delivered to every connection on the channel but the one that
//! transmitted it.
//!
//! Nothing is reported that was not measured: a frame has no signal
//! report and no timestamp, and carrier detect says only whether a
//! delayed frame is on the air.

// tonic returns Result<Response<T>, Status>, and Status is large.
// That is tonic's shape, not ours, and every handler here returns one.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use clap::Parser;
use tokio::sync::{broadcast, watch};
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

pub mod modem {
    tonic::include_proto!("modem");
}

#[path = "../listen.rs"]
mod listen;
use listen::{Connection, Listen, connection_of};

use modem::modem_server::{Modem, ModemServer};

/// How many frames a channel holds for a listener that is behind.
///
/// A real receiver misses what it is not listening for, so dropping is
/// the honest behaviour here; it is reported rather than hidden.
const CHANNEL_DEPTH: usize = 256;

#[derive(Parser)]
#[command(name = "ether", about = "A modem with no radio in it")]
struct Args {
    /// Address to serve the modem interface on.
    #[arg(long, default_value = "127.0.0.1:50051")]
    listen: Listen,

    /// Channels to serve.  Every station naming the same channel
    /// hears every other.
    #[arg(long = "channel", default_values_t = [String::from("2m")])]
    channels: Vec<String>,

    /// The share of a channel's frames lost on the air, as
    /// `channel=p` with p from 0 to 1; decided by the seed, so a run
    /// repeats exactly.
    #[arg(long = "loss", value_parser = parse_share)]
    loss: Vec<(String, f64)>,

    /// The share of a channel's frames delivered twice, as
    /// `channel=p`; the copy waits its own jitter, so it may arrive
    /// before the original or after it.
    #[arg(long = "duplicate", value_parser = parse_share)]
    duplicate: Vec<(String, f64)>,

    /// The most a frame on a channel waits on top of --delay, as
    /// `channel=ms`: each frame draws its own share of it from the
    /// seed, so frames overtake one another.
    #[arg(long = "jitter", value_parser = parse_jitter)]
    jitter: Vec<(String, u64)>,

    /// The seed the losses are decided from.
    #[arg(long, default_value_t = 1)]
    seed: u64,

    /// Two channels that hear each other, as `a:b`: a frame on either
    /// is delivered on the other too.  Stations on channels linked
    /// through a third are hidden from each other.
    #[arg(long = "link", value_parser = parse_link)]
    links: Vec<(String, String)>,

    /// Milliseconds a frame takes to arrive.  Frames keep their order
    /// unless the channel jitters, and the channel's carrier is up
    /// while one is on the air.
    #[arg(long, default_value_t = 0)]
    delay: u64,

    /// A pair of AXIP peers to relay between, losing and delaying as
    /// this channel does: `channel=listen,a,b`, each of the three a
    /// `host:port`.  A datagram from either peer goes to the other.
    ///
    /// A station that speaks AXIP over UDP rather than this modem --
    /// LinBPQ is the one that matters -- cannot be put on a channel
    /// any other way, so its links are exercised over a clean channel
    /// and nowhere else.  This is how it reaches a channel that loses.
    #[arg(long = "udp", value_parser = parse_udp)]
    udp: Vec<Relay>,
}

/// Two AXIP peers and the socket between them, on a named channel.
#[derive(Clone, Debug)]
struct Relay {
    channel: String,
    listen: std::net::SocketAddr,
    peers: [std::net::SocketAddr; 2],
}

fn parse_udp(text: &str) -> Result<Relay, String> {
    let (channel, rest) = text
        .split_once('=')
        .ok_or_else(|| format!("'{text}' is not channel=listen,a,b"))?;
    let addrs: Vec<&str> = rest.split(',').collect();
    let [listen, a, b] = addrs.as_slice() else {
        return Err(format!("'{rest}' is not listen,a,b"));
    };
    let parse = |what: &str, at: &str| {
        at.parse::<std::net::SocketAddr>()
            .map_err(|e| format!("'{at}' is not the {what} address: {e}"))
    };
    Ok(Relay {
        channel: channel.to_owned(),
        listen: parse("listen", listen)?,
        peers: [parse("first peer", a)?, parse("second peer", b)?],
    })
}

/// What a channel does to the frames on it: each decided per frame
/// by the run's seed, so a run replays.
#[derive(Clone, Copy, Debug, Default)]
struct Impairments {
    /// The share of frames lost.
    loss: f64,
    /// The share of frames delivered twice.
    duplicate: f64,
    /// What every frame waits.
    delay: Duration,
    /// The most a frame waits on top of that; each frame, and each
    /// copy, draws its own share, so frames overtake one another.
    jitter: Duration,
}

impl Impairments {
    /// How long the `copy`th delivery of the `nth` frame waits.
    fn wait(&self, seed: u64, channel: u64, nth: u64, copy: u64) -> Duration {
        self.delay + self.jitter.mul_f64(draw(seed, channel, nth, JITTER + copy))
    }
}

/// Relay datagrams between a pair of AXIP peers, losing, delaying,
/// jittering and duplicating them as the channel does.
///
/// Nothing here decodes a frame: what crosses is what arrived, and
/// whether it crosses at all, when, and how many times is the same
/// seeded function that decides it for the modem's own channels.
async fn relay(relay: Relay, index: u64, air: Impairments, seed: u64) {
    let socket = match tokio::net::UdpSocket::bind(relay.listen).await {
        Ok(socket) => std::sync::Arc::new(socket),
        Err(e) => {
            tracing::error!(listen = %relay.listen, "cannot bind the relay: {e}");
            return;
        }
    };
    match socket.local_addr() {
        Ok(at) => tracing::info!("the {} relay is listening on {at}", relay.channel),
        Err(e) => tracing::warn!(channel = %relay.channel, "the relay cannot say where it is: {e}"),
    }
    tracing::info!(
        channel = %relay.channel, listen = %relay.listen,
        peers = ?relay.peers, ?air, "relaying AXIP"
    );
    let mut buf = vec![0u8; 4096];
    let mut nth = 0u64;
    loop {
        let (len, from) = match socket.recv_from(&mut buf).await {
            Ok(got) => got,
            Err(e) => {
                tracing::warn!("the relay's socket: {e}");
                continue;
            }
        };
        let to = if from == relay.peers[0] {
            relay.peers[1]
        } else {
            relay.peers[0]
        };
        nth += 1;
        if lost(seed, index, nth, air.loss) {
            tracing::debug!(nth, %from, %to, "lost");
            continue;
        }
        let copies = if duplicated(seed, index, nth, air.duplicate) {
            tracing::debug!(nth, %from, %to, "a frame delivered twice");
            2
        } else {
            1
        };
        for copy in 0..copies {
            let wait = air.wait(seed, index, nth, copy);
            let datagram = buf[..len].to_vec();
            let socket = std::sync::Arc::clone(&socket);
            tokio::spawn(async move {
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
                if let Err(e) = socket.send_to(&datagram, to).await {
                    tracing::warn!(%to, "the relay could not send: {e}");
                }
            });
        }
    }
}

fn parse_share(text: &str) -> Result<(String, f64), String> {
    let (channel, share) = text
        .split_once('=')
        .ok_or_else(|| format!("'{text}' is not channel=p"))?;
    let share: f64 = share
        .parse()
        .map_err(|e| format!("'{share}' is not a share: {e}"))?;
    if !(0.0..=1.0).contains(&share) {
        return Err(format!("{share} is not between 0 and 1"));
    }
    Ok((channel.to_owned(), share))
}

fn parse_jitter(text: &str) -> Result<(String, u64), String> {
    let (channel, ms) = text
        .split_once('=')
        .ok_or_else(|| format!("'{text}' is not channel=ms"))?;
    let ms: u64 = ms
        .parse()
        .map_err(|e| format!("'{ms}' is not a number of milliseconds: {e}"))?;
    Ok((channel.to_owned(), ms))
}

fn parse_link(text: &str) -> Result<(String, String), String> {
    let (a, b) = text
        .split_once(':')
        .ok_or_else(|| format!("'{text}' is not a:b"))?;
    if a.is_empty() || b.is_empty() || a == b {
        return Err(format!("'{text}' does not link two channels"));
    }
    Ok((a.to_owned(), b.to_owned()))
}

/// The draws a frame is subject to; a copy's jitter is `JITTER` plus
/// its number, so the copies wait differently.
const LOSS: u64 = 0;
const DUPLICATE: u64 = 1;
const JITTER: u64 = 2;

/// A number in `[0, 1)` for the `nth` frame on a channel and a
/// `draw`: SplitMix64 over the seed, the channel, the frame's number
/// and the draw, so the same run makes the same decisions and each
/// decision about a frame is its own.
fn draw(seed: u64, channel: u64, nth: u64, draw: u64) -> f64 {
    let mut z = seed
        .wrapping_add(channel.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(nth.wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .wrapping_add(draw.wrapping_mul(0x94D0_49BB_1331_11EB))
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

/// Whether the `nth` frame on a channel is lost, given the share
/// `loss` of frames to lose.
fn lost(seed: u64, channel: u64, nth: u64, loss: f64) -> bool {
    loss > 0.0 && draw(seed, channel, nth, LOSS) < loss
}

/// Whether the `nth` frame on a channel is delivered twice, given the
/// share `duplicate` of frames to deliver twice.
fn duplicated(seed: u64, channel: u64, nth: u64, duplicate: f64) -> bool {
    duplicate > 0.0 && draw(seed, channel, nth, DUPLICATE) < duplicate
}

/// A frame on a channel, and the connection that put it there.
#[derive(Clone)]
struct OnAir {
    from: Connection,
    frame: modem::Frame,
}

/// One channel: its listeners, its carrier, how many frames are on
/// the air, how many were transmitted on it (for the draws), and
/// what it does to them.
struct Channel {
    index: u64,
    listeners: broadcast::Sender<OnAir>,
    carrier: watch::Sender<bool>,
    on_the_air: std::sync::Arc<AtomicU64>,
    transmitted: AtomicU64,
    air: Impairments,
}

/// The channels served, at least one by construction, and the links
/// between them.
struct Channels {
    by_name: BTreeMap<String, Channel>,
    links: Vec<(String, String)>,
}

impl Channels {
    /// The channels; `None` when no channel is named.
    fn new(
        names: &[String],
        loss: &[(String, f64)],
        duplicate: &[(String, f64)],
        jitter: &[(String, u64)],
        links: &[(String, String)],
        delay: Duration,
    ) -> Option<Self> {
        if names.is_empty() {
            return None;
        }
        let share = |table: &[(String, f64)], name: &str| {
            table
                .iter()
                .find(|(n, _)| n == name)
                .map_or(0.0, |(_, share)| *share)
        };
        let mut by_name = BTreeMap::new();
        for (index, name) in names.iter().enumerate() {
            by_name.insert(
                name.clone(),
                Channel {
                    index: index as u64,
                    listeners: broadcast::channel(CHANNEL_DEPTH).0,
                    carrier: watch::channel(false).0,
                    on_the_air: std::sync::Arc::new(AtomicU64::new(0)),
                    transmitted: AtomicU64::new(0),
                    air: Impairments {
                        loss: share(loss, name),
                        duplicate: share(duplicate, name),
                        delay,
                        jitter: Duration::from_millis(
                            jitter
                                .iter()
                                .find(|(n, _)| n == name)
                                .map_or(0, |(_, ms)| *ms),
                        ),
                    },
                },
            );
        }
        Some(Self {
            by_name,
            links: links.to_vec(),
        })
    }

    fn named(&self, name: &str) -> Option<&Channel> {
        self.by_name.get(name)
    }

    fn names(&self) -> Vec<String> {
        self.by_name.keys().cloned().collect()
    }

    /// The channels a frame on `channel` is heard on: itself, and
    /// every channel linked to it.
    fn audience<'a>(&'a self, channel: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        std::iter::once(channel).chain(self.links.iter().filter_map(move |(a, b)| {
            if a == channel {
                Some(b.as_str())
            } else if b == channel {
                Some(a.as_str())
            } else {
                None
            }
        }))
    }

    /// Deliver a frame transmitted on its channel to everyone who
    /// hears that channel, each hearing it on their own.
    fn deliver(&self, on_air: OnAir) {
        let transmitted_on = on_air.frame.channel.clone();
        for name in self.audience(&transmitted_on) {
            let Some(channel) = self.by_name.get(name) else {
                continue;
            };
            let mut heard = on_air.clone();
            heard.frame.channel = name.to_owned();
            // No listeners is not an error: transmitting into an
            // empty channel is what a station does most of the time.
            let _ = channel.listeners.send(heard);
        }
    }
}

struct Ether {
    channels: std::sync::Arc<Channels>,
    seed: u64,
}

impl Ether {
    fn new(channels: Channels, seed: u64) -> Self {
        Self {
            channels: std::sync::Arc::new(channels),
            seed,
        }
    }

    fn channel(&self, name: &str) -> Result<&Channel, Status> {
        self.channels
            .named(name)
            .ok_or_else(|| Status::not_found(format!("unknown channel: '{name}'")))
    }

    /// Put a frame on the air for `wait`, then deliver it; the
    /// channel's carrier is up while any frame is on the air.  A
    /// frame that waits nothing is delivered now.
    fn deliver_after(&self, channel: &Channel, on_air: OnAir, wait: Duration) {
        if wait.is_zero() {
            self.channels.deliver(on_air);
            return;
        }
        let channels = std::sync::Arc::clone(&self.channels);
        let carrier = channel.carrier.clone();
        let on_the_air = std::sync::Arc::clone(&channel.on_the_air);
        if on_the_air.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = carrier.send(true);
        }
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            channels.deliver(on_air);
            if on_the_air.fetch_sub(1, Ordering::SeqCst) == 1 {
                let _ = carrier.send(false);
            }
        });
    }
}

/// A carrier-detect event for `channel` saying `up`.
fn carrier_event(channel: &str, up: bool) -> modem::DcdEvent {
    modem::DcdEvent {
        channel: channel.to_owned(),
        carrier_detected: up,
        signal_rms: 0.0,
        noise_rms: 0.0,
        snr_db: 0.0,
        timestamp_ns: 0,
    }
}

#[tonic::async_trait]
impl Modem for Ether {
    type ReceiveFramesStream = Pin<Box<dyn Stream<Item = Result<modem::Frame, Status>> + Send>>;

    async fn receive_frames(
        &self,
        request: Request<modem::ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        // One stream delivers every channel, as the real modem does;
        // each frame says which channel it came off.  What this
        // connection transmitted itself is not delivered back to it.
        let own = connection_of(&request)?;
        let mut subscriptions = self
            .channels
            .by_name
            .values()
            .map(|c| c.listeners.subscribe());
        let first = subscriptions.next().expect("at least one channel");
        let merged = subscriptions.fold(
            Box::pin(tokio_stream::wrappers::BroadcastStream::new(first))
                as Pin<Box<dyn Stream<Item = _> + Send>>,
            |acc, next| Box::pin(acc.merge(tokio_stream::wrappers::BroadcastStream::new(next))),
        );
        let stream = merged.filter_map(move |item| match item {
            Ok(OnAir { from, frame }) if from != own => Some(Ok(frame)),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(error = ?e, "a listener fell behind and missed frames");
                None
            }
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn transmit(
        &self,
        request: Request<modem::TransmitRequest>,
    ) -> Result<Response<modem::TransmitResponse>, Status> {
        let from = connection_of(&request)?;
        let request = request.into_inner();
        let Ok(channel) = self.channel(&request.channel) else {
            return Ok(Response::new(modem::TransmitResponse {
                accepted: false,
                error: format!("unknown channel: '{}'", request.channel),
            }));
        };
        // The air took it either way; what it does with it is below.
        let accepted = Ok(Response::new(modem::TransmitResponse {
            accepted: true,
            error: String::new(),
        }));
        let nth = channel.transmitted.fetch_add(1, Ordering::Relaxed);
        if lost(self.seed, channel.index, nth, channel.air.loss) {
            tracing::debug!(
                channel = %request.channel,
                bytes = request.payload.len(),
                nth,
                "a frame lost on the air"
            );
            return accepted;
        }
        let copies = if duplicated(self.seed, channel.index, nth, channel.air.duplicate) {
            tracing::debug!(
                channel = %request.channel,
                bytes = request.payload.len(),
                nth,
                "a frame delivered twice"
            );
            2
        } else {
            1
        };
        tracing::debug!(
            channel = %request.channel,
            bytes = request.payload.len(),
            "delivering a frame"
        );
        // Nothing here measured a signal or kept a clock, so the frame
        // says nothing of either.
        let frame = modem::Frame {
            channel: request.channel,
            modulation: request.modulation,
            framing: request.framing,
            payload: request.payload,
            signal: None,
            timestamp_ns: 0,
        };
        let on_air = OnAir { from, frame };
        for copy in 0..copies {
            let wait = channel.air.wait(self.seed, channel.index, nth, copy);
            self.deliver_after(channel, on_air.clone(), wait);
        }
        accepted
    }

    type WatchDcdStream = Pin<Box<dyn Stream<Item = Result<modem::DcdEvent, Status>> + Send>>;

    async fn watch_dcd(
        &self,
        request: Request<modem::DcdRequest>,
    ) -> Result<Response<Self::WatchDcdStream>, Status> {
        let name = request.into_inner().channel;
        let channel = self.channel(&name)?;
        // The carrier is up while a delayed frame is on the air, and
        // never otherwise: there is nothing else to detect.  The state
        // now, then each change.
        let changes = tokio_stream::wrappers::WatchStream::new(channel.carrier.subscribe());
        let stream = changes.map(move |up| Ok(carrier_event(&name, up)));
        Ok(Response::new(Box::pin(stream)))
    }

    async fn get_dcd(
        &self,
        request: Request<modem::DcdRequest>,
    ) -> Result<Response<modem::DcdEvent>, Status> {
        let name = request.into_inner().channel;
        let channel = self.channel(&name)?;
        let up = *channel.carrier.borrow();
        Ok(Response::new(carrier_event(&name, up)))
    }

    async fn list_channels(
        &self,
        _: Request<modem::ListChannelsRequest>,
    ) -> Result<Response<modem::ListChannelsResponse>, Status> {
        Ok(Response::new(modem::ListChannelsResponse {
            channels: self
                .channels
                .names()
                .into_iter()
                .map(|name| modem::ChannelInfo {
                    channel: name,
                    audio_device: "none".into(),
                    sample_rate: 0,
                    modulations: vec![],
                    framing: vec![],
                })
                .collect(),
        }))
    }

    async fn get_channel_stats(
        &self,
        _: Request<modem::ChannelStatsRequest>,
    ) -> Result<Response<modem::ChannelStatsResponse>, Status> {
        // Counting frames is a real modem's business; this one keeps
        // no statistics rather than reporting zeros that look like a
        // quiet channel.
        Err(Status::unimplemented("this modem keeps no statistics"))
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args = Args::parse();
    let named: Vec<&String> = args
        .loss
        .iter()
        .chain(args.duplicate.iter())
        .map(|(channel, _)| channel)
        .chain(args.jitter.iter().map(|(channel, _)| channel))
        .chain(args.links.iter().flat_map(|(a, b)| [a, b]))
        .collect();
    for channel in named {
        if !args.channels.contains(channel) {
            return Err(format!("no channel '{channel}' to impair or link").into());
        }
    }
    let delay = Duration::from_millis(args.delay);
    let Some(channels) = Channels::new(
        &args.channels,
        &args.loss,
        &args.duplicate,
        &args.jitter,
        &args.links,
        delay,
    ) else {
        return Err("no channel to serve".into());
    };

    tracing::info!(
        listen = %args.listen,
        channels = ?channels.names(),
        loss = ?args.loss,
        duplicate = ?args.duplicate,
        jitter_ms = ?args.jitter,
        seed = args.seed,
        links = ?args.links,
        delay_ms = args.delay,
        "delivering frames"
    );
    for wanted in &args.udp {
        if !args.channels.contains(&wanted.channel) {
            return Err(format!("no channel '{}' to relay on", wanted.channel).into());
        }
        let channel = channels
            .named(&wanted.channel)
            .expect("the channel was just checked");
        tokio::spawn(relay(wanted.clone(), channel.index, channel.air, args.seed));
    }

    let ether = Ether::new(channels, args.seed);
    let bound = listen::bind(&args.listen).await?;
    tracing::info!("ether is listening on {}", bound.at()?);
    listen::serve(
        bound,
        tonic::transport::Server::builder().add_service(ModemServer::new(ether)),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn which_frames_are_lost_is_decided_by_the_seed_and_nothing_else() {
        // Seed 1, channel 0, a third lost: the same run loses the same
        // frames, and another seed loses others.
        let first: Vec<bool> = (0..12).map(|nth| lost(1, 0, nth, 1.0 / 3.0)).collect();
        assert_eq!(
            first,
            (0..12)
                .map(|nth| lost(1, 0, nth, 1.0 / 3.0))
                .collect::<Vec<_>>()
        );
        assert!(first.iter().any(|l| *l) && !first.iter().all(|l| *l));
        let other: Vec<bool> = (0..12).map(|nth| lost(2, 0, nth, 1.0 / 3.0)).collect();
        assert_ne!(first, other);
        // Nothing is lost at 0, everything at 1.
        assert!((0..100).all(|nth| !lost(7, 0, nth, 0.0)));
        assert!((0..100).all(|nth| lost(7, 0, nth, 1.0)));
        // About a third, over many.
        let share = (0..3000).filter(|nth| lost(3, 1, *nth, 1.0 / 3.0)).count();
        assert!((900..=1100).contains(&share), "{share} of 3000");
    }

    #[test]
    fn a_frame_is_heard_on_its_channel_and_on_those_linked_to_it_as_theirs() {
        let names = ["2m".to_owned(), "70cm".to_owned(), "23cm".to_owned()];
        let links = [("2m".to_owned(), "70cm".to_owned())];
        let channels = Channels::new(&names, &[], &[], &[], &links, Duration::ZERO).unwrap();
        assert_eq!(
            channels.audience("2m").collect::<Vec<_>>(),
            vec!["2m", "70cm"]
        );
        assert_eq!(
            channels.audience("70cm").collect::<Vec<_>>(),
            vec!["70cm", "2m"]
        );
        assert_eq!(channels.audience("23cm").collect::<Vec<_>>(), vec!["23cm"]);

        let mut on_70cm = channels.named("70cm").unwrap().listeners.subscribe();
        let mut on_23cm = channels.named("23cm").unwrap().listeners.subscribe();
        channels.deliver(OnAir {
            from: Connection(1),
            frame: modem::Frame {
                channel: "2m".into(),
                modulation: 0,
                framing: 0,
                payload: vec![1, 2, 3],
                signal: None,
                timestamp_ns: 0,
            },
        });
        let heard = on_70cm.try_recv().expect("heard through the link");
        assert_eq!(
            heard.frame.channel, "70cm",
            "heard as the listener's own channel"
        );
        assert_eq!(heard.frame.payload, vec![1, 2, 3]);
        assert!(on_23cm.try_recv().is_err(), "23cm is not linked");
    }

    #[test]
    fn duplicates_and_jitter_are_decided_by_the_seed_and_each_draw_is_its_own() {
        let twice: Vec<bool> = (0..12).map(|nth| duplicated(1, 0, nth, 0.5)).collect();
        assert_eq!(
            twice,
            (0..12)
                .map(|nth| duplicated(1, 0, nth, 0.5))
                .collect::<Vec<_>>()
        );
        assert!(twice.iter().any(|d| *d) && !twice.iter().all(|d| *d));
        assert!((0..100).all(|nth| !duplicated(7, 0, nth, 0.0)));
        assert!((0..100).all(|nth| duplicated(7, 0, nth, 1.0)));
        // Losing and duplicating are different draws of the same frame.
        let lost_half: Vec<bool> = (0..64).map(|nth| lost(3, 1, nth, 0.5)).collect();
        let twice_half: Vec<bool> = (0..64).map(|nth| duplicated(3, 1, nth, 0.5)).collect();
        assert_ne!(lost_half, twice_half);

        let air = Impairments {
            delay: Duration::from_millis(10),
            jitter: Duration::from_millis(100),
            ..Impairments::default()
        };
        let waits: Vec<Duration> = (0..8).map(|nth| air.wait(5, 0, nth, 0)).collect();
        assert_eq!(
            waits,
            (0..8).map(|nth| air.wait(5, 0, nth, 0)).collect::<Vec<_>>()
        );
        assert!(
            waits
                .iter()
                .all(|w| (Duration::from_millis(10)..Duration::from_millis(110)).contains(w))
        );
        assert!(
            waits.windows(2).any(|w| w[0] > w[1]),
            "some frame overtakes another"
        );
        assert_ne!(
            air.wait(5, 0, 3, 0),
            air.wait(5, 0, 3, 1),
            "a copy waits its own jitter"
        );
        let still = Impairments {
            delay: Duration::from_millis(10),
            ..Impairments::default()
        };
        assert!((0..8).all(|nth| still.wait(5, 0, nth, 0) == Duration::from_millis(10)));
    }

    #[tokio::test]
    async fn frames_on_the_air_hold_the_carrier_up_and_a_shorter_wait_overtakes_a_longer_one() {
        let names = ["2m".to_owned()];
        let channels = Channels::new(&names, &[], &[], &[], &[], Duration::ZERO).unwrap();
        let ether = Ether::new(channels, 1);
        let channel = ether.channels.named("2m").unwrap();
        let mut heard = channel.listeners.subscribe();
        let mut carrier = channel.carrier.subscribe();
        let frame = |byte: u8| OnAir {
            from: Connection(1),
            frame: modem::Frame {
                channel: "2m".into(),
                modulation: 0,
                framing: 0,
                payload: vec![byte],
                signal: None,
                timestamp_ns: 0,
            },
        };
        let start = Instant::now();
        ether.deliver_after(channel, frame(1), Duration::from_millis(80));
        ether.deliver_after(channel, frame(2), Duration::from_millis(20));
        carrier.changed().await.unwrap();
        assert!(*carrier.borrow_and_update(), "up while frames wait");
        let mut order = Vec::new();
        for _ in 0..2 {
            order.push(heard.recv().await.unwrap().frame.payload[0]);
        }
        assert_eq!(order, vec![2, 1], "the shorter wait arrives first");
        assert!(
            start.elapsed() >= Duration::from_millis(80),
            "not before its wait"
        );
        carrier.changed().await.unwrap();
        assert!(!*carrier.borrow_and_update(), "down once the air is clear");
        ether.deliver_after(channel, frame(3), Duration::ZERO);
        assert_eq!(
            heard.recv().await.unwrap().frame.payload,
            vec![3],
            "delivered now"
        );
        assert!(
            !*carrier.borrow(),
            "nothing waited, so the carrier stayed down"
        );
    }

    #[tokio::test]
    async fn what_a_station_transmits_is_heard_by_the_others_and_not_by_itself() {
        let names = ["2m".to_owned()];
        let channels = Channels::new(&names, &[], &[], &[], &[], Duration::ZERO).unwrap();
        let ether = Ether::new(channels, 1);
        let on = |connection: u64| {
            let mut request = Request::new(modem::ReceiveRequest {});
            request.extensions_mut().insert(Connection(connection));
            request
        };
        let mut one = ether.receive_frames(on(1)).await.unwrap().into_inner();
        let mut two = ether.receive_frames(on(2)).await.unwrap().into_inner();

        let mut transmit = Request::new(modem::TransmitRequest {
            channel: "2m".into(),
            modulation: 0,
            framing: 0,
            payload: vec![7],
        });
        transmit.extensions_mut().insert(Connection(1));
        ether.transmit(transmit).await.unwrap();

        assert_eq!(
            two.next().await.unwrap().unwrap().payload,
            vec![7],
            "the other station hears it"
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), one.next())
                .await
                .is_err(),
            "the one that transmitted does not hear itself"
        );
    }
}
