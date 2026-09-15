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
//! and a partition or a hidden terminal can be laid out; and delays
//! delivery, through one ordered queue per channel so frames keep
//! their order, with carrier detect up on the channel while a frame
//! is on the air.  It is still not a channel simulator: nothing here
//! will find a timing bug that only shows up at 1200 baud.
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
use std::time::{Duration, Instant};

use clap::Parser;
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

pub mod modem {
    tonic::include_proto!("modem");
}

#[path = "../modem_listen.rs"]
mod modem_listen;
use modem_listen::Listen;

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
    #[arg(long = "loss", value_parser = parse_loss)]
    loss: Vec<(String, f64)>,

    /// The seed the losses are decided from.
    #[arg(long, default_value_t = 1)]
    seed: u64,

    /// Two channels that hear each other, as `a:b`: a frame on either
    /// is delivered on the other too.  Stations on channels linked
    /// through a third are hidden from each other.
    #[arg(long = "link", value_parser = parse_link)]
    links: Vec<(String, String)>,

    /// Milliseconds a frame takes to arrive.  Frames on a channel keep
    /// their order, and the channel's carrier is up while one is on
    /// the air.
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

/// Relay datagrams between a pair of AXIP peers, losing and delaying
/// them as the channel does.
///
/// One task, so the order a peer sent in is the order the other sees,
/// delay and all.  Nothing here decodes a frame: what crosses is what
/// arrived, and whether it crosses at all is the same seeded function
/// that decides it for the modem's own channels.
async fn relay(relay: Relay, index: u64, loss: f64, seed: u64, delay: Duration) {
    let socket = match tokio::net::UdpSocket::bind(relay.listen).await {
        Ok(socket) => socket,
        Err(e) => {
            tracing::error!(listen = %relay.listen, "cannot bind the relay: {e}");
            return;
        }
    };
    tracing::info!(
        channel = %relay.channel, listen = %relay.listen,
        peers = ?relay.peers, loss, "relaying AXIP"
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
        if lost(seed, index, nth, loss) {
            tracing::debug!(nth, %from, %to, "lost");
            continue;
        }
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if let Err(e) = socket.send_to(&buf[..len], to).await {
            tracing::warn!(%to, "the relay could not send: {e}");
        }
    }
}

fn parse_loss(text: &str) -> Result<(String, f64), String> {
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

fn parse_link(text: &str) -> Result<(String, String), String> {
    let (a, b) = text
        .split_once(':')
        .ok_or_else(|| format!("'{text}' is not a:b"))?;
    if a.is_empty() || b.is_empty() || a == b {
        return Err(format!("'{text}' does not link two channels"));
    }
    Ok((a.to_owned(), b.to_owned()))
}

/// Whether the `nth` frame on a channel is lost, given the share
/// `loss` of frames to lose and the run's `seed`: SplitMix64 over the
/// seed and the frame's number, so the same run loses the same frames.
fn lost(seed: u64, channel: u64, nth: u64, loss: f64) -> bool {
    if loss <= 0.0 {
        return false;
    }
    let mut z = seed
        .wrapping_add(channel.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(nth.wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let unit = (z >> 11) as f64 / (1u64 << 53) as f64;
    unit < loss
}

/// A frame on a channel, and the connection that put it there.
#[derive(Clone)]
struct OnAir {
    from: Option<std::net::SocketAddr>,
    frame: modem::Frame,
}

/// A frame waiting its delay on a channel.
struct Pending {
    due: Instant,
    on_air: OnAir,
}

/// One channel: its listeners, its carrier, its delay queue, and how
/// many frames were transmitted on it, for the losses.
struct Channel {
    index: u64,
    listeners: broadcast::Sender<OnAir>,
    carrier: watch::Sender<bool>,
    queue: mpsc::UnboundedSender<Pending>,
    transmitted: AtomicU64,
    loss: f64,
}

/// The channels served, at least one by construction, and the links
/// between them.
struct Channels {
    by_name: BTreeMap<String, Channel>,
    links: Vec<(String, String)>,
}

/// A channel's delay queue, as its delivery task reads it.
type Queue = mpsc::UnboundedReceiver<Pending>;

impl Channels {
    /// The channels, and each one's delay queue for its delivery
    /// task; `None` when no channel is named.
    fn new(
        names: &[String],
        loss: &[(String, f64)],
        links: &[(String, String)],
    ) -> Option<(Self, Vec<(String, Queue)>)> {
        if names.is_empty() {
            return None;
        }
        let mut by_name = BTreeMap::new();
        let mut queues = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let (queue, rx) = mpsc::unbounded_channel();
            queues.push((name.clone(), rx));
            by_name.insert(
                name.clone(),
                Channel {
                    index: index as u64,
                    listeners: broadcast::channel(CHANNEL_DEPTH).0,
                    carrier: watch::channel(false).0,
                    queue,
                    transmitted: AtomicU64::new(0),
                    loss: loss
                        .iter()
                        .find(|(n, _)| n == name)
                        .map_or(0.0, |(_, share)| *share),
                },
            );
        }
        Some((
            Self {
                by_name,
                links: links.to_vec(),
            },
            queues,
        ))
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
    delay: Duration,
}

impl Ether {
    /// The ether over `channels`, with each channel's delivery task
    /// started: it takes the queue's frames in order, each when its
    /// delay is up, with the carrier up while any is on the air.
    fn new(channels: Channels, queues: Vec<(String, Queue)>, seed: u64, delay: Duration) -> Self {
        let channels = std::sync::Arc::new(channels);
        for (name, mut rx) in queues {
            let carrier = channels.named(&name).expect("named").carrier.clone();
            let channels = std::sync::Arc::clone(&channels);
            tokio::spawn(async move {
                while let Some(pending) = rx.recv().await {
                    let _ = carrier.send(true);
                    tokio::time::sleep_until(pending.due.into()).await;
                    channels.deliver(pending.on_air);
                    if rx.is_empty() {
                        let _ = carrier.send(false);
                    }
                }
            });
        }
        Self {
            channels,
            seed,
            delay,
        }
    }

    fn channel(&self, name: &str) -> Result<&Channel, Status> {
        self.channels
            .named(name)
            .ok_or_else(|| Status::not_found(format!("unknown channel: '{name}'")))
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
        let own = request.remote_addr();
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
            Ok(OnAir { from, frame }) if from != own || own.is_none() => Some(Ok(frame)),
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
        let from = request.remote_addr();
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
        if lost(self.seed, channel.index, nth, channel.loss) {
            tracing::debug!(
                channel = %request.channel,
                bytes = request.payload.len(),
                nth,
                "a frame lost on the air"
            );
            return accepted;
        }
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
        if self.delay.is_zero() {
            self.channels.deliver(on_air);
        } else {
            let _ = channel.queue.send(Pending {
                due: Instant::now() + self.delay,
                on_air,
            });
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
        .map(|(channel, _)| channel)
        .chain(args.links.iter().flat_map(|(a, b)| [a, b]))
        .collect();
    for channel in named {
        if !args.channels.contains(channel) {
            return Err(format!("no channel '{channel}' to lose or link").into());
        }
    }
    let Some((channels, queues)) = Channels::new(&args.channels, &args.loss, &args.links) else {
        return Err("no channel to serve".into());
    };

    tracing::info!(
        listen = %args.listen,
        channels = ?channels.names(),
        loss = ?args.loss,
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
        let (index, loss) = (channel.index, channel.loss);
        tokio::spawn(relay(
            wanted.clone(),
            index,
            loss,
            args.seed,
            Duration::from_millis(args.delay),
        ));
    }

    let ether = Ether::new(
        channels,
        queues,
        args.seed,
        Duration::from_millis(args.delay),
    );
    modem_listen::serve(
        &args.listen,
        tonic::transport::Server::builder().add_service(ModemServer::new(ether)),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (channels, _) = Channels::new(&names, &[], &links).unwrap();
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
            from: None,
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

    #[tokio::test]
    async fn delayed_frames_keep_their_order_and_the_carrier_is_up_while_they_are_on_the_air() {
        let names = ["2m".to_owned()];
        let (channels, queues) = Channels::new(&names, &[], &[]).unwrap();
        let ether = Ether::new(channels, queues, 1, Duration::from_millis(50));
        let channel = ether.channels.named("2m").unwrap();
        let mut heard = channel.listeners.subscribe();
        let mut carrier = channel.carrier.subscribe();
        let frame = |byte: u8| OnAir {
            from: None,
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
        for byte in [1u8, 2, 3] {
            channel
                .queue
                .send(Pending {
                    due: start + Duration::from_millis(50),
                    on_air: frame(byte),
                })
                .unwrap();
        }
        carrier.changed().await.unwrap();
        assert!(*carrier.borrow_and_update(), "up while frames wait");
        let mut order = Vec::new();
        for _ in 0..3 {
            order.push(heard.recv().await.unwrap().frame.payload[0]);
        }
        assert_eq!(order, vec![1, 2, 3]);
        assert!(
            start.elapsed() >= Duration::from_millis(50),
            "not before the delay"
        );
        carrier.changed().await.unwrap();
        assert!(!*carrier.borrow_and_update(), "down once the air is clear");
    }
}
