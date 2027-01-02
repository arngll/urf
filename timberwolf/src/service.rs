//! gRPC service implementation.
// SPDX-License-Identifier: ISC

use crate::ChannelMap;
use crate::config;
use crate::tx::{TxRequest, TxResult};

use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::TryStreamExt;
use modem_api::modem_server::Modem;
use tokio::sync::{broadcast, oneshot};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status, Streaming};

/// Converts a broadcast receiver into a gRPC stream.  If the client lags,
/// the items it missed are dropped.
fn broadcast_to_stream<T: Clone + Send + 'static>(
    rx: broadcast::Receiver<T>,
    label: &'static str,
) -> impl Stream<Item = Result<T, Status>> {
    use tokio_stream::StreamExt;
    BroadcastStream::new(rx).filter_map(move |result| match result {
        Ok(item) => Some(Ok(item)),
        Err(e) => {
            tracing::warn!("{label} client lagged: {e:?}");
            None
        }
    })
}

const QUEUED_PER_STREAM: usize = 256;

type Answers = Pin<Box<dyn Stream<Item = Result<modem_api::TransmitResponse, Status>> + Send>>;

/// The gRPC service implementation.
pub struct ModemService {
    frame_tx: broadcast::Sender<modem_api::Frame>,
    channels: Arc<ChannelMap>,
}

impl ModemService {
    pub fn new(frame_tx: broadcast::Sender<modem_api::Frame>, channels: Arc<ChannelMap>) -> Self {
        Self { frame_tx, channels }
    }

    pub(crate) fn answers(
        &self,
        requests: impl Stream<Item = Result<modem_api::TransmitRequest, Status>> + Send + 'static,
    ) -> Answers {
        let channels = Arc::clone(&self.channels);
        let answers = requests
            .map_ok(move |request| answer(queue(&channels, request, Instant::now())))
            .try_buffered(QUEUED_PER_STREAM);
        Box::pin(answers)
    }
}

fn queue(
    channels: &ChannelMap,
    request: modem_api::TransmitRequest,
    taken_at: Instant,
) -> Result<oneshot::Receiver<TxResult>, String> {
    let handle = channels
        .get(&request.channel)
        .ok_or_else(|| format!("unknown channel: '{}'", request.channel))?;

    let modulation = match modem_api::Modulation::try_from(request.modulation) {
        Ok(modem_api::Modulation::Afsk1200) => config::Modulation::Afsk1200,
        Ok(modem_api::Modulation::G3ruh9600) => config::Modulation::G3ruh9600,
        Ok(modem_api::Modulation::Qpsk) => config::Modulation::Qpsk,
        Ok(modem_api::Modulation::Oqpsk) => config::Modulation::Oqpsk,
        _ => return Err("unknown modulation".into()),
    };

    let framing = match modem_api::Framing::try_from(request.framing) {
        Ok(modem_api::Framing::Hdlc) => config::Framing::Hdlc,
        Ok(modem_api::Framing::Fx25) => config::Framing::Fx25,
        Ok(modem_api::Framing::Il2p) => config::Framing::Il2p(config::TrailingCrc::Absent),
        Ok(modem_api::Framing::Il2pc) => config::Framing::Il2p(config::TrailingCrc::Present),
        Ok(modem_api::Framing::Ieee802154) => config::Framing::Ieee802154,
        _ => return Err("unknown framing".into()),
    };

    let (reply, result) = oneshot::channel();
    handle
        .tx_sender
        .send(TxRequest {
            payload: request.payload,
            framing,
            modulation,
            skip_persistence: request.skip_persistence,
            deadline: request.longest_wait_ns.map(|wait| taken_at + Duration::from_nanos(wait)),
            reply,
        })
        .map_err(|_| "channel processing thread not running")?;
    Ok(result)
}

async fn answer(
    queued: Result<oneshot::Receiver<TxResult>, String>,
) -> Result<modem_api::TransmitResponse, Status> {
    let result = match queued {
        Ok(result) => result
            .await
            .unwrap_or_else(|_| TxResult::Error("processing thread dropped reply".into())),
        Err(refusal) => TxResult::Error(refusal),
    };
    Ok(match result {
        TxResult::Accepted => modem_api::TransmitResponse { accepted: true, ..Default::default() },
        TxResult::TooLate => modem_api::TransmitResponse {
            error: "the channel was not clear before the frame's deadline".into(),
            too_late: true,
            ..Default::default()
        },
        TxResult::Error(error) => modem_api::TransmitResponse { error, ..Default::default() },
    })
}

#[tonic::async_trait]
impl Modem for ModemService {
    type ReceiveFramesStream = Pin<Box<dyn Stream<Item = Result<modem_api::Frame, Status>> + Send>>;

    async fn receive_frames(
        &self,
        _req: Request<modem_api::ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        let rx = self.frame_tx.subscribe();
        let stream = broadcast_to_stream(rx, "ReceiveFrames");
        Ok(Response::new(Box::pin(stream)))
    }

    type TransmitStream = Answers;

    async fn transmit(
        &self,
        req: Request<Streaming<modem_api::TransmitRequest>>,
    ) -> Result<Response<Self::TransmitStream>, Status> {
        Ok(Response::new(self.answers(req.into_inner())))
    }

    async fn get_channel_stats(
        &self,
        req: Request<modem_api::ChannelStatsRequest>,
    ) -> Result<Response<modem_api::ChannelStatsResponse>, Status> {
        let filter = &req.get_ref().channel;

        let channels: Vec<modem_api::ChannelStats> = self
            .channels
            .iter()
            .filter(|(id, _)| filter.is_empty() || *id == filter)
            .map(|(id, handle)| {
                let t = handle.telemetry.lock().unwrap_or_else(|e| e.into_inner());
                let ptt = handle.is_ptt_active();
                let dcd = handle.is_dcd_active();
                build_channel_stats(id, &t, ptt, dcd)
            })
            .collect();

        Ok(Response::new(modem_api::ChannelStatsResponse { channels }))
    }

    type WatchDcdStream = Pin<Box<dyn Stream<Item = Result<modem_api::DcdEvent, Status>> + Send>>;

    async fn watch_dcd(
        &self,
        req: Request<modem_api::DcdRequest>,
    ) -> Result<Response<Self::WatchDcdStream>, Status> {
        let channel = &req.get_ref().channel;
        let handle = self
            .channels
            .get(channel)
            .ok_or_else(|| Status::not_found(format!("unknown channel: '{channel}'")))?;

        let rx = handle.dcd_tx.subscribe();

        // The stream begins with the current state.
        let initial = current_dcd_event(handle, channel);

        // After that it carries the edges as they are broadcast.
        let edge_stream = broadcast_to_stream(rx, "WatchDcd");
        let stream = tokio_stream::once(Ok(initial)).chain(edge_stream);

        Ok(Response::new(Box::pin(stream)))
    }

    async fn get_dcd(
        &self,
        req: Request<modem_api::DcdRequest>,
    ) -> Result<Response<modem_api::DcdEvent>, Status> {
        let channel = &req.get_ref().channel;
        let handle = self
            .channels
            .get(channel)
            .ok_or_else(|| Status::not_found(format!("unknown channel: '{channel}'")))?;

        Ok(Response::new(current_dcd_event(handle, channel)))
    }

    async fn list_channels(
        &self,
        _req: Request<modem_api::ListChannelsRequest>,
    ) -> Result<Response<modem_api::ListChannelsResponse>, Status> {
        let channels = self
            .channels
            .values()
            .map(|handle| {
                let ch = &handle.config;
                modem_api::ChannelInfo {
                    channel: ch.id.clone(),
                    audio_device: ch.device.clone(),
                    sample_rate: ch.sample_rate,
                    modulations: ch
                        .modulations
                        .iter()
                        .map(|m| i32::from(modem_api::Modulation::from(m.modulation_type())))
                        .collect(),
                    framing: ch
                        .framings
                        .iter()
                        .map(|&f| i32::from(modem_api::Framing::from(f)))
                        .collect(),
                }
            })
            .collect();

        Ok(Response::new(modem_api::ListChannelsResponse { channels }))
    }
}

/// Build a DcdEvent from current channel state.
fn current_dcd_event(handle: &crate::ChannelHandle, channel: &str) -> modem_api::DcdEvent {
    let t = handle.telemetry.lock().unwrap_or_else(|e| e.into_inner());
    modem_api::DcdEvent {
        channel: channel.into(),
        carrier_detected: handle.is_dcd_active(),
        signal_rms: t.signal_rms,
        noise_rms: t.noise_rms,
        snr_db: t.snr_db(),
        timestamp_ns: t.uptime_ns(),
    }
}

/// Convert internal telemetry to proto ChannelStats.
fn build_channel_stats(
    channel_id: &str,
    t: &crate::telemetry::ChannelTelemetry,
    ptt_active: bool,
    dcd_active: bool,
) -> modem_api::ChannelStats {
    let frame_counts = t
        .frame_counts
        .iter()
        .map(|(key, count)| modem_api::FrameCount {
            framing: i32::from(modem_api::Framing::from(key.framing)),
            modulation: i32::from(modem_api::Modulation::from(key.modulation)),
            decoded: count.decoded,
            failed: count.failed,
        })
        .collect();

    modem_api::ChannelStats {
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
        ptt_active,
        dcd_active,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sync::{AtomicBool, Mutex};
    use futures::FutureExt;
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    use tokio_stream::StreamExt;

    /// Build a minimal ModemService with one channel for testing.
    fn test_service() -> (ModemService, broadcast::Sender<modem_api::DcdEvent>, Arc<AtomicBool>) {
        service_with(vec![], std::sync::mpsc::channel().0)
    }

    /// Build a ModemService whose one channel has `framings` and sends
    /// transmit requests to `tx_sender`.
    pub(crate) fn service_with(
        framings: Vec<config::Framing>,
        tx_sender: std::sync::mpsc::Sender<TxRequest>,
    ) -> (ModemService, broadcast::Sender<modem_api::DcdEvent>, Arc<AtomicBool>) {
        let (frame_tx, _) = broadcast::channel(16);
        let (dcd_tx, _) = broadcast::channel::<modem_api::DcdEvent>(64);
        let dcd_active = Arc::new(AtomicBool::new(false));

        let mut channels: crate::ChannelMap = HashMap::new();
        channels.insert(
            "test-ch".into(),
            crate::ChannelHandle {
                config: config::ChannelConfig {
                    id: "test-ch".into(),
                    device: "null".into(),
                    sample_rate: 48000,
                    modulations: vec![],
                    framings,
                    ptt: config::PttConfig::NoOp,
                    dcd_hold: None,
                    tx_delay: None,
                    tx_tail: None,
                    il2p_fec_level_bit: config::FecLevelBit::Clear,
                    access: crate::channel_access::Access::default(),
                },
                telemetry: Arc::new(Mutex::new(crate::telemetry::ChannelTelemetry::new())),
                ptt_active: Arc::new(AtomicBool::new(false)),
                dcd_active: dcd_active.clone(),
                dcd_tx: dcd_tx.clone(),
                tx_sender,
            },
        );

        let svc = ModemService::new(frame_tx, Arc::new(channels));
        (svc, dcd_tx, dcd_active)
    }

    #[tokio::test]
    async fn list_channels_names_il2p_with_the_crc_il2pc() {
        let framings = vec![config::Framing::Il2p(config::TrailingCrc::Present)];
        let (svc, _, _) = service_with(framings, std::sync::mpsc::channel().0);
        let channels = svc
            .list_channels(Request::new(modem_api::ListChannelsRequest {}))
            .await
            .unwrap()
            .into_inner()
            .channels;
        assert_eq!(channels[0].framing, vec![modem_api::Framing::Il2pc as i32]);
    }

    #[tokio::test]
    async fn transmit_sends_il2pc_as_il2p_with_the_crc() {
        let (tx_sender, requests) = std::sync::mpsc::channel::<TxRequest>();
        let (svc, _, _) = service_with(vec![], tx_sender);
        let request = modem_api::TransmitRequest {
            framing: modem_api::Framing::Il2pc as i32,
            ..on("test-ch", b"\x82\xa0\xa4\xa6\x40\x40\x60\x9c\x60\x86\x82\x98\x98\x61\x03\xf0")
        };
        let mut answers = svc.answers(tokio_stream::iter([Ok(request)]));
        assert!(answers.next().now_or_never().is_none());
        let TxRequest { framing, reply, .. } = requests.try_recv().unwrap();
        assert_eq!(framing, config::Framing::Il2p(config::TrailingCrc::Present));
        reply.send(TxResult::Accepted).unwrap();
        assert_eq!(answers.next().await.unwrap().unwrap(), accepted());
    }

    #[tokio::test]
    async fn a_request_that_skips_persistence_is_queued_so_and_no_other_is() {
        let (tx_sender, requests) = std::sync::mpsc::channel::<TxRequest>();
        let (svc, _, _) = service_with(vec![], tx_sender);
        let marked =
            modem_api::TransmitRequest { skip_persistence: true, ..on("test-ch", b"marked") };
        let mut answers =
            svc.answers(tokio_stream::iter([Ok(marked), Ok(on("test-ch", b"unmarked"))]));
        assert!(answers.next().now_or_never().is_none());
        let queued: Vec<_> = requests
            .try_iter()
            .map(|request| (request.payload, request.skip_persistence))
            .collect();
        let payload = bytes::Bytes::from_static;
        assert_eq!(queued, [(payload(b"marked"), true), (payload(b"unmarked"), false)]);
    }

    pub(crate) fn on(channel: &str, payload: &'static [u8]) -> modem_api::TransmitRequest {
        modem_api::TransmitRequest {
            channel: channel.into(),
            modulation: modem_api::Modulation::Afsk1200 as i32,
            framing: modem_api::Framing::Hdlc as i32,
            payload: bytes::Bytes::from_static(payload),
            skip_persistence: false,
            longest_wait_ns: None,
        }
    }

    pub(crate) fn accepted() -> modem_api::TransmitResponse {
        modem_api::TransmitResponse { accepted: true, ..Default::default() }
    }

    fn refused(error: &str) -> modem_api::TransmitResponse {
        modem_api::TransmitResponse { error: error.into(), ..Default::default() }
    }

    #[test]
    fn a_frames_deadline_is_its_longest_wait_from_when_the_request_is_taken() {
        let (tx_sender, requests) = std::sync::mpsc::channel::<TxRequest>();
        let (svc, _, _) = service_with(vec![], tx_sender);
        let taken_at = Instant::now();
        let waits_45_s = modem_api::TransmitRequest {
            longest_wait_ns: Some(45_000_000_000),
            ..on("test-ch", b"")
        };
        for request in [waits_45_s, on("test-ch", b"")] {
            queue(&svc.channels, request, taken_at).unwrap();
        }
        let deadlines: Vec<_> = requests.try_iter().map(|request| request.deadline).collect();
        assert_eq!(deadlines, [Some(taken_at + Duration::from_secs(45)), None]);
    }

    #[tokio::test]
    async fn a_frame_dropped_at_its_deadline_is_answered_too_late() {
        let (tx_sender, requests) = std::sync::mpsc::channel::<TxRequest>();
        let (svc, _, _) = service_with(vec![], tx_sender);
        let mut answers = svc.answers(tokio_stream::iter([Ok(on("test-ch", b"late"))]));
        assert!(answers.next().now_or_never().is_none());
        requests.try_recv().unwrap().reply.send(TxResult::TooLate).unwrap();
        let too_late = modem_api::TransmitResponse {
            accepted: false,
            error: "the channel was not clear before the frame's deadline".into(),
            no_route: false,
            too_late: true,
        };
        assert_eq!(answers.next().await.unwrap().unwrap(), too_late);
    }

    #[tokio::test]
    async fn the_frames_of_a_stream_are_queued_at_once_and_answered_in_the_order_they_came() {
        let (tx_sender, requests) = std::sync::mpsc::channel::<TxRequest>();
        let (svc, _, _) = service_with(vec![], tx_sender);
        let frames = [Ok(on("test-ch", b"first")), Ok(on("test-ch", b"second"))];
        let mut answers = svc.answers(tokio_stream::iter(frames));
        assert!(answers.next().now_or_never().is_none());
        let first = requests.try_recv().unwrap();
        let second = requests.try_recv().unwrap();
        assert_eq!((&first.payload[..], &second.payload[..]), (&b"first"[..], &b"second"[..]));

        second.reply.send(TxResult::Error("PTT key: the relay is jammed".into())).unwrap();
        assert!(answers.next().now_or_never().is_none());
        first.reply.send(TxResult::Accepted).unwrap();
        let answers: Vec<_> = answers.map(Result::unwrap).collect().await;
        assert_eq!(answers, [accepted(), refused("PTT key: the relay is jammed")]);
    }

    #[tokio::test]
    async fn a_refused_frame_is_answered_in_its_place_and_does_not_end_the_stream() {
        let (tx_sender, requests) = std::sync::mpsc::channel::<TxRequest>();
        let (svc, _, _) = service_with(vec![], tx_sender);
        let unframed = modem_api::TransmitRequest { framing: 99, ..on("test-ch", b"unframed") };
        let unmodulated =
            modem_api::TransmitRequest { modulation: 99, ..on("test-ch", b"unmodulated") };
        let frames = [on("bogus", b"lost"), unframed, unmodulated, on("test-ch", b"sent")];
        let mut answers = svc.answers(tokio_stream::iter(frames.map(Ok)));
        for refusal in ["unknown channel: 'bogus'", "unknown framing", "unknown modulation"] {
            assert_eq!(answers.next().await.unwrap().unwrap(), refused(refusal));
        }
        let sent = requests.try_recv().unwrap();
        assert_eq!(&sent.payload[..], b"sent");
        sent.reply.send(TxResult::Accepted).unwrap();
        assert_eq!(answers.next().await.unwrap().unwrap(), accepted());
        assert!(answers.next().await.is_none());
    }

    #[tokio::test]
    async fn get_dcd_returns_current_state() {
        let (svc, _dcd_tx, dcd_active) = test_service();

        // Initially false.
        let resp = svc
            .get_dcd(Request::new(modem_api::DcdRequest { channel: "test-ch".into() }))
            .await
            .unwrap()
            .into_inner();
        assert!(!resp.carrier_detected);

        // Set active.
        dcd_active.store(true, Ordering::Relaxed);
        let resp = svc
            .get_dcd(Request::new(modem_api::DcdRequest { channel: "test-ch".into() }))
            .await
            .unwrap()
            .into_inner();
        assert!(resp.carrier_detected);
    }

    #[tokio::test]
    async fn get_dcd_unknown_channel() {
        let (svc, _, _) = test_service();
        let result =
            svc.get_dcd(Request::new(modem_api::DcdRequest { channel: "bogus".into() })).await;
        assert_eq!(result.unwrap_err().code(), tonic::Code::NotFound);
    }

    #[tokio::test]
    async fn watch_dcd_initial_state() {
        let (svc, _dcd_tx, _dcd_active) = test_service();

        let resp = svc
            .watch_dcd(Request::new(modem_api::DcdRequest { channel: "test-ch".into() }))
            .await
            .unwrap();
        let mut stream = resp.into_inner();

        // First message is initial state.
        let first = stream.next().await.unwrap().unwrap();
        assert_eq!(first.channel, "test-ch");
        assert!(!first.carrier_detected);
    }

    #[tokio::test]
    async fn watch_dcd_receives_edges() {
        let (svc, dcd_tx, _dcd_active) = test_service();

        let resp = svc
            .watch_dcd(Request::new(modem_api::DcdRequest { channel: "test-ch".into() }))
            .await
            .unwrap();
        let mut stream = resp.into_inner();

        // Consume initial state.
        let _ = stream.next().await.unwrap().unwrap();

        // Send an edge.
        let _ = dcd_tx.send(modem_api::DcdEvent {
            channel: "test-ch".into(),
            carrier_detected: true,
            signal_rms: 0.5,
            noise_rms: 0.01,
            snr_db: 34.0,
            timestamp_ns: 12345,
        });

        let event = stream.next().await.unwrap().unwrap();
        assert!(event.carrier_detected);
        assert_eq!(event.timestamp_ns, 12345);
    }

    #[test]
    fn watch_dcd_reports_an_edge_that_comes_while_the_stream_is_set_up() {
        let (svc, dcd_tx, dcd_active) = test_service();
        let telemetry = svc.channels["test-ch"].telemetry.clone();
        let held = telemetry.lock().unwrap();
        let client = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
                let request = Request::new(modem_api::DcdRequest { channel: "test-ch".into() });
                let mut stream = svc.watch_dcd(request).await.unwrap().into_inner();
                let first = stream.next().await.unwrap().unwrap().carrier_detected;
                let second = stream.next().await.unwrap().unwrap().carrier_detected;
                [first, second]
            })
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while dcd_tx.receiver_count() == 0 {
            assert!(std::time::Instant::now() < deadline, "no subscription before the snapshot");
            std::thread::yield_now();
        }
        dcd_active.store(true, Ordering::Relaxed);
        dcd_tx
            .send(modem_api::DcdEvent {
                channel: "test-ch".into(),
                carrier_detected: true,
                signal_rms: 0.5,
                noise_rms: 0.01,
                snr_db: 34.0,
                timestamp_ns: 12345,
            })
            .unwrap();
        drop(held);

        assert_eq!(client.join().unwrap(), [true, true]);
    }

    #[tokio::test]
    async fn watch_dcd_unknown_channel() {
        let (svc, _, _) = test_service();
        let result =
            svc.watch_dcd(Request::new(modem_api::DcdRequest { channel: "bogus".into() })).await;
        match result {
            Err(status) => assert_eq!(status.code(), tonic::Code::NotFound),
            Ok(_) => panic!("expected NOT_FOUND error"),
        }
    }

    #[tokio::test]
    async fn channel_stats_includes_dcd_active() {
        let (svc, _, dcd_active) = test_service();
        dcd_active.store(true, Ordering::Relaxed);

        let resp = svc
            .get_channel_stats(Request::new(modem_api::ChannelStatsRequest {
                channel: "test-ch".into(),
            }))
            .await
            .unwrap()
            .into_inner();

        assert_eq!(resp.channels.len(), 1);
        assert!(resp.channels[0].dcd_active);
    }
}
