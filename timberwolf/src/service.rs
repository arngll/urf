//! gRPC service implementation.

use std::pin::Pin;

use tokio::sync::broadcast;
use tokio_stream::Stream;
use tokio_stream::wrappers::BroadcastStream;
use tonic::{Request, Response, Status};

use crate::TelemetryMap;
use crate::config;
use crate::proto;
use crate::proto::modem_server::Modem;

/// The gRPC service implementation.
pub struct ModemService {
    frame_tx: broadcast::Sender<proto::Frame>,
    telemetry: TelemetryMap,
    channels: Vec<config::ChannelConfig>,
}

impl ModemService {
    pub fn new(
        frame_tx: broadcast::Sender<proto::Frame>,
        telemetry: TelemetryMap,
        channels: Vec<config::ChannelConfig>,
    ) -> Self {
        Self {
            frame_tx,
            telemetry,
            channels,
        }
    }
}

#[tonic::async_trait]
impl Modem for ModemService {
    type ReceiveFramesStream = Pin<Box<dyn Stream<Item = Result<proto::Frame, Status>> + Send>>;

    async fn receive_frames(
        &self,
        _req: Request<proto::ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        use tokio_stream::StreamExt;

        let rx = self.frame_tx.subscribe();
        let stream = BroadcastStream::new(rx).filter_map(|result| match result {
            Ok(frame) => Some(Ok(frame)),
            Err(_) => None, // skip lagged messages
        });

        Ok(Response::new(Box::pin(stream)))
    }

    async fn transmit(
        &self,
        _req: Request<proto::TransmitRequest>,
    ) -> Result<Response<proto::TransmitResponse>, Status> {
        // TODO: route to the appropriate channel's TX queue.
        Ok(Response::new(proto::TransmitResponse {
            accepted: false,
            error: "TX not yet implemented".into(),
        }))
    }

    async fn get_channel_stats(
        &self,
        req: Request<proto::ChannelStatsRequest>,
    ) -> Result<Response<proto::ChannelStatsResponse>, Status> {
        let filter = &req.get_ref().channel;

        let channels: Vec<proto::ChannelStats> = self
            .telemetry
            .iter()
            .filter(|(id, _)| filter.is_empty() || *id == filter)
            .map(|(id, telem)| {
                let t = telem.lock().unwrap();
                build_channel_stats(id, &t)
            })
            .collect();

        Ok(Response::new(proto::ChannelStatsResponse { channels }))
    }

    async fn list_channels(
        &self,
        _req: Request<proto::ListChannelsRequest>,
    ) -> Result<Response<proto::ListChannelsResponse>, Status> {
        let channels = self
            .channels
            .iter()
            .map(|ch| proto::ChannelInfo {
                channel: ch.id.clone(),
                audio_device: ch.device.clone(),
                sample_rate: ch.sample_rate,
                modulations: ch
                    .modulations
                    .iter()
                    .map(|m| proto_modulation(m.modulation_type()).into())
                    .collect(),
                framing: ch
                    .framings
                    .iter()
                    .map(|&f| proto_framing(f).into())
                    .collect(),
            })
            .collect();

        Ok(Response::new(proto::ListChannelsResponse { channels }))
    }
}

/// Convert internal telemetry to proto ChannelStats.
fn build_channel_stats(
    channel_id: &str,
    t: &crate::telemetry::ChannelTelemetry,
) -> proto::ChannelStats {
    let frame_counts = t
        .frame_counts
        .iter()
        .map(|(key, count)| proto::FrameCount {
            framing: proto_framing(key.framing).into(),
            modulation: proto_modulation(key.modulation).into(),
            decoded: count.decoded,
            failed: count.failed,
        })
        .collect();

    proto::ChannelStats {
        channel: channel_id.into(),
        frame_counts,
        rs_corrections_total: t.rs_corrections_total,
        signal_rms: t.signal_rms,
        noise_rms: t.noise_rms,
        snr_db: t.snr_db(),
        occupancy: t.occupancy,
        inter_frame_time_p50_ns: t.inter_frame_p50_ns(),
        inter_frame_time_p95_ns: t.inter_frame_p95_ns(),
        inter_frame_time_p99_ns: t.inter_frame_p99_ns(),
        inter_frame_time_window: t.inter_frame_window(),
        collisions: t.collisions,
        uptime_ns: t.uptime_ns(),
    }
}

fn proto_modulation(m: config::Modulation) -> proto::Modulation {
    match m {
        config::Modulation::Afsk1200 => proto::Modulation::Afsk1200,
        config::Modulation::G3ruh9600 => proto::Modulation::G3ruh9600,
        config::Modulation::Qpsk => proto::Modulation::Qpsk,
        config::Modulation::Oqpsk => proto::Modulation::Oqpsk,
    }
}

fn proto_framing(f: config::Framing) -> proto::Framing {
    match f {
        config::Framing::Hdlc => proto::Framing::Hdlc,
        config::Framing::Fx25 => proto::Framing::Fx25,
        config::Framing::Il2p => proto::Framing::Il2p,
        config::Framing::Ieee802154 => proto::Framing::Ieee802154,
    }
}
