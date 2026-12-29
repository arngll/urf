// SPDX-License-Identifier: ISC

//! A frame transport over UDP, shaped like a modem.
//!
//! ax25ipd's job: packetd speaks to a modem over `modem.proto`, and a
//! station whose "radio" is the Internet needs one that moves frames
//! in UDP datagrams instead of audio.  Each channel here has one peer
//! or several, each a host and port; a frame transmitted on the channel
//! goes to the peer its next station is at, or, if it is a broadcast the
//! channel names, to all of them, and a datagram from a peer is a frame
//! received on it.
//!
//! The wire form is LinBPQ's and ax25ipd's: the frame's bytes, then a
//! two-byte CRC-16/X.25 trailer, low byte first.  The trailer is
//! checked and stripped before delivery, so what packetd sees is what
//! was on the air, and an ARNGLL acknowledgment's CRC matches.  A
//! nine-byte datagram is a keepalive, not a frame, and is dropped.
//! AX.25 and ARNGLL bytes alike are received: that is what ARNGLL over
//! UDP means, since neither specification defines an encapsulation.
//!
//! A peer has an MTU, and a frame that would not fit with its trailer
//! is refused rather than fragmented; LinBPQ reads 500 bytes.
//!
//! A channel's peer may instead be at the other end of a TCP
//! connection, as LinBPQ's AXIP port reaches one with `TCP-Master`
//! (it connects) or `TCP-Slave` (it listens).  On the stream each frame
//! is a KISS frame: FEND, the frame's bytes and trailer with FEND and
//! FESC escaped, FEND.  The connection is made again when it is lost,
//! and a frame transmitted while there is none is refused, since
//! LinBPQ drops one then.
//!
//! A channel may instead serve a KISS host over TCP, as a KISS TNC's
//! TCP port does: the host connects, as JNOS2's `winrpr` interface and
//! Direwolf's KISS clients do.  There each frame is a KISS data frame,
//! FEND, the command byte for TNC port 0, the frame's bytes escaped,
//! FEND, with no trailer, since a TNC checks the FCS on the air.  A
//! command byte that is not a data frame on port 0 sets a TNC up or
//! names another port, and what it holds is dropped.

// tonic returns Result<Response<T>, Status>, and Status is large.
// That is tonic's shape, not ours, and every handler here returns one.
#![allow(clippy::result_large_err)]

use bytes::{Bytes, BytesMut};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt::Display;
use std::net::SocketAddr;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use clap::Parser;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_stream::{Stream, StreamExt};
use tokio_util::codec::{Decoder, Encoder, FramedRead, LengthDelimitedCodec};
use tonic::{Request, Response, Status, Streaming};
use urf::ax25::codec::Frame;
use urf::kiss::{Delimited, FEND, fended, longest_escaped, unescaped};
use urf::station::{self, Callsign};
use urf_protocol::ax25::Pid;

pub use modem_api as modem;

use listen::Listen;
use packetd::modems::{
    self, CHANNEL_DEPTH, accepted, carrier_event, every_channel, named, no_channel, refused,
    unknown_channel,
};
use urf::listen;
use urf::port_file::Listeners;
use urf::retry::Backoff;
use urf::tcp::{Limits, end_if_gone_or_unread};

use callers::{Expected, accept};
use config::{Bind, Config, DEFAULT_MTU, Reach, Remote, Socket};
use modem::modem_server::{Modem, ModemServer};
use peer::{NameLookup, SystemResolver};
use routes::NotSent;
use sockets::{Sockets, Udp};
use stations::{Address, Stations};

#[path = "axinetd/callers.rs"]
mod callers;
#[path = "axinetd/config.rs"]
mod config;
#[path = "axinetd/heard.rs"]
mod heard;
#[path = "axinetd/peer.rs"]
mod peer;
#[path = "axinetd/routes.rs"]
mod routes;
#[path = "axinetd/sockets.rs"]
mod sockets;
#[path = "axinetd/stations.rs"]
mod stations;
#[cfg(test)]
#[path = "axinetd/testing.rs"]
mod testing;

/// What CRC-16/X.25 leaves over a frame and its own trailer, once
/// the algorithm's final complement is applied: the residue 0xF0B8,
/// complemented.
const GOOD: u16 = 0x0F47;

/// The length of a keepalive datagram, which is not a frame.
const KEEPALIVE: usize = 9;

const LONGEST_BODY: usize = 65_535;

/// KISS's command byte for a data frame on TNC port 0.
const DATA: u8 = 0x00;

/// How long, at most, a TCP channel waits before connecting again.
const RECONNECT: Duration = Duration::from_secs(5);

const FIRST_RECONNECT: Duration = Duration::from_millis(100);

const PEER_LIMITS: Limits = Limits {
    probe_after: Duration::from_secs(30),
    probe_every: Duration::from_secs(15),
    most_unread: Duration::from_secs(90),
};

/// What a frame is on the wire to a peer, before any escaping or length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    /// The frame and its CRC-16/X.25 trailer: LinBPQ's and ax25ipd's,
    /// in a datagram or on LinBPQ's AX/TCP stream.
    Trailer,
    /// A KISS data frame: the command byte for TNC port 0, then the
    /// frame.
    Kiss,
    Xaxtcp,
}

impl Framing {
    /// `frame` as this framing puts it on the wire.
    fn body(self, frame: &[u8]) -> Vec<u8> {
        match self {
            Self::Trailer | Self::Xaxtcp => with_trailer(frame),
            Self::Kiss => [&[DATA][..], frame].concat(),
        }
    }

    fn on_stream(self, body: &[u8]) -> std::io::Result<Vec<u8>> {
        match self {
            Self::Trailer | Self::Kiss => Ok(fended(body)),
            Self::Xaxtcp => {
                let mut record = BytesMut::new();
                length_delimited().encode(body, &mut record)?;
                Ok(record.into())
            }
        }
    }

    /// The frame in `body`, if it holds one.
    fn frame_in(self, body: &[u8]) -> Option<&[u8]> {
        match self {
            Self::Trailer | Self::Xaxtcp => frame_in(body),
            Self::Kiss => match body.split_first() {
                Some((&DATA, frame)) if !frame.is_empty() => Some(frame),
                _ => None,
            },
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Trailer => "tcp",
            Self::Kiss => "kiss",
            Self::Xaxtcp => "xaxtcp",
        }
    }

    /// What [`body`](Self::body) adds to a frame.
    fn adds(self) -> &'static str {
        match self {
            Self::Trailer | Self::Xaxtcp => "the trailer",
            Self::Kiss => "the command byte",
        }
    }
}

/// A stream of frames between FENDs, or each after its length, framed
/// as its [`Framing`] says.  Decoding takes each delimited piece as it
/// completes and hands on the frames in it; a keepalive, a corrupt frame
/// or a KISS command is skipped, and what follows the last whole piece
/// waits for more.
fn delimited(framing: Framing) -> Pieces {
    let decode: fn(&[u8]) -> Result<Vec<u8>, ()> = match framing {
        Framing::Trailer => |raw| read(Framing::Trailer, raw),
        Framing::Kiss => |raw| read(Framing::Kiss, raw),
        Framing::Xaxtcp => return Pieces::AfterLengths(length_delimited()),
    };
    Pieces::BetweenFends(Delimited::new(FEND, longest_escaped(LONGEST_BODY), decode))
}

enum Pieces {
    BetweenFends(Delimited<()>),
    AfterLengths(LengthDelimitedCodec),
}

impl Decoder for Pieces {
    type Item = Vec<u8>;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> std::io::Result<Option<Vec<u8>>> {
        match self {
            Self::BetweenFends(delimited) => delimited.decode(src),
            Self::AfterLengths(codec) => {
                while let Some(body) = codec.decode(src)? {
                    if let Some(frame) = Framing::Xaxtcp.frame_in(&body) {
                        return Ok(Some(frame.to_vec()));
                    }
                }
                Ok(None)
            }
        }
    }
}

fn length_delimited() -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder().big_endian().length_field_type::<u16>().new_codec()
}

fn read(framing: Framing, raw: &[u8]) -> Result<Vec<u8>, ()> {
    framing.frame_in(&unescaped(raw)).map(<[u8]>::to_vec).ok_or(())
}

/// A frame's bytes with their trailer, as a datagram to a peer.
fn with_trailer(frame: &[u8]) -> Vec<u8> {
    let mut datagram = Vec::with_capacity(frame.len() + 2);
    datagram.extend_from_slice(frame);
    datagram.extend_from_slice(&protocol::fcs::X25.checksum(frame).to_le_bytes());
    datagram
}

/// The frame in a datagram, if it is one: not a keepalive, and its
/// trailer agrees with its bytes.
fn frame_in(datagram: &[u8]) -> Option<&[u8]> {
    if datagram.len() == KEEPALIVE || datagram.len() < 3 {
        return None;
    }
    if protocol::fcs::X25.checksum(datagram) != GOOD {
        return None;
    }
    Some(&datagram[..datagram.len() - 2])
}

fn first_frame(alias: Callsign, from: station::Id) -> Bytes {
    Frame::ui(alias.into(), from, &[], Pid::NoLayer3, &[]).encode()
}

#[derive(Parser)]
#[command(name = "axinetd", about = "A frame transport over UDP or TCP, shaped like a modem")]
struct Args {
    #[arg(
        value_name = "FILE",
        conflicts_with_all = [
            "listen", "bind", "peers", "tcp_connects", "tcp_listens", "kiss_listens", "mtu",
        ],
        help = "The configuration file, which is given in place of every option but --check and --port-file"
    )]
    file: Option<std::path::PathBuf>,

    #[arg(long, requires = "file", help = "Check the file, say what it holds, and exit")]
    check: bool,

    /// Address to serve the modem interface on.
    #[arg(long, default_value = "127.0.0.1:50051")]
    listen: Listen,

    /// The UDP address to send from and receive on.
    #[arg(long, default_value = "0.0.0.0:10093")]
    bind: SocketAddr,

    /// A channel and a UDP peer on it, as `name=host:port`.  A frame
    /// for a station heard from the peer goes to the peer, and every
    /// datagram from the peer is a frame received on the channel.
    #[arg(long = "peer", value_parser = parse_channel::<peer::Address>)]
    peers: Vec<(String, peer::Address)>,

    /// A channel whose peer listens for TCP, as `name=host:port`: this
    /// end connects, as LinBPQ's `TCP-Master` does.
    #[arg(long = "tcp-connect", value_parser = parse_channel::<peer::Address>)]
    tcp_connects: Vec<(String, peer::Address)>,

    /// A channel whose peer connects over TCP, as `name=address:port`
    /// to listen on, as LinBPQ's `TCP-Slave` does.
    #[arg(long = "tcp-listen", value_parser = parse_channel::<SocketAddr>)]
    tcp_listens: Vec<(String, SocketAddr)>,

    /// A channel whose peer is a KISS host that connects over TCP, as
    /// `name=address:port` to listen on, as a KISS TNC's TCP port does.
    #[arg(long = "kiss-listen", value_parser = parse_channel::<SocketAddr>)]
    kiss_listens: Vec<(String, SocketAddr)>,

    /// The largest frame a peer reads, with what its framing adds.
    #[arg(long, default_value_t = DEFAULT_MTU)]
    mtu: usize,

    #[arg(long, help = "Write the addresses it bound to this file, as JSON")]
    port_file: Option<camino::Utf8PathBuf>,
}

impl Args {
    /// Every channel the arguments name, and how a peer is reached.
    fn config(&self) -> Config {
        let mut config = Config {
            listen: self.listen.clone(),
            mtu: self.mtu,
            udp: Vec::new(),
            tcp: Vec::new(),
            channels: Vec::new(),
        };
        if !self.peers.is_empty() {
            let bind = Bind::One(self.bind);
            config.udp.push(Socket { name: "udp".into(), listed_as: "udp".into(), bind });
        }
        for (channel, peer) in &self.peers {
            config.add_peer(channel, Remote::Udp { socket: 0, peer: peer.clone() });
        }
        for (channel, peer) in &self.tcp_connects {
            config.add_peer(channel, Remote::TcpConnect(peer.clone()));
        }
        for (channel, address) in &self.tcp_listens {
            config.add_listener(channel, *address, Framing::Trailer);
        }
        for (channel, address) in &self.kiss_listens {
            config.add_listener(channel, *address, Framing::Kiss);
        }
        config
    }
}

fn configured(args: &Args) -> anyhow::Result<Config> {
    if let Some(file) = &args.file {
        return Ok(urf::kdl::read(file, Config::parse)?);
    }
    let config = args.config();
    if config.channels.is_empty() {
        anyhow::bail!(
            "a file is needed, or a channel: --peer, --tcp-connect, --tcp-listen or --kiss-listen"
        );
    }
    Ok(config)
}

fn parse_channel<T>(text: &str) -> Result<(String, T), String>
where
    T: FromStr,
    T::Err: Display,
{
    named(text, "name=host:port", "host:port")
}

/// How a channel sends to a peer.
enum Peer {
    Udp {
        socket: usize,
        address: watch::Receiver<Option<SocketAddr>>,
    },
    /// The stream task writes what is put here while it holds a
    /// connection.  The outbox is closed while it holds none.
    Tcp {
        outbox: watch::Receiver<mpsc::Sender<Vec<u8>>>,
        framing: Framing,
    },
}

impl Peer {
    fn start(
        remote: &Remote,
        index: usize,
        reception: &Arc<Reception>,
        opening: &mut Opening<'_>,
    ) -> Self {
        let (connecting, framing) = match remote {
            Remote::Udp { socket, peer } => {
                let families = opening.udp[*socket].families();
                let address = peer::follow(
                    &reception.channel,
                    peer,
                    families,
                    &opening.names,
                    &opening.looking_up,
                );
                return Self::Udp { socket: *socket, address };
            }
            Remote::TcpConnect(peer) => {
                let names = Arc::clone(&opening.names);
                let first_frame = None;
                (Connecting::To { peer: peer.clone(), names, first_frame }, Framing::Trailer)
            }
            Remote::XaxtcpConnect { peer, alias, from } => {
                let names = Arc::clone(&opening.names);
                let first_frame = Some(first_frame(*alias, *from));
                (Connecting::To { peer: peer.clone(), names, first_frame }, Framing::Xaxtcp)
            }
            Remote::TcpListen { socket, framing, caller } => {
                let (connections, waiting) = mpsc::channel(1);
                opening.expected[*socket].push(Expected { caller: caller.clone(), connections });
                (Connecting::From(waiting), *framing)
            }
        };
        let (closed, _) = mpsc::channel(1);
        let (current, outbox) = watch::channel(closed);
        tokio::spawn(stream(connecting, framing, current, Arc::clone(reception), index));
        Self::Tcp { outbox, framing }
    }

    fn udp_address(&self) -> Option<SocketAddr> {
        match self {
            Self::Udp { address, .. } => *address.borrow(),
            Self::Tcp { .. } => None,
        }
    }
}

/// A channel: the peers on it, and what has been received on it.
struct Channel {
    peers: Vec<Peer>,
    reception: Arc<Reception>,
}

struct Reception {
    channel: String,
    stations: Mutex<Stations>,
    received: broadcast::Sender<modem::Frame>,
}

impl Reception {
    fn stations(&self) -> MutexGuard<'_, Stations> {
        self.stations.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn heard(&self, frame: &[u8], peer: usize) {
        self.stations().heard(frame, peer, Instant::now());
        self.deliver(frame);
    }

    fn heard_stranger(&self, socket: usize, at: SocketAddr, frame: Option<&[u8]>) {
        self.stations().heard_stranger(socket, at, frame, Instant::now());
        if let Some(frame) = frame {
            self.deliver(frame);
        }
    }

    fn log_not_a_frame(&self, from: SocketAddr, len: usize) {
        tracing::trace!(channel = %self.channel, %from, len, "not a frame");
    }

    fn deliver(&self, frame: &[u8]) {
        // No listeners is not an error: a peer may talk before
        // packetd is up.
        let _ = self.received.send(heard(&self.channel, frame));
    }
}

/// A frame heard on `channel`.
fn heard(channel: &str, frame: &[u8]) -> modem::Frame {
    modem::Frame {
        channel: channel.to_owned(),
        modulation: 0,
        framing: 0,
        payload: Bytes::copy_from_slice(frame),
        signal: None,
        timestamp_ns: 0,
    }
}

struct Opening<'a> {
    udp: &'a [Udp],
    names: Arc<dyn NameLookup>,
    looking_up: mpsc::Sender<Infallible>,
    expected: Vec<Vec<Expected>>,
}

impl Channel {
    fn start(channel: &config::Channel, opening: &mut Opening<'_>) -> Self {
        let mut remotes: Vec<&Remote> = Vec::new();
        let mut routes = Vec::new();
        let mut open_sockets = Vec::new();
        for route in &channel.routes {
            let remote = match &route.reach {
                Reach::Peer(remote) => remote,
                Reach::UdpStrangers { socket } => {
                    open_sockets.push(*socket);
                    continue;
                }
            };
            let known = remotes.iter().position(|known| *known == remote);
            let peer = known.unwrap_or(remotes.len());
            if known.is_none() {
                remotes.push(remote);
            }
            routes.push((route.station, peer));
        }
        let (received, _) = broadcast::channel(CHANNEL_DEPTH);
        let reception = Arc::new(Reception {
            channel: channel.name.clone(),
            stations: Mutex::new(Stations::new(
                routes,
                channel.broadcast.iter().copied(),
                open_sockets,
            )),
            received,
        });
        let peers = remotes
            .into_iter()
            .enumerate()
            .map(|(index, remote)| Peer::start(remote, index, &reception, opening))
            .collect();
        Self { peers, reception }
    }

    fn takes_strangers_on(&self, udp: usize) -> bool {
        self.reception.stations().takes_strangers_on(udp)
    }

    fn udp_address(&self, address: Address) -> Option<SocketAddr> {
        match address {
            Address::Peer(peer) => self.peers[peer].udp_address(),
            Address::Stranger { at, .. } => Some(at),
        }
    }

    fn peers_on(&self, udp: usize) -> impl Iterator<Item = (usize, SocketAddr)> + Clone {
        self.peers.iter().enumerate().filter_map(move |(index, peer)| match peer {
            Peer::Udp { socket, address } if *socket == udp => Some((index, (*address.borrow())?)),
            Peer::Udp { .. } | Peer::Tcp { .. } => None,
        })
    }
}

struct Axinetd {
    udp: Vec<Udp>,
    channels: BTreeMap<String, Channel>,
    listeners: Listeners,
    mtu: usize,
}

/// The TCP connection a channel's stream task makes or takes.
enum Connecting {
    To { peer: peer::Address, names: Arc<dyn NameLookup>, first_frame: Option<Bytes> },
    From(mpsc::Receiver<TcpStream>),
}

impl Connecting {
    async fn next(&mut self) -> std::io::Result<TcpStream> {
        match self {
            Self::To { peer, names, first_frame } => {
                let addrs = peer.resolve(&**names).await?;
                let mut stream = TcpStream::connect(&addrs[..]).await?;
                end_if_gone_or_unread(&stream, PEER_LIMITS)?;
                if let Some(frame) = first_frame {
                    let body = Framing::Xaxtcp.body(frame);
                    stream.write_all(&Framing::Xaxtcp.on_stream(&body)?).await?;
                }
                Ok(stream)
            }
            Self::From(connections) => connections
                .recv()
                .await
                .ok_or_else(|| std::io::Error::other("the socket accepts no more connections")),
        }
    }

    async fn newer(&mut self) -> Option<TcpStream> {
        match self {
            Self::To { .. } => None,
            Self::From(connections) => connections.recv().await,
        }
    }
}

impl Axinetd {
    /// Bind what the channels need and start receiving from every peer.
    async fn start(
        config: &Config,
        names: Arc<dyn NameLookup>,
    ) -> anyhow::Result<(Arc<Self>, JoinSet<anyhow::Error>)> {
        let sockets = Sockets::bind(&config.udp, &config.tcp)?;
        Ok(Self::start_on(sockets, config, names).await)
    }

    async fn start_on(
        sockets: Sockets,
        config: &Config,
        names: Arc<dyn NameLookup>,
    ) -> (Arc<Self>, JoinSet<anyhow::Error>) {
        let Sockets { udp, tcp, listeners } = sockets;
        let expected = tcp.iter().map(|_| Vec::new()).collect();
        let (looking_up, mut looked_up) = mpsc::channel(1);
        let mut opening = Opening { udp: &udp, names, looking_up, expected };
        let channels = config
            .channels
            .iter()
            .map(|channel| (channel.name.clone(), Channel::start(channel, &mut opening)))
            .collect();
        for (bound, expected) in tcp.into_iter().zip(opening.expected) {
            let expected: Arc<[Expected]> = expected.into();
            for listener in bound {
                tokio::spawn(accept(listener, Arc::clone(&expected), Arc::clone(&opening.names)));
            }
        }
        drop(opening.looking_up);
        let this = Arc::new(Self { udp, channels, listeners, mtu: config.mtu });
        let mut receiving = JoinSet::new();
        for (index, udp) in this.udp.iter().enumerate() {
            for socket in udp.sockets() {
                receiving.spawn(Arc::clone(&this).receive(index, Arc::clone(socket)));
            }
        }
        looked_up.recv().await;
        (this, receiving)
    }

    /// Receive datagrams for as long as the socket lives, delivering
    /// each frame on the channel its peer is.
    async fn receive(self: Arc<Self>, udp: usize, socket: Arc<UdpSocket>) -> anyhow::Error {
        let mut buf = vec![0u8; LONGEST_BODY];
        loop {
            let (len, from) = match socket.recv_from(&mut buf).await {
                Ok(received) => received,
                Err(e) => return anyhow::Error::new(e).context("cannot receive datagrams"),
            };
            let peers = self.channels.values().flat_map(|channel| {
                channel.peers_on(udp).map(move |(peer, address)| ((channel, peer), address))
            });
            let frame = frame_in(&buf[..len]);
            if let Some((channel, peer)) = peer::sender_of(from, peers) {
                match frame {
                    Some(frame) => channel.reception.heard(frame, peer),
                    None => channel.reception.log_not_a_frame(from, len),
                }
                continue;
            }
            let Some(channel) = self.channels.values().find(|c| c.takes_strangers_on(udp)) else {
                tracing::debug!(%from, "a datagram from nobody peered");
                continue;
            };
            if frame.is_none() {
                channel.reception.log_not_a_frame(from, len);
            }
            channel.reception.heard_stranger(udp, from, frame);
        }
    }

    fn framed(&self, framing: Framing, frame: &[u8]) -> Result<Vec<u8>, String> {
        let framed = framing.body(frame);
        if framed.len() > self.mtu {
            return Err(format!(
                "{} bytes with {}, and the peer reads {}",
                framed.len(),
                framing.adds(),
                self.mtu
            ));
        }
        Ok(framed)
    }

    async fn send_udp(&self, socket: usize, to: SocketAddr, frame: &[u8]) -> Result<(), String> {
        let datagram = self.framed(Framing::Trailer, frame)?;
        self.udp[socket].send_to(&datagram, to).await.map_err(|e| e.to_string())
    }

    async fn send_to_peer(&self, peer: &Peer, frame: &[u8]) -> Result<(), String> {
        match peer {
            Peer::Udp { socket, address } => {
                let address = (*address.borrow()).ok_or("the peer's address is not known")?;
                self.send_udp(*socket, address, frame).await
            }
            Peer::Tcp { outbox, framing } => {
                let framed = self.framed(*framing, frame)?;
                let bytes = framing.on_stream(&framed).map_err(|e| e.to_string())?;
                outbox.borrow().try_send(bytes).map_err(|e| match e {
                    TrySendError::Closed(_) => "the TCP peer is not connected".to_owned(),
                    TrySendError::Full(_) => "the TCP peer is not keeping up".to_owned(),
                })
            }
        }
    }

    async fn send_to_each(
        &self,
        channel: &Channel,
        addresses: Vec<Address>,
        frame: &[u8],
    ) -> Result<(), String> {
        let mut sent_to = Vec::new();
        let mut taken = false;
        let mut refusal = None;
        for address in addresses {
            if let Some(at) = channel.udp_address(address) {
                if sent_to.contains(&at) {
                    continue;
                }
                sent_to.push(at);
            }
            let sent = match address {
                Address::Peer(peer) => self.send_to_peer(&channel.peers[peer], frame).await,
                Address::Stranger { socket, at } => self.send_udp(socket, at, frame).await,
            };
            match sent {
                Ok(()) => taken = true,
                Err(error) => {
                    let channel = &channel.reception.channel;
                    tracing::debug!(%channel, %error, "a peer was not sent a frame");
                    refusal.get_or_insert(error);
                }
            }
        }
        if taken {
            return Ok(());
        }
        Err(refusal.unwrap_or_else(|| "the channel has no address to send to".to_owned()))
    }

    async fn transmit_frame(&self, request: modem::TransmitRequest) -> modem::TransmitResponse {
        let Some(channel) = self.channels.get(&request.channel) else {
            return refused(unknown_channel(&request.channel));
        };
        let frame = &request.payload;
        let found = channel.reception.stations().addresses_for(frame, Instant::now());
        let addresses = match found {
            Ok(addresses) => addresses,
            Err(why) => {
                let no_route = matches!(why, NotSent::Unknown(_));
                return modem::TransmitResponse { no_route, ..refused(why.to_string()) };
            }
        };
        match self.send_to_each(channel, addresses, frame).await {
            Ok(()) => accepted(),
            Err(error) => refused(error),
        }
    }
}

/// A TCP channel's connection, made or taken again whenever it is
/// lost, for as long as the channel lives.
async fn stream(
    mut connecting: Connecting,
    framing: Framing,
    current: watch::Sender<mpsc::Sender<Vec<u8>>>,
    reception: Arc<Reception>,
    peer: usize,
) {
    let name = &reception.channel;
    let mut backoff = Backoff::spread(FIRST_RECONNECT, RECONNECT);
    loop {
        let mut stream = match connecting.next().await {
            Ok(stream) => stream,
            Err(e) => {
                tracing::debug!(channel = %name, error = %e, "no connection yet");
                tokio::time::sleep(backoff.wait()).await;
                continue;
            }
        };
        let mut connected = Instant::now();
        loop {
            let (outbox, pending) = mpsc::channel(CHANNEL_DEPTH);
            if current.send(outbox).is_err() {
                return;
            }
            tracing::info!(channel = %name, "connected");
            tokio::select! {
                Some(newer) = connecting.newer() => {
                    tracing::info!(channel = %name, "a newer connection replaces this one");
                    stream = newer;
                    connected = Instant::now();
                }
                () = serve(stream, framing, pending, &reception, peer) => break,
                () = current.closed() => return,
            }
        }
        tracing::info!(channel = %name, "connection lost");
        if connected.elapsed() < RECONNECT {
            tokio::time::sleep(backoff.wait()).await;
        } else {
            backoff.reset();
        }
    }
}

async fn serve(
    stream: TcpStream,
    framing: Framing,
    mut pending: mpsc::Receiver<Vec<u8>>,
    reception: &Reception,
    peer: usize,
) {
    let name = &reception.channel;
    let (reader, mut writer) = stream.into_split();
    let mut frames = FramedRead::new(reader, delimited(framing));
    loop {
        tokio::select! {
            frame = frames.next() => match frame {
                Some(Ok(frame)) => reception.heard(&frame, peer),
                Some(Err(e)) => {
                    tracing::info!(channel = %name, error = %e, "cannot read the stream");
                    return;
                }
                None => return,
            },
            Some(bytes) = pending.recv() => {
                if let Err(e) = writer.write_all(&bytes).await {
                    tracing::info!(channel = %name, error = %e, "cannot write to the stream");
                    return;
                }
            }
        }
    }
}

struct Service(Arc<Axinetd>);

#[tonic::async_trait]
impl Modem for Service {
    type ReceiveFramesStream = Pin<Box<dyn Stream<Item = Result<modem::Frame, Status>> + Send>>;

    async fn receive_frames(
        &self,
        _: Request<modem::ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        let mut subscriptions = self.0.channels.values().map(|c| c.reception.received.subscribe());
        // At least one channel, by construction: a peer is required.
        let first = subscriptions.next().expect("a peer is required");
        let stream = every_channel(first, subscriptions).map(Ok);
        Ok(Response::new(Box::pin(stream)))
    }

    type TransmitStream =
        Pin<Box<dyn Stream<Item = Result<modem::TransmitResponse, Status>> + Send>>;

    async fn transmit(
        &self,
        request: Request<Streaming<modem::TransmitRequest>>,
    ) -> Result<Response<Self::TransmitStream>, Status> {
        let axinetd = Arc::clone(&self.0);
        let results = request.into_inner().then(move |request| {
            let axinetd = Arc::clone(&axinetd);
            async move { Ok(axinetd.transmit_frame(request?).await) }
        });
        Ok(Response::new(Box::pin(results)))
    }

    type WatchDcdStream = Pin<Box<dyn Stream<Item = Result<modem::DcdEvent, Status>> + Send>>;

    async fn watch_dcd(
        &self,
        request: Request<modem::DcdRequest>,
    ) -> Result<Response<Self::WatchDcdStream>, Status> {
        let channel = request.into_inner().channel;
        if !self.0.channels.contains_key(&channel) {
            return Err(no_channel(&channel));
        }
        // No carrier on the Internet: say so once and stay silent.
        let quiet = carrier_event(&channel, false);
        let stream = tokio_stream::once(Ok(quiet)).chain(tokio_stream::pending());
        Ok(Response::new(Box::pin(stream)))
    }

    async fn get_dcd(
        &self,
        request: Request<modem::DcdRequest>,
    ) -> Result<Response<modem::DcdEvent>, Status> {
        let channel = request.into_inner().channel;
        if !self.0.channels.contains_key(&channel) {
            return Err(no_channel(&channel));
        }
        Ok(Response::new(carrier_event(&channel, false)))
    }

    async fn list_channels(
        &self,
        _: Request<modem::ListChannelsRequest>,
    ) -> Result<Response<modem::ListChannelsResponse>, Status> {
        Ok(modems::channel_list(self.0.channels.keys().cloned(), "udp"))
    }

    async fn get_channel_stats(
        &self,
        _: Request<modem::ChannelStatsRequest>,
    ) -> Result<Response<modem::ChannelStatsResponse>, Status> {
        modems::no_statistics()
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let config = configured(&args)?;
    if args.check {
        println!("{}", config.summary().join("\n"));
        return Ok(());
    }
    let _telemetry = urf::telemetry::init("axinetd", &urf::telemetry::TelemetryConfig::default())?;
    let (axinetd, mut receiving) = Axinetd::start(&config, Arc::new(SystemResolver)).await?;
    tracing::info!(
        listen = %config.listen,
        channels = ?config.channels,
        mtu = config.mtu,
        "moving frames"
    );
    for socket in axinetd.udp.iter().flat_map(Udp::sockets) {
        tracing::info!("axinetd is receiving on {}", socket.local_addr()?);
    }
    let listeners = axinetd.listeners.clone();
    let modem = ModemServer::new(Service(axinetd));
    let port_file = args.port_file.as_deref();
    tokio::select! {
        served = modems::serve("axinetd", &config.listen, modem, listeners, port_file) => served,
        Some(stopped) = receiving.join_next() => Err(stopped?),
    }
}

#[cfg(test)]
#[path = "axinetd/tests.rs"]
mod tests;
