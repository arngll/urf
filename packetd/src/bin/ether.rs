// SPDX-License-Identifier: MIT

//! A modem with no radio in it.
//!
//! ukza speaks to a modem over `modem.proto` and will not start
//! without one, so a station cannot be exercised — or two stations put
//! on the same channel — without hardware.  `ether` is that modem with
//! the radio taken out: every frame transmitted on a channel is
//! delivered to everyone listening on it, immediately and without
//! loss.
//!
//! That makes it a channel with no propagation, no collisions, no
//! noise and no delay, which is the point: it isolates the protocol
//! and session machinery from the air.  It is not a channel simulator
//! and should not be mistaken for one — nothing here will find a
//! timing bug that only shows up at 1200 baud.
//!
//! A station does not hear its own transmissions.  A half-duplex
//! radio cannot receive while it sends, and a station that did hear
//! itself would digipeat its own frames, acknowledge its own ARNGLL
//! frames, and count its own traffic as heard; so a frame is
//! delivered to every connection on the channel but the one that
//! transmitted it.
//!
//! Nothing is reported that was not measured: a frame has no signal
//! report and no timestamp, and carrier detect says the channel is
//! quiet, which it is.

// tonic returns Result<Response<T>, Status>, and Status is large.
// That is tonic's shape, not ours, and every handler here returns one.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::pin::Pin;

use clap::Parser;
use tokio::sync::broadcast;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

pub mod modem {
    tonic::include_proto!("modem");
}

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
    listen: std::net::SocketAddr,

    /// Channels to serve.  Every station naming the same channel
    /// hears every other.
    #[arg(long = "channel", default_values_t = [String::from("2m")])]
    channels: Vec<String>,
}

/// A frame on a channel, and the connection that put it there.
#[derive(Clone)]
struct OnAir {
    from: Option<std::net::SocketAddr>,
    frame: modem::Frame,
}

/// The channels served: at least one, by construction.
struct Channels {
    first: (String, broadcast::Sender<OnAir>),
    rest: BTreeMap<String, broadcast::Sender<OnAir>>,
}

impl Channels {
    /// `None` when no channel is named.
    fn new(names: &[String]) -> Option<Self> {
        let (first, rest) = names.split_first()?;
        let sender = || broadcast::channel(CHANNEL_DEPTH).0;
        Some(Self {
            first: (first.clone(), sender()),
            rest: rest.iter().map(|name| (name.clone(), sender())).collect(),
        })
    }

    fn all(&self) -> impl Iterator<Item = (&String, &broadcast::Sender<OnAir>)> {
        std::iter::once((&self.first.0, &self.first.1)).chain(self.rest.iter())
    }

    fn named(&self, name: &str) -> Option<&broadcast::Sender<OnAir>> {
        self.all()
            .find(|(n, _)| n.as_str() == name)
            .map(|(_, tx)| tx)
    }

    fn names(&self) -> Vec<String> {
        self.all().map(|(n, _)| n.clone()).collect()
    }
}

struct Ether {
    channels: Channels,
}

impl Ether {
    fn channel(&self, name: &str) -> Result<&broadcast::Sender<OnAir>, Status> {
        self.channels
            .named(name)
            .ok_or_else(|| Status::not_found(format!("unknown channel: '{name}'")))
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
        let (first, rest) = (&self.channels.first.1, &self.channels.rest);
        let merged = rest.values().fold(
            Box::pin(tokio_stream::wrappers::BroadcastStream::new(
                first.subscribe(),
            )) as Pin<Box<dyn Stream<Item = _> + Send>>,
            |acc, next| {
                Box::pin(acc.merge(tokio_stream::wrappers::BroadcastStream::new(
                    next.subscribe(),
                )))
            },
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
        // No listeners is not an error: transmitting into an empty
        // channel is what a station does most of the time.
        let _ = channel.send(OnAir { from, frame });
        Ok(Response::new(modem::TransmitResponse {
            accepted: true,
            error: String::new(),
        }))
    }

    type WatchDcdStream = Pin<Box<dyn Stream<Item = Result<modem::DcdEvent, Status>> + Send>>;

    async fn watch_dcd(
        &self,
        request: Request<modem::DcdRequest>,
    ) -> Result<Response<Self::WatchDcdStream>, Status> {
        let channel = request.into_inner().channel;
        self.channel(&channel)?;
        // The channel is never busy: there is no carrier to detect and
        // nothing to collide with.  Say so once and stay silent, which
        // is what a receiver on a quiet frequency reports.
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
        self.channel(&channel)?;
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
    let Some(channels) = Channels::new(&args.channels) else {
        return Err("no channel to serve".into());
    };

    tracing::info!(
        listen = %args.listen,
        channels = ?channels.names(),
        "delivering frames"
    );
    tonic::transport::Server::builder()
        .add_service(ModemServer::new(Ether { channels }))
        .serve(args.listen)
        .await?;
    Ok(())
}
