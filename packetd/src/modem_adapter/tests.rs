// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;

use super::*;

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
sessions {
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

struct Listing(tokio::sync::watch::Receiver<Vec<modem_api::ChannelInfo>>);

type Streaming<T> =
    std::pin::Pin<Box<dyn tokio_stream::Stream<Item = Result<T, tonic::Status>> + Send>>;

#[tonic::async_trait]
impl modem_api::modem_server::Modem for Listing {
    type ReceiveFramesStream = Streaming<modem_api::Frame>;
    type WatchDcdStream = Streaming<modem_api::DcdEvent>;

    async fn receive_frames(
        &self,
        _: tonic::Request<modem_api::ReceiveRequest>,
    ) -> Result<tonic::Response<Self::ReceiveFramesStream>, tonic::Status> {
        let mut listing = self.0.clone();
        listing.mark_unchanged();
        Ok(tonic::Response::new(until_changed(listing)))
    }

    async fn watch_dcd(
        &self,
        _: tonic::Request<modem_api::DcdRequest>,
    ) -> Result<tonic::Response<Self::WatchDcdStream>, tonic::Status> {
        Ok(tonic::Response::new(Box::pin(tokio_stream::pending())))
    }

    async fn list_channels(
        &self,
        _: tonic::Request<modem_api::ListChannelsRequest>,
    ) -> Result<tonic::Response<modem_api::ListChannelsResponse>, tonic::Status> {
        let channels = self.0.borrow().clone();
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
        _: tonic::Request<modem_api::TransmitRequest>,
    ) -> Result<tonic::Response<modem_api::TransmitResponse>, tonic::Status> {
        Err(tonic::Status::unimplemented("not asked for"))
    }

    async fn get_channel_stats(
        &self,
        _: tonic::Request<modem_api::ChannelStatsRequest>,
    ) -> Result<tonic::Response<modem_api::ChannelStatsResponse>, tonic::Status> {
        Err(tonic::Status::unimplemented("not asked for"))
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
    let bound = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = bound.local_addr().unwrap();
    let modem = modem_api::modem_server::ModemServer::new(Listing(listing));
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(bound);
    tokio::spawn(
        tonic::transport::Server::builder().add_service(modem).serve_with_incoming(incoming),
    );

    let spec = ModemSpec {
        name: "tw".into(),
        address: format!("http://{address}").parse().unwrap(),
        ports: vec![PortSpec { name: crate::port::name("vhf"), channel: "2m".into() }],
    };
    let handle = start(&tokio::runtime::Handle::current(), &[spec]);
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
