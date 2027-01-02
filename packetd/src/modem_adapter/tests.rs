// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;

use super::*;
use crate::neighbor::tests::logged;
use crate::port::WentOut;

#[test]
fn a_modem_came_back_only_after_it_was_seen_down() {
    let mut seen_down = false;
    assert!(!came_back(&mut seen_down, true));
    assert!(!came_back(&mut seen_down, true));
    assert!(!came_back(&mut seen_down, false));
    assert!(seen_down);
    assert!(!came_back(&mut seen_down, false));
    assert!(came_back(&mut seen_down, true));
    assert!(!seen_down);
    assert!(!came_back(&mut seen_down, true));
}

#[test]
fn demux_dispatches_to_correct_port() {
    let (tx_a, rx_a) = crossbeam_channel::bounded(4);
    let (tx_b, rx_b) = crossbeam_channel::bounded(4);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx_a);
    senders.insert(crate::config::ChannelName::from("70cm"), tx_b);

    let frame_a = modem_api::Frame { channel: "2m".into(), ..Default::default() };
    let frame_b = modem_api::Frame { channel: "70cm".into(), ..Default::default() };
    let frame_unknown = modem_api::Frame { channel: "unknown".into(), ..Default::default() };

    demux_frame(&senders, frame_a);
    demux_frame(&senders, frame_b);
    demux_frame(&senders, frame_unknown); // should be dropped, not panic

    assert_eq!(rx_a.try_recv().unwrap().channel, "2m");
    assert_eq!(rx_b.try_recv().unwrap().channel, "70cm");
    assert!(rx_a.try_recv().is_err()); // no more
    assert!(rx_b.try_recv().is_err()); // no more
}

#[test]
fn demux_drops_frame_when_channel_full() {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx);

    // Fill the channel.
    let frame1 = modem_api::Frame { channel: "2m".into(), ..Default::default() };
    demux_frame(&senders, frame1);

    // This should be dropped (channel full), not panic.
    let frame2 = modem_api::Frame {
        channel: "2m".into(),
        payload: Bytes::from_static(&[0xff]),
        ..Default::default()
    };
    demux_frame(&senders, frame2);

    // Only the first frame should be present.
    assert_eq!(rx.try_recv().unwrap().payload, Vec::<u8>::new());
    assert!(rx.try_recv().is_err());
}

#[test]
fn demux_drops_frame_when_receiver_disconnected() {
    let (tx, rx) = crossbeam_channel::bounded(4);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx);

    // Drop the receiver to simulate disconnect.
    drop(rx);

    // Should not panic.
    let frame = modem_api::Frame { channel: "2m".into(), ..Default::default() };
    demux_frame(&senders, frame);
}

// --- Oversized frame guard ---

#[test]
fn demux_drops_oversized_frame() {
    let (tx, rx) = crossbeam_channel::bounded(4);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx);

    let frame = modem_api::Frame {
        channel: "2m".into(),
        payload: Bytes::from(vec![0u8; super::MAX_RAW_FRAME_SIZE + 1]),
        ..Default::default()
    };
    demux_frame(&senders, frame);

    assert!(rx.try_recv().is_err(), "oversized frame should be dropped");
}

#[test]
fn demux_accepts_max_size_frame() {
    let (tx, rx) = crossbeam_channel::bounded(4);
    let mut senders = HashMap::new();
    senders.insert(crate::config::ChannelName::from("2m"), tx);

    let frame = modem_api::Frame {
        channel: "2m".into(),
        payload: Bytes::from(vec![0u8; super::MAX_RAW_FRAME_SIZE]),
        ..Default::default()
    };
    demux_frame(&senders, frame);

    assert!(rx.try_recv().is_ok(), "frame at max size should be accepted");
}

// --- Backoff ---

#[test]
fn a_retry_waits_from_a_tenth_of_a_second_to_twice_the_cap_and_starts_over_on_reset() {
    let max = Duration::from_secs(5);
    let mut b = retrying(max);
    let first = b.wait();
    assert!(
        (Duration::from_millis(100)..Duration::from_millis(200)).contains(&first),
        "a tenth of a second and up to as much again: {first:?}"
    );
    for _ in 0..20 {
        assert!(b.wait() < max * 2, "never twice the cap");
    }
    assert!(b.wait() >= max, "at the cap, and up to as much again");
    b.reset();
    assert!(b.wait() < Duration::from_millis(200), "starts over");
}

// --- TransmitRequest ---

#[test]
fn transmit_request_fields() {
    let req = TransmitRequest {
        modulation: modem_api::Modulation::Afsk1200,
        framing: modem_api::Framing::Fx25,
        payload: bytes::Bytes::from_static(&[0xDE, 0xAD]),
        skip_persistence: false,
        link: None,
        waits: Waits::AsLongAsItTakes,
    };
    assert_eq!(req.modulation, modem_api::Modulation::Afsk1200);
    assert_eq!(req.framing, modem_api::Framing::Fx25);
    assert_eq!(&req.payload[..], &[0xDE, 0xAD]);
}

const TWO_MODEMS: &str = r#"
node {
}
control {
address unix "/run/packetd-control/control.sock"
}
clients {
address tcp "127.0.0.1" 50052
}
modem "tw" {
address url "http://127.0.0.1:50051"
}
modem "udp" {
address url "http://[::1]:50061"
}
port "vhf" {
modem "tw"
channel "2m"
modulation "AFSK1200"
framing "HDLC"
}
port "uhf" {
modem "tw"
channel "70cm"
modulation "G3RUH9600"
framing "HDLC"
}
port "axip" {
modem "udp"
channel "vk2rza"
modulation "AFSK1200"
framing "HDLC"
}
"#;

#[test]
fn a_modem_spec_groups_the_ports_on_each_modem() {
    let config = crate::config::Config::parse(TWO_MODEMS).unwrap();
    let ports = |spec: &ModemSpec| {
        spec.ports.iter().map(|p| (p.name.to_string(), p.channel.to_string())).collect::<Vec<_>>()
    };
    let specs = specs(&config);
    assert_eq!(
        specs.iter().map(|m| (&*m.name, m.address.to_string(), ports(m))).collect::<Vec<_>>(),
        [
            (
                "tw",
                "http://127.0.0.1:50051".to_owned(),
                vec![("uhf".to_owned(), "70cm".to_owned()), ("vhf".to_owned(), "2m".to_owned())]
            ),
            (
                "udp",
                "http://[::1]:50061".to_owned(),
                vec![("axip".to_owned(), "vk2rza".to_owned())]
            ),
        ]
    );
}

#[test]
fn port_spec_fields() {
    let spec = PortSpec { name: crate::port::name("vhf"), channel: "2m".into() };
    assert_eq!(spec.name, "vhf");
    assert_eq!(spec.channel, "2m");
}

type CarrierReport = Option<Result<bool, tonic::Status>>;

struct Transmission {
    frames: tonic::Streaming<modem_api::TransmitRequest>,
    results: Results,
}

type Results =
    tokio::sync::mpsc::UnboundedSender<Result<modem_api::TransmitResponse, tonic::Status>>;

struct Listing {
    channels: tokio::sync::watch::Receiver<Vec<modem_api::ChannelInfo>>,
    carrier: tokio::sync::watch::Receiver<CarrierReport>,
    transmissions: tokio::sync::mpsc::UnboundedSender<Transmission>,
    statistics: Statistics,
}

pub(crate) enum Statistics {
    Unimplemented,
    Occupancy(f64),
    Unanswered(tokio::sync::mpsc::UnboundedSender<()>),
}

type Streaming<T> =
    std::pin::Pin<Box<dyn tokio_stream::Stream<Item = Result<T, tonic::Status>> + Send>>;

#[tonic::async_trait]
impl modem_api::modem_server::Modem for Listing {
    type ReceiveFramesStream = Streaming<modem_api::Frame>;
    type WatchDcdStream = Streaming<modem_api::DcdEvent>;
    type TransmitStream = Streaming<modem_api::TransmitResponse>;

    async fn receive_frames(
        &self,
        _: tonic::Request<modem_api::ReceiveRequest>,
    ) -> Result<tonic::Response<Self::ReceiveFramesStream>, tonic::Status> {
        let mut listing = self.channels.clone();
        listing.mark_unchanged();
        Ok(tonic::Response::new(until_changed(listing)))
    }

    async fn watch_dcd(
        &self,
        request: tonic::Request<modem_api::DcdRequest>,
    ) -> Result<tonic::Response<Self::WatchDcdStream>, tonic::Status> {
        use tokio_stream::StreamExt;
        let channel = request.into_inner().channel;
        let reports = tokio_stream::wrappers::WatchStream::new(self.carrier.clone());
        let events = reports.map_while(move |report| {
            let event = |up| packetd::modems::carrier_event(&channel, up);
            report.map(|carrier| carrier.map(event))
        });
        Ok(tonic::Response::new(Box::pin(events)))
    }

    async fn list_channels(
        &self,
        _: tonic::Request<modem_api::ListChannelsRequest>,
    ) -> Result<tonic::Response<modem_api::ListChannelsResponse>, tonic::Status> {
        let channels = self.channels.borrow().clone();
        Ok(tonic::Response::new(modem_api::ListChannelsResponse { channels }))
    }

    async fn get_dcd(
        &self,
        _: tonic::Request<modem_api::DcdRequest>,
    ) -> Result<tonic::Response<modem_api::DcdEvent>, tonic::Status> {
        Err(tonic::Status::unimplemented("not asked for"))
    }

    async fn transmit(
        &self,
        request: tonic::Request<tonic::Streaming<modem_api::TransmitRequest>>,
    ) -> Result<tonic::Response<Self::TransmitStream>, tonic::Status> {
        let (results, answers) = tokio::sync::mpsc::unbounded_channel();
        self.transmissions
            .send(Transmission { frames: request.into_inner(), results })
            .map_err(|_| tonic::Status::unavailable("the test takes no more streams"))?;
        let answers = tokio_stream::wrappers::UnboundedReceiverStream::new(answers);
        Ok(tonic::Response::new(Box::pin(answers)))
    }

    async fn get_channel_stats(
        &self,
        request: tonic::Request<modem_api::ChannelStatsRequest>,
    ) -> Result<tonic::Response<modem_api::ChannelStatsResponse>, tonic::Status> {
        let occupancy = match &self.statistics {
            Statistics::Unimplemented => return packetd::modems::no_statistics(),
            Statistics::Occupancy(occupancy) => *occupancy,
            Statistics::Unanswered(asked) => {
                let _ = asked.send(());
                std::future::pending().await
            }
        };
        let of = |channel: String, occupancy| modem_api::ChannelStats {
            channel,
            occupancy,
            ..Default::default()
        };
        let asked_for = request.into_inner().channel;
        let channels = vec![of("70cm".to_owned(), 0.75), of(asked_for, occupancy)];
        Ok(tonic::Response::new(modem_api::ChannelStatsResponse { channels }))
    }
}

fn until_changed(
    mut listing: tokio::sync::watch::Receiver<Vec<modem_api::ChannelInfo>>,
) -> Streaming<modem_api::Frame> {
    use futures_util::StreamExt;
    let changed = futures_util::stream::once(async move {
        let _ = listing.changed().await;
        None::<Result<modem_api::Frame, tonic::Status>>
    });
    Box::pin(changed.filter_map(|end| async move { end }))
}

async fn connected_to(listing: Listing) -> ModemHandle {
    connected_at(serving(listing).await)
}

async fn serving(listing: Listing) -> std::net::SocketAddr {
    let bound = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = bound.local_addr().unwrap();
    let modem = modem_api::modem_server::ModemServer::new(listing);
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(bound);
    tokio::spawn(
        tonic::transport::Server::builder().add_service(modem).serve_with_incoming(incoming),
    );
    address
}

fn connected_at(address: impl Into<urf::dial::Address>) -> ModemHandle {
    let spec = ModemSpec {
        name: "tw".into(),
        address: address.into(),
        ports: vec![PortSpec { name: crate::port::name("vhf"), channel: "2m".into() }],
    };
    start(&tokio::runtime::Handle::current(), &[spec])
}

pub(crate) async fn channels_of_a_modem_with(statistics: Statistics) -> Channels {
    let listing = Listing {
        channels: tokio::sync::watch::channel(vec![]).1,
        carrier: tokio::sync::watch::channel(Some(Ok(false))).1,
        transmissions: tokio::sync::mpsc::unbounded_channel().0,
        statistics,
    };
    connected_to(listing).await.channels
}

#[tokio::test]
async fn each_time_a_modem_connects_it_is_asked_what_its_channels_can_do() {
    let channel = |name: &str, framing: modem_api::Framing| modem_api::ChannelInfo {
        channel: name.into(),
        modulations: vec![modem_api::Modulation::Afsk1200.into()],
        framing: vec![framing.into()],
        ..Default::default()
    };
    let first =
        vec![channel("other", modem_api::Framing::Hdlc), channel("2m", modem_api::Framing::Il2p)];
    let (list, listing) = tokio::sync::watch::channel(first);
    let (_carrier, reports) = tokio::sync::watch::channel(Some(Ok(false)));
    let (transmissions, _) = tokio::sync::mpsc::unbounded_channel();
    let handle = connected_to(Listing {
        channels: listing,
        carrier: reports,
        transmissions,
        statistics: Statistics::Unimplemented,
    })
    .await;
    let vhf = &handle.ports[&crate::port::name("vhf")];
    let told = async || {
        let asked = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(modes) = vhf.modes_rx.try_recv() {
                    return modes;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let modes = asked.await.expect("the modem was asked");
        modes.iter().map(ToString::to_string).collect::<Vec<_>>()
    };
    assert_eq!(told().await, ["AFSK1200 IL2P"]);
    list.send(vec![channel("2m", modem_api::Framing::Fx25)]).unwrap();
    assert_eq!(told().await, ["AFSK1200 FX25"]);
}

#[tokio::test]
async fn a_ports_modem_is_up_while_the_modem_serves_it_frames() {
    let (list, listing) = tokio::sync::watch::channel(vec![]);
    let (_carrier, reports) = tokio::sync::watch::channel(Some(Ok(false)));
    let (transmissions, _) = tokio::sync::mpsc::unbounded_channel();
    let modem = Listing {
        channels: listing,
        carrier: reports,
        transmissions,
        statistics: Statistics::Unimplemented,
    };
    let mut handle = connected_to(modem).await;
    let vhf = handle.ports.get_mut(&crate::port::name("vhf")).unwrap();
    assert!(!*vhf.modem_up.borrow(), "it has not been reached yet");
    let mut changed_to = async |up: bool| {
        let changed = vhf.modem_up.wait_for(|now| *now == up);
        tokio::time::timeout(PATIENCE, changed).await.expect("the port is told").unwrap();
    };
    changed_to(true).await;
    list.send(vec![]).unwrap();
    changed_to(false).await;
    changed_to(true).await;
}

async fn hears_carrier(port: &PortHandle, detected: bool) {
    let heard = tokio::time::timeout(Duration::from_secs(10), async {
        while port.channel_rx.try_recv() != Ok(Report::Carrier(detected)) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    heard.await.unwrap_or_else(|_| panic!("the port was not told detected = {detected}"));
}

async fn carrier_is_clear_until_the_modem_is_back(gone: CarrierReport) {
    let (_list, channels) = tokio::sync::watch::channel(vec![]);
    let (carrier, reports) = tokio::sync::watch::channel(Some(Ok(true)));
    let (transmissions, _) = tokio::sync::mpsc::unbounded_channel();
    let handle = connected_to(Listing {
        channels,
        carrier: reports,
        transmissions,
        statistics: Statistics::Unimplemented,
    })
    .await;
    let vhf = &handle.ports[&crate::port::name("vhf")];
    hears_carrier(vhf, true).await;
    carrier.send(gone).unwrap();
    hears_carrier(vhf, false).await;
    carrier.send(Some(Ok(true))).unwrap();
    hears_carrier(vhf, true).await;
}

#[tokio::test]
async fn a_busy_channel_is_clear_once_the_carrier_stream_ends_and_busy_again_when_it_is_back() {
    carrier_is_clear_until_the_modem_is_back(None).await;
}

#[tokio::test]
async fn a_busy_channel_is_clear_once_the_carrier_stream_fails_and_busy_again_when_it_is_back() {
    let failed = tonic::Status::unavailable("the sound card is gone");
    carrier_is_clear_until_the_modem_is_back(Some(Err(failed))).await;
}

fn warnings_while(running: impl Future<Output = ()>) -> Vec<String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let log = logged(|| runtime.block_on(running));
    log.lines().filter(|line| !line.starts_with(" INFO ")).map(str::to_owned).collect()
}

fn waits_after(line: &str, warnings: &[String]) -> Vec<u64> {
    let waits = warnings.iter().filter_map(|warning| warning.strip_prefix(line));
    waits.map(|wait| wait.strip_prefix(" delay_ms=").unwrap().parse().unwrap()).collect()
}

async fn no_modem_for(time: Duration, transmitted: Option<TransmitRequest>) {
    let dir = tempfile::tempdir().unwrap();
    let socket = urf::dial::SocketPath::new(dir.path().join("modem.sock")).unwrap();
    tokio::time::pause();
    let handle = connected_at(socket);
    if let Some(request) = transmitted {
        handle.ports[&crate::port::name("vhf")].tx.try_send(request).unwrap();
    }
    tokio::time::sleep(time).await;
}

#[test]
fn each_attempt_that_finds_no_modem_is_one_warning_with_the_wait_before_the_next() {
    let warnings = warnings_while(no_modem_for(Duration::from_millis(650), None));
    let receive = " WARN no receive stream; trying again name=\"tw\" why=failed to open: \
                   The service is currently unavailable: No such file or directory (os error 2)";
    let dcd = " WARN no DCD watch stream; trying again name=\"2m\" why=failed to open: \
               The service is currently unavailable: No such file or directory (os error 2)";
    assert_eq!(warnings.len(), 6, "three attempts at each stream: {warnings:#?}");
    for stream in [receive, dcd] {
        let waits = waits_after(stream, &warnings);
        assert!(
            matches!(waits[..], [100..200, 200..400, 400..800]),
            "a tenth of a second, doubling, and up to as much again: {waits:?} in {warnings:#?}"
        );
    }
}

#[test]
fn a_stream_the_modem_ends_is_one_warning_with_the_wait_before_the_next_attempt() {
    let warnings = warnings_while(carrier_is_clear_until_the_modem_is_back(None));
    let line = " WARN no DCD watch stream; trying again name=\"2m\" why=ended by the modem";
    assert!(matches!(waits_after(line, &warnings)[..], [100..200]), "{warnings:#?}");
    assert_eq!(warnings.len(), 1, "{warnings:#?}");
}

#[test]
fn a_stream_that_fails_is_one_warning_with_the_wait_before_the_next_attempt() {
    let failed = tonic::Status::unavailable("the sound card is gone");
    let warnings = warnings_while(carrier_is_clear_until_the_modem_is_back(Some(Err(failed))));
    let line = " WARN no DCD watch stream; trying again name=\"2m\" why=failed: \
                The service is currently unavailable: the sound card is gone";
    assert!(matches!(waits_after(line, &warnings)[..], [100..200]), "{warnings:#?}");
    assert_eq!(warnings.len(), 1, "{warnings:#?}");
}

#[test]
fn a_frame_with_no_modem_to_send_it_is_a_warning_for_each_attempt_and_the_last_says_it_is_dropped()
{
    let request = TransmitRequest {
        modulation: modem_api::Modulation::Afsk1200,
        framing: modem_api::Framing::Fx25,
        payload: Bytes::from_static(b"for nobody"),
        skip_persistence: false,
        link: None,
        waits: Waits::AsLongAsItTakes,
    };
    let warnings = warnings_while(no_modem_for(Duration::from_secs(4), Some(request)));
    let transmit: Vec<_> =
        warnings.into_iter().filter(|warning| warning.contains(" transmit stream")).collect();
    let why = "channel=2m why=failed to open: \
               The service is currently unavailable: No such file or directory (os error 2)";
    let retried = format!(" WARN no transmit stream; trying again {why}");
    let waits = waits_after(&retried, &transmit);
    assert!(
        matches!(waits[..], [100..200, 200..400, 400..800, 800..1600]),
        "{waits:?} in {transmit:#?}"
    );
    assert_eq!(
        transmit[4..],
        [format!(" WARN no transmit stream; frame dropped {why} attempts=5")]
    );
}

#[test]
fn a_transmit_stream_that_fails_is_one_warning_with_the_frames_the_modem_did_not_answer() {
    let warnings = warnings_while(async {
        let mut transmitting = Transmitting::start().await;
        transmitting.transmit(b"unanswered");
        let mut modem = transmitting.opened().await;
        modem.frame().await;
        assert!(transmitting.sending().await);
        let failed = tonic::Status::unavailable("the sound card is gone");
        modem.results.send(Err(failed)).unwrap();
        assert!(!transmitting.sending().await);
    });
    assert_eq!(
        warnings,
        [" WARN the transmit stream is gone channel=2m why=failed: \
          The service is currently unavailable: the sound card is gone unanswered=1"]
    );
}

const PATIENCE: Duration = Duration::from_secs(10);

struct Transmitting {
    port: tokio::sync::mpsc::Sender<TransmitRequest>,
    reports: crossbeam_channel::Receiver<Report>,
    transmissions: tokio::sync::mpsc::UnboundedReceiver<Transmission>,
    _list: tokio::sync::watch::Sender<Vec<modem_api::ChannelInfo>>,
    carrier: tokio::sync::watch::Sender<CarrierReport>,
}

async fn relayed_until(
    stopped: tokio_util::sync::CancellationToken,
    modem: std::net::SocketAddr,
) -> std::net::SocketAddr {
    let bound = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = bound.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut near, _)) = bound.accept().await {
            let mut far = tokio::net::TcpStream::connect(modem).await.unwrap();
            let stopped = stopped.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    () = stopped.cancelled() => std::future::pending().await,
                    _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
                }
            });
        }
    });
    address
}

impl Transmitting {
    async fn start() -> Self {
        Self::until(tokio_util::sync::CancellationToken::new()).await
    }

    async fn until(modem_stops: tokio_util::sync::CancellationToken) -> Self {
        let (list, channels) = tokio::sync::watch::channel(vec![]);
        let (carrier, reports) = tokio::sync::watch::channel(Some(Ok(false)));
        let (opened, transmissions) = tokio::sync::mpsc::unbounded_channel();
        let modem = serving(Listing {
            channels,
            carrier: reports,
            transmissions: opened,
            statistics: Statistics::Unimplemented,
        })
        .await;
        let mut handle = connected_at(relayed_until(modem_stops, modem).await);
        let vhf = handle.ports.remove(&crate::port::name("vhf")).unwrap();
        Self { port: vhf.tx, reports: vhf.channel_rx, transmissions, _list: list, carrier }
    }

    fn transmit(&self, payload: &'static [u8]) {
        self.transmit_for(None, payload);
    }

    fn transmit_for(&self, link: Option<Sender<NoRoute>>, payload: &'static [u8]) {
        self.port.try_send(TransmitRequest { link, ..in_fx25(payload) }).unwrap();
    }

    async fn sending(&self) -> bool {
        let heard = tokio::time::timeout(PATIENCE, async {
            loop {
                if let Ok(Report::Sending(sending)) = self.reports.try_recv() {
                    return sending;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        heard.await.expect("the port is told whether its frames are unanswered")
    }

    async fn says(&self, mut awaited: Vec<Report>, within: Duration) {
        let heard = tokio::time::timeout(within, async {
            while !awaited.is_empty() {
                match self.reports.try_recv() {
                    Ok(said) => awaited.retain(|report| *report != said),
                    Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        });
        let heard = heard.await;
        assert!(heard.is_ok(), "the port is not told {awaited:?} within {within:?}");
    }

    fn says_nothing_more_of_sending(&self) -> bool {
        !self.reports.try_iter().any(|report| matches!(report, Report::Sending(_)))
    }

    async fn opened(&mut self) -> Transmission {
        let opened = tokio::time::timeout(PATIENCE, self.transmissions.recv()).await;
        opened.expect("packetd opens a transmit stream").unwrap()
    }
}

impl Transmission {
    async fn frame(&mut self) -> modem_api::TransmitRequest {
        let frame = tokio::time::timeout(PATIENCE, self.frames.message()).await;
        frame.expect("packetd hands over a frame").unwrap().expect("the stream goes on")
    }

    fn answer(&self, accepted: bool, error: &str) {
        let error = error.to_owned();
        let result = modem_api::TransmitResponse { accepted, error, ..Default::default() };
        self.results.send(Ok(result)).unwrap();
    }

    fn answer_no_route(&self) {
        let error = "no route names N7LEM and it has not been heard".to_owned();
        let result = modem_api::TransmitResponse { error, no_route: true, ..Default::default() };
        self.results.send(Ok(result)).unwrap();
    }

    fn answer_too_late(&self) {
        let error = "the channel was not clear before the frame's deadline".to_owned();
        let result = modem_api::TransmitResponse { error, too_late: true, ..Default::default() };
        self.results.send(Ok(result)).unwrap();
    }
}

fn in_fx25(payload: &'static [u8]) -> TransmitRequest {
    TransmitRequest {
        modulation: modem_api::Modulation::Afsk1200,
        framing: modem_api::Framing::Fx25,
        payload: Bytes::from_static(payload),
        skip_persistence: false,
        link: None,
        waits: Waits::AsLongAsItTakes,
    }
}

fn on_2m(payload: &'static [u8]) -> modem_api::TransmitRequest {
    modem_api::TransmitRequest {
        channel: "2m".into(),
        modulation: modem_api::Modulation::Afsk1200.into(),
        framing: modem_api::Framing::Fx25.into(),
        payload: Bytes::from_static(payload),
        skip_persistence: false,
        longest_wait_ns: None,
    }
}

#[tokio::test]
async fn a_frame_that_skips_persistence_is_handed_over_so_and_the_next_is_not() {
    let mut transmitting = Transmitting::start().await;
    let marked = TransmitRequest { skip_persistence: true, ..in_fx25(b"marked") };
    transmitting.port.try_send(marked).unwrap();
    transmitting.transmit(b"unmarked");
    let mut modem = transmitting.opened().await;
    let marked = modem_api::TransmitRequest { skip_persistence: true, ..on_2m(b"marked") };
    assert_eq!(modem.frame().await, marked);
    assert_eq!(modem.frame().await, on_2m(b"unmarked"));
}

#[tokio::test]
async fn the_second_frame_of_a_window_is_handed_over_before_the_first_is_answered() {
    let mut transmitting = Transmitting::start().await;
    transmitting.transmit(b"first");
    transmitting.transmit(b"second");
    let mut modem = transmitting.opened().await;
    assert_eq!(modem.frame().await, on_2m(b"first"));
    assert_eq!(modem.frame().await, on_2m(b"second"));
}

#[tokio::test]
async fn a_frame_the_modem_refuses_does_not_end_the_stream() {
    let mut transmitting = Transmitting::start().await;
    transmitting.transmit(b"refused");
    let mut modem = transmitting.opened().await;
    assert_eq!(modem.frame().await, on_2m(b"refused"));
    modem.answer(false, "the frame is too long");
    transmitting.transmit(b"next");
    assert_eq!(modem.frame().await, on_2m(b"next"));
}

#[tokio::test]
async fn the_link_whose_frame_has_no_route_is_told_so_and_no_other_link_is() {
    let mut transmitting = Transmitting::start().await;
    let links: [_; 3] = std::array::from_fn(|_| crossbeam_channel::bounded(1));
    for (link, _) in &links {
        transmitting.transmit_for(Some(link.clone()), b"a link's");
    }
    transmitting.transmit(b"no link's");
    let mut modem = transmitting.opened().await;
    for _ in 0..4 {
        modem.frame().await;
    }
    assert!(transmitting.sending().await);
    modem.answer(true, "");
    modem.answer(false, "the frame is too long");
    modem.answer_no_route();
    modem.answer_no_route();
    assert!(!transmitting.sending().await);
    assert_eq!(links.map(|(_, told)| told.try_iter().count()), [0, 0, 1]);

    transmitting.transmit(b"next");
    assert_eq!(modem.frame().await, on_2m(b"next"));
}

#[tokio::test]
async fn a_frame_waits_in_packetd_while_the_modem_has_as_many_unanswered_as_it_may() {
    let mut transmitting = Transmitting::start().await;
    transmitting.transmit(b"one of many");
    let mut modem = transmitting.opened().await;
    assert_eq!(modem.frame().await, on_2m(b"one of many"));
    for _ in 1..64 {
        transmitting.transmit(b"one of many");
        assert_eq!(modem.frame().await, on_2m(b"one of many"));
    }
    transmitting.transmit(b"one too many");
    let early = tokio::time::timeout(Duration::from_millis(100), modem.frames.message()).await;
    assert!(early.is_err(), "handed over with 64 frames unanswered: {early:?}");
    modem.answer(true, "");
    assert_eq!(modem.frame().await, on_2m(b"one too many"));
}

#[tokio::test]
async fn a_frame_unanswered_when_the_stream_ends_is_not_sent_again_and_the_next_opens_another() {
    let mut transmitting = Transmitting::start().await;
    transmitting.transmit(b"unanswered");
    let Transmission { mut frames, results } = transmitting.opened().await;
    assert_eq!(frames.message().await.unwrap(), Some(on_2m(b"unanswered")));
    drop(results);
    let closed = tokio::time::timeout(PATIENCE, frames.message()).await;
    assert!(!matches!(closed.expect("packetd lets the stream go"), Ok(Some(_))));

    transmitting.transmit(b"next");
    assert_eq!(transmitting.opened().await.frame().await, on_2m(b"next"));
}

#[tokio::test]
async fn the_frames_a_port_leaves_when_it_closes_are_handed_over_before_the_stream_ends() {
    let mut transmitting = Transmitting::start().await;
    transmitting.transmit(b"first");
    transmitting.transmit(b"last");
    let (port, _) = tokio::sync::mpsc::channel(1);
    drop(std::mem::replace(&mut transmitting.port, port));
    let mut modem = transmitting.opened().await;
    assert_eq!(modem.frame().await, on_2m(b"first"));
    assert_eq!(modem.frame().await, on_2m(b"last"));
    let end = tokio::time::timeout(PATIENCE, modem.frames.message()).await;
    assert_eq!(end.expect("the stream ends").unwrap(), None);
}

#[tokio::test]
async fn a_port_is_sending_from_its_first_frame_until_the_modem_has_answered_every_one() {
    let mut transmitting = Transmitting::start().await;
    transmitting.transmit(b"first");
    transmitting.transmit(b"second");
    let mut modem = transmitting.opened().await;
    modem.frame().await;
    modem.frame().await;
    assert!(transmitting.sending().await);
    modem.answer(true, "");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(transmitting.says_nothing_more_of_sending(), "the second frame is unanswered");
    modem.answer(false, "the frame is too long");
    assert!(!transmitting.sending().await);
}

#[tokio::test]
async fn a_port_is_not_sending_once_the_stream_with_its_frames_has_ended() {
    let mut transmitting = Transmitting::start().await;
    transmitting.transmit(b"unanswered");
    let mut modem = transmitting.opened().await;
    modem.frame().await;
    assert!(transmitting.sending().await);
    drop(modem);
    assert!(!transmitting.sending().await);
}

#[tokio::test]
async fn a_modem_that_stops_with_its_streams_open_is_not_busy_after_half_a_minute() {
    let stops = tokio_util::sync::CancellationToken::new();
    let mut transmitting = Transmitting::until(stops.clone()).await;
    transmitting.carrier.send(Some(Ok(true))).unwrap();
    transmitting.transmit(b"unanswered");
    let mut modem = transmitting.opened().await;
    modem.frame().await;
    transmitting.says(vec![Report::Carrier(true), Report::Sending(true)], PATIENCE).await;
    stops.cancel();
    tokio::time::pause();
    let within = Duration::from_secs(31);
    transmitting.says(vec![Report::Carrier(false), Report::Sending(false)], within).await;
}

#[tokio::test]
async fn a_frame_for_a_modem_that_is_not_there_does_not_make_the_port_sending() {
    let mut transmitting = Transmitting::start().await;
    transmitting.transmissions.close();
    transmitting.transmit(b"for nobody");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(transmitting.says_nothing_more_of_sending());
}

#[tokio::test]
async fn a_hello_has_gone_out_when_the_modem_accepts_it_and_not_when_it_refuses_or_drops_it() {
    let mut transmitting = Transmitting::start().await;
    let refused = WentOut::default();
    let too_late = WentOut::default();
    let accepted = WentOut::default();
    let until = Instant::now() + Duration::from_secs(60);
    for went_out in [&refused, &too_late, &accepted] {
        let waits = Waits::HelloUntil { until, went_out: went_out.clone() };
        let hello = TransmitRequest { waits, ..in_fx25(b"hello") };
        transmitting.port.try_send(hello).unwrap();
    }
    let mut modem = transmitting.opened().await;
    for _ in 0..3 {
        modem.frame().await;
    }
    assert!(!accepted.is_told());
    modem.answer(false, "no such channel");
    modem.answer_too_late();
    modem.answer(true, "");
    let told = tokio::time::timeout(PATIENCE, async {
        while !accepted.is_told() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    told.await.expect("the modem accepted the last hello");
    assert!(!refused.is_told());
    assert!(!too_late.is_told());
}

#[test]
fn a_frame_is_handed_over_with_what_is_left_of_its_wait_and_any_other_with_no_limit() {
    let now = Instant::now();
    let until = now + Duration::from_secs(45);
    let past = now.checked_sub(Duration::from_secs(1)).unwrap();
    for (waits, longest_wait_ns) in [
        (Waits::SentOnUntil(until), Some(45_000_000_000)),
        (Waits::HelloUntil { until, went_out: WentOut::default() }, Some(45_000_000_000)),
        (Waits::SentOnUntil(past), Some(0)),
        (Waits::AsLongAsItTakes, None),
    ] {
        let (request, _) = TransmitRequest { waits, ..in_fx25(b"frame") }.on_channel("2m", now);
        assert_eq!(request, modem_api::TransmitRequest { longest_wait_ns, ..on_2m(b"frame") });
    }
}

#[test]
fn a_frame_the_modem_dropped_at_its_deadline_is_counted_apart_from_one_it_refused() {
    let answer = modem_api::TransmitResponse::default();
    let accepted = modem_api::TransmitResponse { accepted: true, ..answer.clone() };
    let too_late = modem_api::TransmitResponse { too_late: true, ..answer.clone() };
    assert_eq!(dropped_for(&accepted), None);
    assert_eq!(dropped_for(&answer), Some("transmit_rejected"));
    assert_eq!(dropped_for(&too_late), Some("modem_too_late"));
}
