// SPDX-License-Identifier: ISC

use protocol::paclen::Tally;
use urf::arngll;
use urf::packet::calls::Offered;
use urf::packet::link::{Loss, Occupancy, Offers, Port};
use urf::station::wire::{BroughtUp, Info, ports};

use super::super::info::largest_ax25;
use super::*;
use crate::modem_adapter::tests::{Statistics, channels_of_a_modem_with};

impl Station {
    async fn info(&self, client: &Client) -> Info {
        let reply = self.service.info(from(client, v1::InfoRequest {})).await;
        reply.unwrap().into_inner().try_into().unwrap()
    }
}

#[tokio::test]
async fn info_gives_what_each_protocol_offers_and_the_figures_of_a_stream() {
    use ax25::wire::OptionName as A;
    use netrom::wire::OptionName as N;
    use rose::wire::OptionName as R;
    let station = station_with_flexnet_and(true, true);
    let request = Request::new(v1::RegisterRequest {});
    let mut registration = station.service.register(request).await.unwrap().into_inner();
    let registered = Registered::try_from(registration.next().await.unwrap().unwrap()).unwrap();
    let expected = Info {
        instance: registered.instance,
        software: format!("packetd {}", env!("CARGO_PKG_VERSION")),
        ax25: Some(Offered {
            largest_packet: 32_639,
            live_options: vec![A::Paclen, A::Window, A::N2, A::T1, A::T2, A::T3, A::Idle],
        }),
        netrom: Some(Offered {
            largest_packet: 32_639,
            live_options: vec![N::Window, N::T1, N::N2, N::Busy, N::Idle, N::Paclen],
        }),
        rose: Some(Offered {
            largest_packet: 32_639,
            live_options: vec![R::T2, R::T3, R::Idle, R::Paclen, R::HoldBack],
        }),
        arngll: true,
        flexnet: true,
        max_queued: 8,
        stream_window: 16_384,
        keepalive: Duration::from_secs(20),
        brought_up: BroughtUp { serves_clients: false, ports_started: true },
        disconnect_within: Duration::from_secs(30),
    };
    assert_eq!(station.info(&registered.client).await, expected);

    let plain = super::station();
    let client = plain.registered().await;
    let info = plain.info(&client).await;
    assert_eq!((info.netrom, info.rose, info.flexnet), (None, None, false));

    let unnamed = station.service.info(Request::new(v1::InfoRequest {})).await.unwrap();
    assert_eq!(Info::try_from(unnamed.into_inner()).unwrap(), expected);
}

#[tokio::test]
async fn a_port_reports_the_protocol_its_network_carries() {
    let station = super::station_over(None, false, |vhf| vhf.carrying(4));
    let client = station.registered().await;
    let reply = station.service.ports(from(&client, v1::PortsRequest {})).await;
    let ports = ports(reply.unwrap().into_inner()).unwrap();
    let carried = |name: &str| {
        let port = ports.iter().find(|port| port.name == name)?;
        Some(port.arngll_protocol.map(|protocol| protocol.get()))
    };
    assert_eq!(carried("vhf"), Some(Some(4)));
    assert_eq!(carried("uhf"), Some(Some(1)));
    assert_eq!(carried(port::LOCAL_NAME), Some(None));
}

#[tokio::test]
async fn ports_describes_each_port_and_the_loopback() {
    let station = station();
    let client = station.registered().await;
    let il2p = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
    let hdlc = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
    station.switch.modem_lists(VHF, vec![il2p]);
    let reply = station.service.ports(from(&client, v1::PortsRequest {})).await;
    let radio = |name: &str, modes: Vec<Mode>| Port {
        name: name.parse::<port::Name>().unwrap(),
        offers: Offers::Radio { default: Some(hdlc), modes },
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: std::num::NonZeroU16::new(256).unwrap(),
        paclen: std::num::NonZeroU16::new(256).unwrap(),
        arngll_protocol: arngll::Protocol::new(1),
        loss: None,
        occupancy: None,
        effective_packet_size: std::num::NonZeroU16::new(256),
    };
    let loopback = Port {
        name: port::Name::local(),
        offers: Offers::Wire,
        bit_rate: 0,
        largest_frame: 65_535,
        largest_arngll_packet: std::num::NonZeroU16::MAX,
        paclen: std::num::NonZeroU16::MAX,
        arngll_protocol: None,
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    };
    let expected = [radio("vhf", vec![hdlc, il2p]), radio("uhf", vec![hdlc]), loopback];
    assert_eq!(ports(reply.unwrap().into_inner()).unwrap(), expected);

    let unnamed = station.service.ports(Request::new(v1::PortsRequest {})).await.unwrap();
    assert_eq!(ports(unnamed.into_inner()).unwrap(), expected);
}

async fn station_on_a_modem_with(statistics: Statistics) -> Station {
    let mut station = station_over(None, false, |vhf| vhf.with_paclen_range(64, 256));
    let lost_one = Tally { frames: 1, data: 980, lost: 1 };
    station.switch.mac(VHF).unwrap().tally(lost_one, 20);
    station.service = Service::start(
        station.switch.clone(),
        Arc::clone(&station.stack),
        Timers::elapsing(),
        ClientSocket::at(None, HealthReporter::new()),
        channels_of_a_modem_with(statistics).await,
    )
    .unwrap();
    station
}

type Measured = (String, Option<Loss>, Option<Occupancy>, Option<NonZeroU16>);

async fn measured(station: &Station) -> Vec<Measured> {
    let reply = station.service.ports(Request::new(v1::PortsRequest {})).await.unwrap();
    let ports = ports(reply.into_inner()).unwrap();
    let figures =
        |port: Port| (port.name.to_string(), port.loss, port.occupancy, port.effective_packet_size);
    ports.into_iter().map(figures).collect()
}

fn with_vhf_occupied(occupancy: Option<Occupancy>) -> Vec<Measured> {
    vec![
        ("vhf".to_owned(), Loss::new(0.001), occupancy, NonZeroU16::new(128)),
        ("uhf".to_owned(), None, None, NonZeroU16::new(256)),
        (port::LOCAL_NAME.to_owned(), None, None, None),
    ]
}

#[tokio::test]
async fn a_port_has_the_loss_and_size_of_its_links_and_the_occupancy_its_modem_reports() {
    let station = station_on_a_modem_with(Statistics::Occupancy(0.12)).await;
    let expected = Occupancy::new(0.12);
    assert!(expected.is_some());
    assert_eq!(measured(&station).await, with_vhf_occupied(expected));
}

#[tokio::test]
async fn a_port_whose_modem_keeps_no_statistics_has_no_occupancy() {
    let station = station_on_a_modem_with(Statistics::Unimplemented).await;
    assert_eq!(measured(&station).await, with_vhf_occupied(None));
}

#[tokio::test]
async fn a_port_whose_modem_reports_an_occupancy_above_1_has_none() {
    let station = station_on_a_modem_with(Statistics::Occupancy(1.5)).await;
    assert_eq!(measured(&station).await, with_vhf_occupied(None));
}

#[tokio::test]
async fn a_port_whose_modem_does_not_answer_has_no_occupancy_and_ports_answers_soon() {
    let (asked, mut asks) = mpsc::unbounded_channel();
    let station = station_on_a_modem_with(Statistics::Unanswered(asked)).await;
    let clock_stops_when_asked = async {
        client::soon(asks.recv()).await.expect("the modem is asked");
        tokio::time::pause();
        tokio::time::Instant::now()
    };
    let (told, asked_at) = tokio::join!(measured(&station), clock_stops_when_asked);
    assert_eq!(told, with_vhf_occupied(None));
    assert!(asked_at.elapsed() < Duration::from_secs(2), "{:?}", asked_at.elapsed());
}

#[test]
fn the_largest_ax25_packet_is_what_the_widest_port_carries_in_128_segments() {
    let largest = |carried: &[u16]| largest_ax25(carried.iter().copied());
    assert_eq!(largest(&[]), 32_639, "the loopback's");
    assert_eq!(largest(&[128]), 32_639, "the loopback's");
    assert_eq!(largest(&[256, 1024]), 130_943);
}
