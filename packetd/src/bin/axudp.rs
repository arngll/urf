#![warn(
    clippy::cast_lossless,
    clippy::manual_let_else,
    clippy::map_unwrap_or,
    clippy::single_match_else,
    clippy::unused_self,
    clippy::unnecessary_wraps,
    clippy::struct_excessive_bools,
    clippy::needless_pass_by_value
)]
// SPDX-License-Identifier: MIT

//! A frame transport over UDP, shaped like a modem.
//!
//! ax25ipd's job: ukza speaks to a modem over `modem.proto`, and a
//! station whose "radio" is the Internet needs one that moves frames
//! in UDP datagrams instead of audio.  Each channel here is one peer,
//! a host and port; a frame transmitted on the channel goes to the
//! peer, and a datagram from the peer is a frame received on it.
//!
//! The wire form is LinBPQ's and ax25ipd's: the frame's bytes, then a
//! two-byte CRC-16/X.25 trailer, low byte first.  The trailer is
//! checked and stripped before delivery, so what ukza sees is what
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

// tonic returns Result<Response<T>, Status>, and Status is large.
// That is tonic's shape, not ours, and every handler here returns one.
#![allow(clippy::result_large_err)]

use bytes::{Bytes, BytesMut};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::Parser;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{broadcast, mpsc};
use tokio_stream::{Stream, StreamExt};
use tokio_util::codec::{Decoder, Encoder, FramedRead};
use tonic::{Request, Response, Status};

pub mod modem {
    tonic::include_proto!("modem");
}

use listen::Listen;
use ukza::listen;
#[path = "../modems.rs"]
mod modems;
use modems::{CHANNEL_DEPTH, accepted, carrier_event, every_channel, named, refused};

use modem::modem_server::{Modem, ModemServer};

/// What CRC-16/X.25 leaves over a frame and its own trailer, once
/// the algorithm's final complement is applied: the residue 0xF0B8,
/// complemented.
const GOOD: u16 = 0x0F47;

/// The length of a keepalive datagram, which is not a frame.
const KEEPALIVE: usize = 9;

/// KISS's frame end, and its escape and what follows it for each.
const FEND: u8 = 0xC0;
const FESC: u8 = 0xDB;
const TFEND: u8 = 0xDC;
const TFESC: u8 = 0xDD;

/// How long a TCP channel waits before connecting again.
const RECONNECT: Duration = Duration::from_secs(5);

/// `bytes` with FEND and FESC escaped as KISS escapes them.
fn escaped(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    for &b in bytes {
        match b {
            FEND => out.extend([FESC, TFEND]),
            FESC => out.extend([FESC, TFESC]),
            b => out.push(b),
        }
    }
    out
}

/// What [`escaped`] undoes.  An escape followed by anything else
/// stands for that byte, as LinBPQ reads one.
fn unescaped(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut bytes = bytes.iter();
    while let Some(&b) = bytes.next() {
        out.push(match b {
            FESC => match bytes.next() {
                Some(&TFEND) => FEND,
                Some(&TFESC) => FESC,
                Some(&other) => other,
                None => break,
            },
            b => b,
        });
    }
    out
}

/// A frame as LinBPQ's AX/TCP writes it to the stream.
fn on_stream(frame: &[u8]) -> Vec<u8> {
    let mut out = vec![FEND];
    out.extend(escaped(&with_trailer(frame)));
    out.push(FEND);
    out
}

/// LinBPQ's AX/TCP framing: a datagram, KISS-escaped, between FENDs.
/// Decoding takes each FEND-delimited piece as it completes and hands
/// on the frames whose trailer agrees; a keepalive or a corrupt frame
/// between FENDs is skipped, and what follows the last FEND waits
/// for more.
struct Kiss;

impl Decoder for Kiss {
    type Item = Vec<u8>;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Vec<u8>>, std::io::Error> {
        while let Some(end) = src.iter().position(|&b| b == FEND) {
            let between = src.split_to(end + 1);
            if let Some(frame) = frame_in(&unescaped(&between[..end])) {
                return Ok(Some(frame.to_vec()));
            }
        }
        Ok(None)
    }
}

impl Encoder<&[u8]> for Kiss {
    type Error = std::io::Error;

    fn encode(&mut self, frame: &[u8], dst: &mut BytesMut) -> Result<(), std::io::Error> {
        dst.extend_from_slice(&on_stream(frame));
        Ok(())
    }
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
#[command(
    name = "axudp",
    about = "A frame transport over UDP or TCP, shaped like a modem"
)]
struct Args {
    /// Address to serve the modem interface on.
    #[arg(long, default_value = "127.0.0.1:50051")]
    listen: Listen,

    /// The UDP address to send from and receive on.
    #[arg(long, default_value = "0.0.0.0:10093")]
    bind: SocketAddr,

    /// A channel and its UDP peer, as `name=host:port`.  Every frame
    /// transmitted on the channel goes to the peer, and every datagram
    /// from the peer is a frame received on the channel.
    #[arg(long = "peer", value_parser = parse_peer)]
    peers: Vec<(String, SocketAddr)>,

    /// A channel whose peer listens for TCP, as `name=host:port`: this
    /// end connects, as LinBPQ's `TCP-Master` does.
    #[arg(long = "tcp-connect", value_parser = parse_peer)]
    tcp_connects: Vec<(String, SocketAddr)>,

    /// A channel whose peer connects over TCP, as `name=address:port`
    /// to listen on, as LinBPQ's `TCP-Slave` does.
    #[arg(long = "tcp-listen", value_parser = parse_peer)]
    tcp_listens: Vec<(String, SocketAddr)>,

    /// The largest frame a peer reads, trailer included.
    #[arg(long, default_value_t = 500)]
    mtu: usize,
}

fn parse_peer(text: &str) -> Result<(String, SocketAddr), String> {
    named(text, "name=host:port", "host:port")
}

/// Where a channel's peer is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// Datagrams to and from this address.
    Udp(SocketAddr),
    /// A TCP connection this end makes to the address.
    TcpConnect(SocketAddr),
    /// A TCP connection the peer makes to this address.
    TcpListen(SocketAddr),
}

/// How a channel sends to its peer.
enum Peer {
    Udp(SocketAddr),
    /// The stream task writes what is put here while it holds a
    /// connection, which `connected` says.
    Tcp {
        outbox: mpsc::Sender<Vec<u8>>,
        connected: Arc<AtomicBool>,
    },
}

/// A channel: the peer it is, and what has been received on it.
struct Channel {
    peer: Peer,
    received: broadcast::Sender<modem::Frame>,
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

struct Axudp {
    /// Bound when any channel's peer is reached by UDP.
    socket: Option<Arc<UdpSocket>>,
    channels: BTreeMap<String, Channel>,
    mtu: usize,
}

/// The TCP connection a channel's stream task makes or takes.
enum Connecting {
    To(SocketAddr),
    From(TcpListener),
}

impl Connecting {
    async fn next(&self) -> std::io::Result<TcpStream> {
        match self {
            Self::To(addr) => TcpStream::connect(addr).await,
            Self::From(listener) => listener.accept().await.map(|(stream, _)| stream),
        }
    }
}

impl Axudp {
    /// Bind what the channels need and start receiving from every peer.
    async fn start(
        bind: SocketAddr,
        channels: &[(String, Reach)],
        mtu: usize,
    ) -> std::io::Result<Arc<Self>> {
        let socket = match channels
            .iter()
            .any(|(_, reach)| matches!(reach, Reach::Udp(_)))
        {
            true => Some(Arc::new(UdpSocket::bind(bind).await?)),
            false => None,
        };
        let mut built = BTreeMap::new();
        for (name, reach) in channels {
            let (received, _) = broadcast::channel(CHANNEL_DEPTH);
            let connecting = match *reach {
                Reach::Udp(addr) => {
                    built.insert(
                        name.clone(),
                        Channel {
                            peer: Peer::Udp(addr),
                            received,
                        },
                    );
                    continue;
                }
                Reach::TcpConnect(addr) => Connecting::To(addr),
                Reach::TcpListen(addr) => Connecting::From(TcpListener::bind(addr).await?),
            };
            let (outbox, pending) = mpsc::channel(CHANNEL_DEPTH);
            let connected = Arc::new(AtomicBool::new(false));
            tokio::spawn(stream(
                name.clone(),
                connecting,
                pending,
                Arc::clone(&connected),
                received.clone(),
            ));
            built.insert(
                name.clone(),
                Channel {
                    peer: Peer::Tcp { outbox, connected },
                    received,
                },
            );
        }
        let this = Arc::new(Self {
            socket,
            channels: built,
            mtu,
        });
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
            let Some((name, channel)) = self
                .channels
                .iter()
                .find(|(_, c)| matches!(c.peer, Peer::Udp(peer) if peer == from))
            else {
                tracing::debug!(%from, "a datagram from nobody peered");
                continue;
            };
            let Some(frame) = frame_in(&buf[..len]) else {
                tracing::trace!(channel = %name, %from, len, "not a frame");
                continue;
            };
            // No listeners is not an error: a peer may talk before
            // ukza is up.
            let _ = channel.received.send(heard(name, frame));
        }
    }
}

/// A TCP channel's connection, made or taken again whenever it is
/// lost, for as long as the channel lives.  What was put in the outbox
/// while there was none is dropped when one is made: those frames were
/// refused, and anything left was for a connection that has gone.
async fn stream(
    name: String,
    connecting: Connecting,
    mut outbox: mpsc::Receiver<Vec<u8>>,
    connected: Arc<AtomicBool>,
    received: broadcast::Sender<modem::Frame>,
) {
    loop {
        let stream = match connecting.next().await {
            Ok(stream) => stream,
            Err(e) => {
                tracing::debug!(channel = %name, error = %e, "no connection yet");
                tokio::time::sleep(RECONNECT).await;
                continue;
            }
        };
        while outbox.try_recv().is_ok() {}
        tracing::info!(channel = %name, "connected");
        connected.store(true, Ordering::SeqCst);
        let (reader, mut writer) = stream.into_split();
        let mut frames = FramedRead::new(reader, Kiss);
        loop {
            tokio::select! {
                frame = frames.next() => match frame {
                    Some(Ok(frame)) => {
                        let _ = received.send(heard(&name, &frame));
                    }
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
impl Modem for Arc<Axudp> {
    type ReceiveFramesStream = Pin<Box<dyn Stream<Item = Result<modem::Frame, Status>> + Send>>;

    async fn receive_frames(
        &self,
        _: Request<modem::ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        let mut subscriptions = self.channels.values().map(|c| c.received.subscribe());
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
            return Ok(refused(format!("unknown channel: '{}'", request.channel)));
        };
        let framed = with_trailer(&request.payload);
        if framed.len() > self.mtu {
            return Ok(refused(format!(
                "{} bytes with the trailer, and the peer reads {}",
                framed.len(),
                self.mtu
            )));
        }
        match &channel.peer {
            Peer::Udp(addr) => {
                let Some(socket) = &self.socket else {
                    return Ok(refused("no UDP socket is bound".into()));
                };
                match socket.send_to(&framed, addr).await {
                    Ok(_) => Ok(accepted()),
                    Err(e) => Ok(refused(e.to_string())),
                }
            }
            Peer::Tcp { outbox, connected } => {
                if !connected.load(Ordering::SeqCst) {
                    return Ok(refused("the TCP peer is not connected".into()));
                }
                match outbox.try_send(on_stream(&request.payload)) {
                    Ok(()) => Ok(accepted()),
                    Err(_) => Ok(refused("the TCP peer is not keeping up".into())),
                }
            }
        }
    }

    type WatchDcdStream = Pin<Box<dyn Stream<Item = Result<modem::DcdEvent, Status>> + Send>>;

    async fn watch_dcd(
        &self,
        request: Request<modem::DcdRequest>,
    ) -> Result<Response<Self::WatchDcdStream>, Status> {
        let channel = request.into_inner().channel;
        if !self.channels.contains_key(&channel) {
            return Err(Status::not_found(format!("unknown channel: '{channel}'")));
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
            return Err(Status::not_found(format!("unknown channel: '{channel}'")));
        }
        Ok(Response::new(carrier_event(&channel, false)))
    }

    async fn list_channels(
        &self,
        _: Request<modem::ListChannelsRequest>,
    ) -> Result<Response<modem::ListChannelsResponse>, Status> {
        Ok(Response::new(modem::ListChannelsResponse {
            channels: self
                .channels
                .keys()
                .map(|name| modem::ChannelInfo {
                    channel: name.clone(),
                    audio_device: "udp".into(),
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
        Err(Status::unimplemented("this transport keeps no statistics"))
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let args = Args::parse();
    let channels: Vec<(String, Reach)> = args
        .peers
        .iter()
        .map(|(name, addr)| (name.clone(), Reach::Udp(*addr)))
        .chain(
            args.tcp_connects
                .iter()
                .map(|(name, addr)| (name.clone(), Reach::TcpConnect(*addr))),
        )
        .chain(
            args.tcp_listens
                .iter()
                .map(|(name, addr)| (name.clone(), Reach::TcpListen(*addr))),
        )
        .collect();
    if channels.is_empty() {
        anyhow::bail!("a channel is needed: --peer, --tcp-connect or --tcp-listen");
    }
    let axudp = Axudp::start(args.bind, &channels, args.mtu).await?;
    tracing::info!(
        listen = %args.listen,
        bind = %args.bind,
        channels = ?channels,
        mtu = args.mtu,
        "moving frames"
    );
    if let Some(receiving_on) = axudp.receiving_on().transpose()? {
        tracing::info!("axudp is receiving on {receiving_on}");
    }
    let bound = listen::bind(&args.listen).await?;
    tracing::info!("axudp is listening on {}", bound.at()?);
    listen::serve(
        bound.incoming(),
        tonic::transport::Server::builder().add_service(ModemServer::new(axudp)),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
#[path = "axudp/tests.rs"]
mod tests;
