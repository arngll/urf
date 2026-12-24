// SPDX-License-Identifier: ISC

//! A frame transport over UDP, shaped like a modem.
//!
//! ax25ipd's job: packetd speaks to a modem over `modem.proto`, and a
//! station whose "radio" is the Internet needs one that moves frames
//! in UDP datagrams instead of audio.  Each channel here has one peer
//! or several, each a host and port; a frame transmitted on the channel
//! goes to the peer its next station is at, or to all of them, and a
//! datagram from a peer is a frame received on it.
//!
//! The wire form is LinBPQ's and ax25ipd's: the frame's bytes, then a
//! two-byte CRC-16/X.25 trailer, low byte first.  The trailer is
//! checked and stripped before delivery, so what packetd sees is what
//! was on the air, and an ARNGLL acknowledgment's CRC matches.  A
//! nine-byte datagram is a keepalive, not a frame, and is dropped.
//! AX.25 and ARNGLL bytes alike go through: that is what ARNGLL over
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
//! LinBPQ drops one then (ukza-mho.3).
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

use bytes::Bytes;
use std::collections::BTreeMap;
use std::fmt::Display;
use std::net::SocketAddr;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use clap::Parser;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::{Stream, StreamExt};
use tokio_util::codec::FramedRead;
use tonic::{Request, Response, Status};
use urf::circuit::{Delimited, FEND, fended, unescaped};

pub use modem_api as modem;

use listen::Listen;
use packetd::modems::{
    self, CHANNEL_DEPTH, accepted, carrier_event, every_channel, named, no_channel, refused,
    unknown_channel,
};
use urf::listen;
use urf::port_file::Listeners;
use urf::retry::Backoff;

use modem::modem_server::{Modem, ModemServer};
use peer::{NameLookup, SystemResolver};
use routes::{Routes, Station};

#[path = "axinetd/config.rs"]
mod config;
#[path = "axinetd/peer.rs"]
mod peer;
#[path = "axinetd/routes.rs"]
mod routes;
#[cfg(test)]
#[path = "axinetd/testing.rs"]
mod testing;

/// What CRC-16/X.25 leaves over a frame and its own trailer, once
/// the algorithm's final complement is applied: the residue 0xF0B8,
/// complemented.
const GOOD: u16 = 0x0F47;

/// The length of a keepalive datagram, which is not a frame.
const KEEPALIVE: usize = 9;

/// KISS's command byte for a data frame on TNC port 0.
const DATA: u8 = 0x00;

/// How long, at most, a TCP channel waits before connecting again.
const RECONNECT: Duration = Duration::from_secs(5);

const FIRST_RECONNECT: Duration = Duration::from_millis(100);

/// What a frame is on the wire to a peer, before any escaping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    /// The frame and its CRC-16/X.25 trailer: LinBPQ's and ax25ipd's,
    /// in a datagram or on LinBPQ's AX/TCP stream.
    Trailer,
    /// A KISS data frame: the command byte for TNC port 0, then the
    /// frame.
    Kiss,
}

impl Framing {
    /// `frame` as this framing puts it on the wire.
    fn body(self, frame: &[u8]) -> Vec<u8> {
        match self {
            Self::Trailer => with_trailer(frame),
            Self::Kiss => [&[DATA][..], frame].concat(),
        }
    }

    /// The frame in `body`, if it holds one.
    fn frame_in(self, body: &[u8]) -> Option<&[u8]> {
        match self {
            Self::Trailer => frame_in(body),
            Self::Kiss => match body.split_first() {
                Some((&DATA, frame)) if !frame.is_empty() => Some(frame),
                _ => None,
            },
        }
    }

    /// What [`body`](Self::body) adds to a frame.
    fn adds(self) -> &'static str {
        match self {
            Self::Trailer => "the trailer",
            Self::Kiss => "the command byte",
        }
    }
}

/// A stream of frames between FENDs, each framed as its [`Framing`]
/// says.  Decoding takes each FEND-delimited piece as it completes and
/// hands on the frames in it; a keepalive, a corrupt frame or a KISS
/// command between FENDs is skipped, and what follows the last FEND
/// waits for more.
fn delimited(framing: Framing) -> Delimited<()> {
    Delimited::new(
        FEND,
        match framing {
            Framing::Trailer => |raw| read(Framing::Trailer, raw),
            Framing::Kiss => |raw| read(Framing::Kiss, raw),
        },
    )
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

#[derive(Parser)]
#[command(name = "axinetd", about = "A frame transport over UDP or TCP, shaped like a modem")]
struct Args {
    /// Address to serve the modem interface on.
    #[arg(long, default_value = "127.0.0.1:50051")]
    listen: Listen,

    /// The UDP address to send from and receive on.
    #[arg(long, default_value = "0.0.0.0:10093")]
    bind: SocketAddr,

    /// A channel and a UDP peer on it, as `name=host:port`.  A frame
    /// transmitted on the channel goes to the peer, and every datagram
    /// from the peer is a frame received on the channel.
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
    #[arg(long, default_value_t = 500)]
    mtu: usize,

    #[arg(long, help = "Write the addresses it bound to this file, as JSON")]
    port_file: Option<camino::Utf8PathBuf>,
}

impl Args {
    /// Every channel the arguments name, and how a peer is reached.
    fn channels(&self) -> Vec<(String, Reach)> {
        fn reached<T: Clone>(
            named: &[(String, T)],
            reach: impl Fn(T) -> Reach,
        ) -> impl Iterator<Item = (String, Reach)> {
            named.iter().map(move |(name, at)| (name.clone(), reach(at.clone())))
        }
        let connect = |peer| Reach::Tcp(Side::Connect(peer), Framing::Trailer);
        reached(&self.peers, Reach::Udp)
            .chain(reached(&self.tcp_connects, connect))
            .chain(reached(&self.tcp_listens, |at| Reach::Tcp(Side::Listen(at), Framing::Trailer)))
            .chain(reached(&self.kiss_listens, |at| Reach::Tcp(Side::Listen(at), Framing::Kiss)))
            .collect()
    }
}

fn parse_channel<T>(text: &str) -> Result<(String, T), String>
where
    T: FromStr,
    T::Err: Display,
{
    named(text, "name=host:port", "host:port")
}

/// Where a peer is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Reach {
    /// Datagrams to and from this address.
    Udp(peer::Address),
    /// A TCP connection, and how frames cross it.
    Tcp(Side, Framing),
}

/// Which end of a TCP connection makes it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Side {
    /// This end connects to the address.
    Connect(peer::Address),
    /// The peer connects to this address.
    Listen(SocketAddr),
}

impl Side {
    /// Ready to make or take the connection: a listener is bound.
    async fn connecting(
        &self,
        channel: &str,
        listeners: &mut Listeners,
        names: &Arc<dyn NameLookup>,
    ) -> std::io::Result<Connecting> {
        Ok(match self {
            Self::Connect(peer) => Connecting::To { peer: peer.clone(), names: Arc::clone(names) },
            Self::Listen(addr) => Connecting::From(accepting(*addr, channel, listeners).await?),
        })
    }
}

/// How a channel sends to a peer.
enum Peer {
    Udp(watch::Receiver<Option<SocketAddr>>),
    /// The stream task writes what is put here while it holds a
    /// connection, which `connected` says.
    Tcp {
        outbox: mpsc::Sender<Vec<u8>>,
        connected: Arc<AtomicBool>,
        framing: Framing,
    },
}

impl Peer {
    fn framing(&self) -> Framing {
        match self {
            Self::Udp(_) => Framing::Trailer,
            Self::Tcp { framing, .. } => *framing,
        }
    }

    fn udp_address(&self) -> Option<SocketAddr> {
        match self {
            Self::Udp(address) => *address.borrow(),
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
    routes: Mutex<Routes<usize>>,
    received: broadcast::Sender<modem::Frame>,
}

impl Reception {
    fn routes(&self) -> MutexGuard<'_, Routes<usize>> {
        self.routes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn heard(&self, frame: &[u8], from: usize) {
        self.routes().heard(frame, from);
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

impl Channel {
    async fn start(
        name: &str,
        reaches: &[&Reach],
        socket: Option<&Arc<UdpSocket>>,
        listeners: &mut Listeners,
        names: &Arc<dyn NameLookup>,
    ) -> std::io::Result<Self> {
        let routes = Routes::new((0..reaches.len()).map(|peer| (Station::Any, peer)));
        let (received, _) = broadcast::channel(CHANNEL_DEPTH);
        let reception =
            Arc::new(Reception { channel: name.to_owned(), routes: Mutex::new(routes), received });
        let mut peers = Vec::with_capacity(reaches.len());
        for reach in reaches {
            let peer = match reach {
                Reach::Udp(peer) => {
                    let socket =
                        socket.ok_or_else(|| std::io::Error::other("no UDP socket is bound"))?;
                    Peer::Udp(peer::follow(name, peer, socket.local_addr()?, names))
                }
                Reach::Tcp(side, framing) => {
                    let (outbox, pending) = mpsc::channel(CHANNEL_DEPTH);
                    let connected = Arc::new(AtomicBool::new(false));
                    tokio::spawn(stream(
                        side.connecting(name, listeners, names).await?,
                        *framing,
                        pending,
                        Arc::clone(&connected),
                        Arc::clone(&reception),
                        peers.len(),
                    ));
                    Peer::Tcp { outbox, connected, framing: *framing }
                }
            };
            peers.push(peer);
        }
        Ok(Self { peers, reception })
    }

    fn udp_addresses(&self) -> impl Iterator<Item = (usize, SocketAddr)> + Clone {
        let addresses = self.peers.iter().map(Peer::udp_address).enumerate();
        addresses.filter_map(|(peer, address)| Some((peer, address?)))
    }
}

struct Axinetd {
    /// Bound when any peer is reached by UDP.
    socket: Option<Arc<UdpSocket>>,
    channels: BTreeMap<String, Channel>,
    listeners: Listeners,
    mtu: usize,
}

/// The TCP connection a channel's stream task makes or takes.
enum Connecting {
    To { peer: peer::Address, names: Arc<dyn NameLookup> },
    From(TcpListener),
}

impl Connecting {
    async fn next(&self) -> std::io::Result<TcpStream> {
        match self {
            Self::To { peer, names } => {
                let addrs = peer.resolve(&**names).await?;
                TcpStream::connect(&addrs[..]).await
            }
            Self::From(listener) => listener.accept().await.map(|(stream, _)| stream),
        }
    }
}

async fn accepting(
    addr: SocketAddr,
    channel: &str,
    listeners: &mut Listeners,
) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind(addr).await?;
    listeners.add(format!("channel.{channel}"), listener.local_addr()?);
    Ok(listener)
}

impl Axinetd {
    /// Bind what the channels need and start receiving from every peer.
    async fn start(
        bind: SocketAddr,
        channels: &[(String, Reach)],
        mtu: usize,
        names: Arc<dyn NameLookup>,
    ) -> std::io::Result<Arc<Self>> {
        let by_udp = channels.iter().any(|(_, reach)| matches!(reach, Reach::Udp(_)));
        let socket = if by_udp { Some(UdpSocket::bind(bind).await?) } else { None };
        Self::start_on(socket, channels, mtu, names).await
    }

    async fn start_on(
        socket: Option<UdpSocket>,
        channels: &[(String, Reach)],
        mtu: usize,
        names: Arc<dyn NameLookup>,
    ) -> std::io::Result<Arc<Self>> {
        let mut listeners = Listeners::default();
        if let Some(socket) = &socket {
            listeners.add("udp", socket.local_addr()?);
        }
        let socket = socket.map(Arc::new);
        let mut by_channel: BTreeMap<&String, Vec<&Reach>> = BTreeMap::new();
        for (name, reach) in channels {
            let reaches = by_channel.entry(name).or_default();
            if !reaches.contains(&reach) {
                reaches.push(reach);
            }
        }
        let mut built = BTreeMap::new();
        for (name, reaches) in by_channel {
            let channel =
                Channel::start(name, &reaches, socket.as_ref(), &mut listeners, &names).await?;
            built.insert(name.clone(), channel);
        }
        let this = Arc::new(Self { socket, channels: built, listeners, mtu });
        if let Some(socket) = &this.socket {
            tokio::spawn(Arc::clone(&this).receive(Arc::clone(socket)));
        }
        Ok(this)
    }

    /// The UDP address it receives on, when any channel needs one.
    ///
    /// A bind that names port 0 asks the kernel for one, so this is
    /// what a peer must send to, not what the argument said.
    fn receiving_on(&self) -> Option<std::io::Result<SocketAddr>> {
        self.socket.as_ref().map(|socket| socket.local_addr())
    }

    /// Receive datagrams for as long as the socket lives, delivering
    /// each frame on the channel its peer is.
    async fn receive(self: Arc<Self>, socket: Arc<UdpSocket>) {
        let mut buf = vec![0u8; 65535];
        loop {
            let (len, from) = match socket.recv_from(&mut buf).await {
                Ok(received) => received,
                Err(e) => {
                    tracing::error!(error = %e, "receiving stopped");
                    return;
                }
            };
            let peers = self.channels.values().flat_map(|channel| {
                channel.udp_addresses().map(move |(peer, address)| ((channel, peer), address))
            });
            let Some((channel, peer)) = peer::sender_of(from, peers) else {
                tracing::debug!(%from, "a datagram from nobody peered");
                continue;
            };
            let Some(frame) = frame_in(&buf[..len]) else {
                let channel = &channel.reception.channel;
                tracing::trace!(%channel, %from, len, "not a frame");
                continue;
            };
            channel.reception.heard(frame, peer);
        }
    }

    async fn send(&self, peer: &Peer, frame: &[u8]) -> Result<(), String> {
        let framing = peer.framing();
        let framed = framing.body(frame);
        if framed.len() > self.mtu {
            return Err(format!(
                "{} bytes with {}, and the peer reads {}",
                framed.len(),
                framing.adds(),
                self.mtu
            ));
        }
        match peer {
            Peer::Udp(address) => {
                let socket = self.socket.as_ref().ok_or("no UDP socket is bound")?;
                let address = (*address.borrow()).ok_or("the peer's address is not known")?;
                socket.send_to(&framed, address).await.map_err(|e| e.to_string())?;
                Ok(())
            }
            Peer::Tcp { outbox, connected, .. } => {
                if !connected.load(Ordering::SeqCst) {
                    return Err("the TCP peer is not connected".into());
                }
                outbox
                    .try_send(fended(&framed))
                    .map_err(|_| "the TCP peer is not keeping up".to_owned())
            }
        }
    }

    async fn send_on(&self, channel: &Channel, frame: &[u8]) -> Result<(), String> {
        let peers = channel.reception.routes().addresses_for(frame);
        let mut addresses = Vec::new();
        let mut taken = false;
        let mut refusal = None;
        for peer in peers.into_iter().map(|peer| &channel.peers[peer]) {
            if let Some(address) = peer.udp_address() {
                if addresses.contains(&address) {
                    continue;
                }
                addresses.push(address);
            }
            match self.send(peer, frame).await {
                Ok(()) => taken = true,
                Err(error) => {
                    let channel = &channel.reception.channel;
                    tracing::debug!(%channel, %error, "a peer was not sent a frame");
                    refusal.get_or_insert(error);
                }
            }
        }
        match refusal {
            Some(error) if !taken => Err(error),
            _ => Ok(()),
        }
    }
}

/// A TCP channel's connection, made or taken again whenever it is
/// lost, for as long as the channel lives.  What was put in the outbox
/// while there was none is dropped when one is made: those frames were
/// refused, and anything left was for a connection that has gone.
async fn stream(
    connecting: Connecting,
    framing: Framing,
    mut outbox: mpsc::Receiver<Vec<u8>>,
    connected: Arc<AtomicBool>,
    reception: Arc<Reception>,
    peer: usize,
) {
    let name = &reception.channel;
    let mut backoff = Backoff::spread(FIRST_RECONNECT, RECONNECT);
    loop {
        let stream = match connecting.next().await {
            Ok(stream) => stream,
            Err(e) => {
                tracing::debug!(channel = %name, error = %e, "no connection yet");
                tokio::time::sleep(backoff.wait()).await;
                continue;
            }
        };
        backoff.reset();
        while outbox.try_recv().is_ok() {}
        tracing::info!(channel = %name, "connected");
        connected.store(true, Ordering::SeqCst);
        let (reader, mut writer) = stream.into_split();
        let mut frames = FramedRead::new(reader, delimited(framing));
        loop {
            tokio::select! {
                frame = frames.next() => match frame {
                    Some(Ok(frame)) => reception.heard(&frame, peer),
                    Some(Err(_)) | None => break,
                },
                out = outbox.recv() => match out {
                    Some(bytes) => {
                        if writer.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                    None => return,
                },
            }
        }
        connected.store(false, Ordering::SeqCst);
        tracing::info!(channel = %name, "connection lost");
    }
}

#[tonic::async_trait]
impl Modem for Axinetd {
    type ReceiveFramesStream = Pin<Box<dyn Stream<Item = Result<modem::Frame, Status>> + Send>>;

    async fn receive_frames(
        &self,
        _: Request<modem::ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        let mut subscriptions = self.channels.values().map(|c| c.reception.received.subscribe());
        // At least one channel, by construction: a peer is required.
        let first = subscriptions.next().expect("a peer is required");
        let stream = every_channel(first, subscriptions).map(Ok);
        Ok(Response::new(Box::pin(stream)))
    }

    async fn transmit(
        &self,
        request: Request<modem::TransmitRequest>,
    ) -> Result<Response<modem::TransmitResponse>, Status> {
        let request = request.into_inner();
        let Some(channel) = self.channels.get(&request.channel) else {
            return Ok(refused(unknown_channel(&request.channel)));
        };
        match self.send_on(channel, &request.payload).await {
            Ok(()) => Ok(accepted()),
            Err(error) => Ok(refused(error)),
        }
    }

    type WatchDcdStream = Pin<Box<dyn Stream<Item = Result<modem::DcdEvent, Status>> + Send>>;

    async fn watch_dcd(
        &self,
        request: Request<modem::DcdRequest>,
    ) -> Result<Response<Self::WatchDcdStream>, Status> {
        let channel = request.into_inner().channel;
        if !self.channels.contains_key(&channel) {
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
        if !self.channels.contains_key(&channel) {
            return Err(no_channel(&channel));
        }
        Ok(Response::new(carrier_event(&channel, false)))
    }

    async fn list_channels(
        &self,
        _: Request<modem::ListChannelsRequest>,
    ) -> Result<Response<modem::ListChannelsResponse>, Status> {
        Ok(modems::channel_list(self.channels.keys().cloned(), "udp"))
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
    let _telemetry = urf::telemetry::init("axinetd", &urf::telemetry::TelemetryConfig::default())?;
    let args = Args::parse();
    let channels = args.channels();
    if channels.is_empty() {
        anyhow::bail!("a channel is needed: --peer, --tcp-connect, --tcp-listen or --kiss-listen");
    }
    let axinetd = Axinetd::start(args.bind, &channels, args.mtu, Arc::new(SystemResolver)).await?;
    tracing::info!(
        listen = %args.listen,
        bind = %args.bind,
        channels = ?channels,
        mtu = args.mtu,
        "moving frames"
    );
    if let Some(receiving_on) = axinetd.receiving_on().transpose()? {
        tracing::info!("axinetd is receiving on {receiving_on}");
    }
    let listeners = axinetd.listeners.clone();
    let modem = ModemServer::from_arc(axinetd);
    modems::serve("axinetd", &args.listen, modem, listeners, args.port_file.as_deref()).await
}

#[cfg(test)]
#[path = "axinetd/tests.rs"]
mod tests;
