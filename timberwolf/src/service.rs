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
use crate::tx::{TxRequest, TxResult};

/// Map of channel ID → TX request sender.
pub type TxSenderMap = std::collections::HashMap<String, std::sync::mpsc::Sender<TxRequest>>;

/// The gRPC service implementation.
pub struct ModemService {
    frame_tx: broadcast::Sender<proto::Frame>,
    telemetry: TelemetryMap,
    channels: Vec<config::ChannelConfig>,
    tx_senders: TxSenderMap,
    ptt_states: crate::PttStateMap,
}

impl ModemService {
    pub fn new(
        frame_tx: broadcast::Sender<proto::Frame>,
        telemetry: TelemetryMap,
        channels: Vec<config::ChannelConfig>,
        tx_senders: TxSenderMap,
        ptt_states: crate::PttStateMap,
    ) -> Self {
        Self {
            frame_tx,
            telemetry,
            channels,
            tx_senders,
            ptt_states,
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
        req: Request<proto::TransmitRequest>,
    ) -> Result<Response<proto::TransmitResponse>, Status> {
        let inner = req.into_inner();

        let channel = &inner.channel;
        let tx_sender = match self.tx_senders.get(channel) {
            Some(s) => s,
            None => {
                return Ok(Response::new(proto::TransmitResponse {
                    accepted: false,
                    error: format!("unknown channel: '{}'", channel),
                }));
            }
        };

        let modulation = match proto::Modulation::try_from(inner.modulation) {
            Ok(proto::Modulation::Afsk1200) => config::Modulation::Afsk1200,
            Ok(proto::Modulation::G3ruh9600) => config::Modulation::G3ruh9600,
            Ok(proto::Modulation::Qpsk) => config::Modulation::Qpsk,
            Ok(proto::Modulation::Oqpsk) => config::Modulation::Oqpsk,
            _ => {
                return Ok(Response::new(proto::TransmitResponse {
                    accepted: false,
                    error: "unknown modulation".into(),
                }));
            }
        };

        let framing = match proto::Framing::try_from(inner.framing) {
            Ok(proto::Framing::Hdlc) => config::Framing::Hdlc,
            Ok(proto::Framing::Fx25) => config::Framing::Fx25,
            Ok(proto::Framing::Il2p) => config::Framing::Il2p,
            Ok(proto::Framing::Ieee802154) => config::Framing::Ieee802154,
            _ => {
                return Ok(Response::new(proto::TransmitResponse {
                    accepted: false,
                    error: "unknown framing".into(),
                }));
            }
        };

        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();

        let tx_req = TxRequest {
            payload: inner.payload.into(),
            framing,
            modulation,
            reply: reply_tx,
        };

        if tx_sender.send(tx_req).is_err() {
            return Ok(Response::new(proto::TransmitResponse {
                accepted: false,
                error: "channel processing thread not running".into(),
            }));
        }

        // Await the processing thread's reply.
        match reply_rx.await {
            Ok(TxResult::Accepted) => Ok(Response::new(proto::TransmitResponse {
                accepted: true,
                error: String::new(),
            })),
            Ok(TxResult::Error(e)) => Ok(Response::new(proto::TransmitResponse {
                accepted: false,
                error: e,
            })),
            Err(_) => Ok(Response::new(proto::TransmitResponse {
                accepted: false,
                error: "processing thread dropped reply".into(),
            })),
        }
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
                let t = telem.lock().unwrap_or_else(|e| e.into_inner());
                let ptt = self
                    .ptt_states
                    .get(id.as_str())
                    .map(|a| a.load(std::sync::atomic::Ordering::Relaxed))
                    .unwrap_or(false);
                build_channel_stats(id, &t, ptt)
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
    ptt_keyed: bool,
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
        ptt_keyed,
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
