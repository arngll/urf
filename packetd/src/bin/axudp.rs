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

// tonic returns Result<Response<T>, Status>, and Status is large.
// That is tonic's shape, not ours, and every handler here returns one.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use clap::Parser;
use tokio::net::UdpSocket;
use tokio::sync::broadcast;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

pub mod modem {
    tonic::include_proto!("modem");
}

#[path = "../modem_listen.rs"]
mod modem_listen;
use modem_listen::Listen;

use modem::modem_server::{Modem, ModemServer};

/// The CRC LinBPQ and ax25ipd put after a frame: CRC-16/X.25.
const CRC: crc::Crc<u16> = crc::Crc::<u16>::new(&crc::CRC_16_IBM_SDLC);

/// What CRC-16/X.25 leaves over a frame and its own trailer, once
/// the algorithm's final complement is applied: the residue 0xF0B8,
/// complemented.
const GOOD: u16 = 0x0F47;

/// The length of a keepalive datagram, which is not a frame.
const KEEPALIVE: usize = 9;

/// How many frames a channel holds for a listener that is behind.
const CHANNEL_DEPTH: usize = 256;

/// A frame's bytes with their trailer, as a datagram to a peer.
fn with_trailer(frame: &[u8]) -> Vec<u8> {
    let mut datagram = Vec::with_capacity(frame.len() + 2);
    datagram.extend_from_slice(frame);
    datagram.extend_from_slice(&CRC.checksum(frame).to_le_bytes());
    datagram
}

/// The frame in a datagram, if it is one: not a keepalive, and its
/// trailer agrees with its bytes.
fn frame_in(datagram: &[u8]) -> Option<&[u8]> {
    if datagram.len() == KEEPALIVE || datagram.len() < 3 {
        return None;
    }
    if CRC.checksum(datagram) != GOOD {
        return None;
    }
    Some(&datagram[..datagram.len() - 2])
}

#[derive(Parser)]
#[command(
    name = "axudp",
    about = "A frame transport over UDP, shaped like a modem"
)]
struct Args {
    /// Address to serve the modem interface on.
    #[arg(long, default_value = "127.0.0.1:50051")]
    listen: Listen,

    /// The UDP address to send from and receive on.
    #[arg(long, default_value = "0.0.0.0:10093")]
    bind: SocketAddr,

    /// A channel and its peer, as `name=host:port`.  Every frame
    /// transmitted on the channel goes to the peer, and every datagram
    /// from the peer is a frame received on the channel.
    #[arg(long = "peer", value_parser = parse_peer, required = true)]
    peers: Vec<(String, SocketAddr)>,

    /// The largest datagram a peer reads, trailer included.
    #[arg(long, default_value_t = 500)]
    mtu: usize,
}

fn parse_peer(text: &str) -> Result<(String, SocketAddr), String> {
    let (name, addr) = text
        .split_once('=')
        .ok_or_else(|| format!("'{text}' is not name=host:port"))?;
    let addr: SocketAddr = addr
        .parse()
        .map_err(|e| format!("'{addr}' is not host:port: {e}"))?;
    if name.is_empty() {
        return Err("a channel needs a name".into());
    }
    Ok((name.to_owned(), addr))
}

/// A channel: the peer it is, and what has been received on it.
struct Channel {
    peer: SocketAddr,
    received: broadcast::Sender<modem::Frame>,
}

struct Axudp {
    socket: Arc<UdpSocket>,
    channels: BTreeMap<String, Channel>,
    mtu: usize,
}

impl Axudp {
    /// Bind the socket and start receiving from every peer.
    async fn start(
        bind: SocketAddr,
        peers: &[(String, SocketAddr)],
        mtu: usize,
    ) -> std::io::Result<Arc<Self>> {
        let socket = Arc::new(UdpSocket::bind(bind).await?);
        let channels = peers
            .iter()
            .map(|(name, peer)| {
                let (received, _) = broadcast::channel(CHANNEL_DEPTH);
                (
                    name.clone(),
                    Channel {
                        peer: *peer,
                        received,
                    },
                )
            })
            .collect();
        let this = Arc::new(Self {
            socket,
            channels,
            mtu,
        });
        tokio::spawn(Arc::clone(&this).receive());
        Ok(this)
    }

    /// Receive datagrams for as long as the socket lives, delivering
    /// each frame on the channel its peer is.
    async fn receive(self: Arc<Self>) {
        let mut buf = vec![0u8; 65535];
        loop {
            let (len, from) = match self.socket.recv_from(&mut buf).await {
                Ok(received) => received,
                Err(e) => {
                    tracing::error!(error = %e, "receiving stopped");
                    return;
                }
            };
            let Some((name, channel)) = self.channels.iter().find(|(_, c)| c.peer == from) else {
                tracing::debug!(%from, "a datagram from nobody peered");
                continue;
            };
            let Some(frame) = frame_in(&buf[..len]) else {
                tracing::trace!(channel = %name, %from, len, "not a frame");
                continue;
            };
            // No listeners is not an error: a peer may talk before
            // ukza is up.
            let _ = channel.received.send(modem::Frame {
                channel: name.clone(),
                modulation: 0,
                framing: 0,
                payload: frame.to_vec(),
                signal: None,
                timestamp_ns: 0,
            });
        }
    }
}

#[tonic::async_trait]
impl Modem for Arc<Axudp> {
    type ReceiveFramesStream = Pin<Box<dyn Stream<Item = Result<modem::Frame, Status>> + Send>>;

    async fn receive_frames(
        &self,
        _: Request<modem::ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        let mut streams: Vec<Pin<Box<dyn Stream<Item = _> + Send>>> = self
            .channels
            .values()
            .map(|c| {
                Box::pin(tokio_stream::wrappers::BroadcastStream::new(
                    c.received.subscribe(),
                )) as Pin<Box<dyn Stream<Item = _> + Send>>
            })
            .collect();
        // At least one channel, by construction: a peer is required.
        let first = streams.pop().expect("a peer is required");
        let merged = streams
            .into_iter()
            .fold(first, |acc, next| Box::pin(acc.merge(next)));
        let stream = merged.filter_map(|item| match item {
            Ok(frame) => Some(Ok(frame)),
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
        let request = request.into_inner();
        let Some(channel) = self.channels.get(&request.channel) else {
            return Ok(Response::new(modem::TransmitResponse {
                accepted: false,
                error: format!("unknown channel: '{}'", request.channel),
            }));
        };
        let datagram = with_trailer(&request.payload);
        if datagram.len() > self.mtu {
            return Ok(Response::new(modem::TransmitResponse {
                accepted: false,
                error: format!(
                    "{} bytes with the trailer, and the peer reads {}",
                    datagram.len(),
                    self.mtu
                ),
            }));
        }
        match self.socket.send_to(&datagram, channel.peer).await {
            Ok(_) => Ok(Response::new(modem::TransmitResponse {
                accepted: true,
                error: String::new(),
            })),
            Err(e) => Ok(Response::new(modem::TransmitResponse {
                accepted: false,
                error: e.to_string(),
            })),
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
        let quiet = modem::DcdEvent {
            channel,
            carrier_detected: false,
            signal_rms: 0.0,
            noise_rms: 0.0,
            snr_db: 0.0,
            timestamp_ns: 0,
        };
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
        Ok(Response::new(modem::DcdEvent {
            channel,
            carrier_detected: false,
            signal_rms: 0.0,
            noise_rms: 0.0,
            snr_db: 0.0,
            timestamp_ns: 0,
        }))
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
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let args = Args::parse();
    let axudp = Axudp::start(args.bind, &args.peers, args.mtu).await?;
    tracing::info!(
        listen = %args.listen,
        bind = %args.bind,
        peers = ?args.peers,
        mtu = args.mtu,
        "moving frames"
    );
    modem_listen::serve(
        &args.listen,
        tonic::transport::Server::builder().add_service(ModemServer::new(axudp)),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trailer_is_crc_16_x25_low_byte_first() {
        // The check value of CRC-16/X.25: "123456789" -> 0x906E.
        assert_eq!(with_trailer(b"123456789"), b"123456789\x6e\x90".to_vec());
    }

    #[test]
    fn a_datagram_whose_trailer_agrees_is_a_frame_and_one_that_does_not_is_not() {
        let datagram = with_trailer(b"a frame of some length");
        assert_eq!(frame_in(&datagram), Some(&b"a frame of some length"[..]));
        let mut corrupt = datagram.clone();
        corrupt[2] ^= 0x01;
        assert_eq!(frame_in(&corrupt), None);
        assert_eq!(
            frame_in(&with_trailer(b"1234567")),
            None,
            "nine bytes is a keepalive"
        );
        assert_eq!(frame_in(&[]), None);
    }

    #[tokio::test]
    async fn a_frame_transmitted_to_a_peer_is_received_there_as_it_was() {
        let a_udp: SocketAddr = "127.0.0.1:0".parse().unwrap();
        // Bind each first so the other can be told the port.
        let probe_a = UdpSocket::bind(a_udp).await.unwrap();
        let addr_a = probe_a.local_addr().unwrap();
        drop(probe_a);
        let probe_b = UdpSocket::bind(a_udp).await.unwrap();
        let addr_b = probe_b.local_addr().unwrap();
        drop(probe_b);
        let a = Axudp::start(addr_a, &[("link".into(), addr_b)], 500)
            .await
            .unwrap();
        let b = Axudp::start(addr_b, &[("link".into(), addr_a)], 500)
            .await
            .unwrap();

        let mut heard_at_b = b
            .receive_frames(Request::new(modem::ReceiveRequest {}))
            .await
            .unwrap()
            .into_inner();
        let sent = a
            .transmit(Request::new(modem::TransmitRequest {
                channel: "link".into(),
                modulation: 0,
                framing: 0,
                payload: b"an AX.25 or ARNGLL frame".to_vec(),
            }))
            .await
            .unwrap()
            .into_inner();
        assert!(sent.accepted, "{}", sent.error);
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), heard_at_b.next())
            .await
            .expect("the frame should arrive")
            .unwrap()
            .unwrap();
        assert_eq!(frame.channel, "link");
        assert_eq!(frame.payload, b"an AX.25 or ARNGLL frame".to_vec());
        assert_eq!(frame.signal, None);

        let too_big = a
            .transmit(Request::new(modem::TransmitRequest {
                channel: "link".into(),
                modulation: 0,
                framing: 0,
                payload: vec![0; 499],
            }))
            .await
            .unwrap()
            .into_inner();
        assert!(!too_big.accepted);
        assert_eq!(
            too_big.error,
            "501 bytes with the trailer, and the peer reads 500"
        );
    }
}
