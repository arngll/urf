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
//! A station hears its own transmissions, as it would on a real
//! channel with a nearby receiver.  That is harmless: a frame is only
//! acted on if it is addressed to the station that receives it.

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

struct Ether {
    channels: BTreeMap<String, broadcast::Sender<modem::Frame>>,
}

impl Ether {
    fn channel(&self, name: &str) -> Result<&broadcast::Sender<modem::Frame>, Status> {
        self.channels
            .get(name)
            .ok_or_else(|| Status::not_found(format!("unknown channel: '{name}'")))
    }
}

#[tonic::async_trait]
impl Modem for Ether {
    type ReceiveFramesStream = Pin<Box<dyn Stream<Item = Result<modem::Frame, Status>> + Send>>;

    async fn receive_frames(
        &self,
        _: Request<modem::ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        // One stream delivers every channel, as the real modem does;
        // each frame says which channel it came off.
        let mut receivers: Vec<_> = self
            .channels
            .values()
            .map(|tx| tokio_stream::wrappers::BroadcastStream::new(tx.subscribe()))
            .collect();
        let merged = match receivers.pop() {
            Some(first) => receivers.into_iter().fold(
                Box::pin(first) as Pin<Box<dyn Stream<Item = _> + Send>>,
                |acc, next| Box::pin(acc.merge(next)),
            ),
            None => return Err(Status::failed_precondition("no channels")),
        };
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
        let Ok(channel) = self.channel(&request.channel) else {
            return Ok(Response::new(modem::TransmitResponse {
                accepted: false,
                error: format!("unknown channel: '{}'", request.channel),
            }));
        };
        let frame = modem::Frame {
            channel: request.channel.clone(),
            modulation: request.modulation,
            framing: request.framing,
            payload: request.payload,
            signal: Some(modem::SignalReport {
                level: 1.0,
                noise_floor: 0.0,
                snr_db: 99.0,
                rs_corrections: 0,
            }),
            timestamp_ns: 0,
        };
        tracing::debug!(
            channel = %request.channel,
            bytes = frame.payload.len(),
            "delivering a frame"
        );
        // No listeners is not an error: transmitting into an empty
        // channel is what a station does most of the time.
        let _ = channel.send(frame);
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
                .keys()
                .map(|name| modem::ChannelInfo {
                    channel: name.clone(),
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
    let channels: BTreeMap<String, broadcast::Sender<modem::Frame>> = args
        .channels
        .iter()
        .map(|name| (name.clone(), broadcast::channel(CHANNEL_DEPTH).0))
        .collect();

    tracing::info!(
        listen = %args.listen,
        channels = ?args.channels,
        "delivering frames"
    );
    tonic::transport::Server::builder()
        .add_service(ModemServer::new(Ether { channels }))
        .serve(args.listen)
        .await?;
    Ok(())
}
