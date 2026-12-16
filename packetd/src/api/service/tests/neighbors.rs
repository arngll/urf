// SPDX-License-Identifier: ISC

use urf::wire::netrom::NeighborSettings;
use urf::wire::station::{Neighbor, NeighborRemove};

use super::*;

const IL2P: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };

fn port_named(name: &str) -> port::Name {
    port::Name::parse(name).unwrap()
}

pub(super) fn direct(call: &str) -> Neighbor {
    Neighbor {
        port: port_named("vhf"),
        callsign: id(call),
        via: Via::DIRECT,
        mode: None,
        netrom: None,
    }
}

impl Station {
    pub(super) async fn adds_neighbor(
        &self,
        client: &Client,
        neighbor: Neighbor,
    ) -> Result<(), Status> {
        let request = v1::NeighborAddRequest { neighbor: Some(neighbor.into()) };
        self.service.neighbor_add(from(client, request)).await.map(|_| ())
    }

    async fn removes_neighbor(&self, client: &Client, call: &str) -> Result<(), Status> {
        let named = NeighborRemove { port: port_named("vhf"), callsign: id(call) };
        self.service.neighbor_remove(from(client, named.into())).await.map(|_| ())
    }
}

#[tokio::test]
async fn a_call_to_a_neighbor_goes_by_its_port_and_path_and_in_the_next_hops_mode() {
    let station = station();
    let client = station.registered().await;
    let dial = || ax25::Dial { port: None, ..to_w1aw("KZ2X-7") };
    let nowhere = station.dial_ax25(&client, b"0", dial()).await.unwrap();
    drop(nowhere);
    assert!(station.vhf.try_recv().is_err(), "there is no route to it");

    station.switch.modem_lists(VHF, vec![IL2P]);
    let via = Via::new(vec![id("K1ABC")]).unwrap();
    station.adds_neighbor(&client, Neighbor { via, ..direct("W1AW") }).await.unwrap();
    let relay = Neighbor { mode: Some(IL2P), ..direct("K1ABC") };
    station.adds_neighbor(&client, relay).await.unwrap();
    let _dialed = station.dial_ax25(&client, b"1", dial()).await.unwrap();
    let sent = station.on_the_air().await;
    let frame = protocol::ax25::Addressed::parse(&sent).unwrap();
    let hops: Vec<_> = frame.path().hops().collect();
    assert_eq!((*frame.dst_id(), hops), (id("W1AW"), vec![(id("K1ABC"), false)]));
    assert_eq!(sent.mode, Some(IL2P));
}

#[tokio::test]
async fn a_neighbor_names_a_port_there_is_a_mode_it_offers_and_a_protocol_the_station_does() {
    let station = station();
    let client = station.registered().await;
    let refusals = [
        (Neighbor { port: port_named("hf"), ..direct("W1AW") }, ErrorReason::NoSuchPort),
        (Neighbor { mode: Some(IL2P), ..direct("W1AW") }, ErrorReason::ModeNotOffered),
        (
            Neighbor { netrom: Some(NeighborSettings::default()), ..direct("W1AW") },
            ErrorReason::ProtocolNotOffered,
        ),
    ];
    for (neighbor, why) in refusals {
        let refused = station.adds_neighbor(&client, neighbor).await.unwrap_err();
        assert_eq!(reason(&refused), why);
    }
    let absent = from(&client, v1::NeighborAddRequest { neighbor: None });
    let refused = station.service.neighbor_add(absent).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
    let refused = station.removes_neighbor(&client, "W1AW").await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NeighborNotFound, "none of them was kept");
    let unknown = Request::new(v1::NeighborAddRequest { neighbor: Some(direct("W1AW").into()) });
    let refused = station.service.neighbor_add(unknown).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NotRegistered);
}

#[tokio::test]
async fn a_neighbor_a_rose_route_names_is_not_removed() {
    let station = station_with(false, true);
    let client = station.registered().await;
    station.adds_neighbor(&client, direct("W1AW")).await.unwrap();
    let route = crate::identity::RoseRoute {
        prefix: urf::types::rose::Address::parse_str("3100000000").unwrap(),
        mask: protocol::rose::route::Mask::new(4).unwrap(),
        neighbor: id("W1AW"),
        port: VHF,
    };
    station.stack.add_rose(route.clone()).unwrap();
    let refused = station.removes_neighbor(&client, "W1AW").await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NeighborInUse);
    station.stack.remove_rose(&route).unwrap();
    station.removes_neighbor(&client, "W1AW").await.unwrap();
}

#[tokio::test]
async fn a_station_is_a_neighbor_on_two_ports_with_its_own_settings_on_each() {
    let station = station();
    let client = station.registered().await;
    let through = |relay: &str| Via::new(vec![id(relay)]).unwrap();
    let on_vhf = Neighbor { via: through("K1ABC"), ..direct("W1AW") };
    let on_uhf = Neighbor { port: port_named("uhf"), via: through("K2ABC"), ..direct("W1AW") };
    station.adds_neighbor(&client, on_vhf).await.unwrap();
    station.adds_neighbor(&client, on_uhf).await.unwrap();
    let path = |port| station.switch.mac(port).unwrap().path_to(id("W1AW"));
    assert_eq!((path(VHF), path(UHF)), (through("K1ABC"), through("K2ABC")));
    station.removes_neighbor(&client, "W1AW").await.unwrap();
    assert_eq!((path(VHF), path(UHF)), (Via::DIRECT, through("K2ABC")));
}
