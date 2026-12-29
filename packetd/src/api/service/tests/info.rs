// SPDX-License-Identifier: ISC

use urf::arngll;
use urf::packet::calls::Offered;
use urf::packet::link::{Offers, Port};
use urf::station::wire::{BroughtUp, Info, ports};

use super::super::info::largest_ax25;
use super::*;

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
        paclen: std::num::NonZeroU16::new(256).unwrap(),
        arngll_protocol: arngll::Protocol::new(1),
    };
    let loopback = Port {
        name: port::Name::local(),
        offers: Offers::Wire,
        bit_rate: 0,
        largest_frame: 65_535,
        paclen: std::num::NonZeroU16::MAX,
        arngll_protocol: None,
    };
    let expected = [radio("vhf", vec![hdlc, il2p]), radio("uhf", vec![hdlc]), loopback];
    assert_eq!(ports(reply.unwrap().into_inner()).unwrap(), expected);

    let unnamed = station.service.ports(Request::new(v1::PortsRequest {})).await.unwrap();
    assert_eq!(ports(unnamed.into_inner()).unwrap(), expected);
}

#[test]
fn the_largest_ax25_packet_is_what_the_widest_port_carries_in_128_segments() {
    let largest = |carried: &[u16]| largest_ax25(carried.iter().copied());
    assert_eq!(largest(&[]), 32_639, "the loopback's");
    assert_eq!(largest(&[128]), 32_639, "the loopback's");
    assert_eq!(largest(&[256, 1024]), 130_943);
}
