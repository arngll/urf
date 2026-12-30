// SPDX-License-Identifier: ISC

use urf::station::wire::Neighbor;

use super::calls_only::from_address;
use super::digipeater::{along, digipeater};
use super::neighbors::direct;
use super::*;

fn unrouted(destination: &str) -> ax25::wire::Dial {
    ax25::wire::Dial { destination: id(destination), port: None, ..to_w1aw() }
}

fn path(calls: &[&str]) -> ax25::wire::Path {
    ax25::wire::Path::new(calls.iter().map(|call| id(call)).collect()).unwrap()
}

fn no_route() -> Outcome<Ax25> {
    Outcome::Failed(Cause::Local(Local::NoRoute))
}

fn vhf_answers_as(address: &str) -> station_wire::PortIdentity {
    station_wire::PortIdentity {
        port: "vhf".parse::<port::Name>().unwrap(),
        digipeat: vec![],
        address: Some(id(address)),
    }
}

impl Station {
    async fn knows_db0fhn_hb9aj_and_vk2dot(&self, client: &Client) {
        self.is_joined_to_db0fhn(client).await;
        self.hears_from_db0fhn(1, b"15\r");
        self.hears_from_db0fhn(2, b"3HB9AJ 45450 VK2DOT07123 \r");
        self.until("three destinations", async || {
            (self.routes(client).await.flexnet.len() == 3).then_some(())
        })
        .await;
    }

    async fn calls_as_w1aw(
        &self,
        client: &Client,
        dial: ax25::wire::Dial,
    ) -> Events<v1::ax25::ConnectEvent> {
        let w1aw = self.bind_ax25(client, from_address("W1AW")).await.unwrap().endpoint;
        let mut events = self.connect_ax25(client, &w1aw, dial).await.unwrap();
        let _: calls::Dialed<Ax25> = dialing(&mut events).await;
        events
    }

    async fn sabm_sent(&self) -> Frame {
        loop {
            let frame = self.sent_frame().await;
            if matches!(frame.control(), ControlField::U { kind: UnnumberedKind::Sabm, .. }) {
                return frame;
            }
        }
    }
}

#[tokio::test]
async fn a_call_to_a_destination_behind_a_flexnet_neighbor_goes_through_it_and_connects() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;

    let mut events = station.dial_ax25(&client, "NJ7P-7", unrouted("VK2DOT-5")).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let through_db0fhn = along(sabm("NJ7P-7", "VK2DOT-5"), &[("DB0FHN", false)]);
    assert_eq!(station.sabm_sent().await, through_db0fhn);

    let ua = Frame::response_u(id("NJ7P-7"), id("VK2DOT-5"), Unnumbered::Ua, Final::Final);
    station.hears(&along(ua, &[("DB0FHN", true)]));
    let expected = ax25::wire::Established {
        remote: id("VK2DOT-5"),
        local: id("NJ7P-7"),
        via: path(&["DB0FHN"]),
        ..over_afsk(ax25::wire::Version::V2_0)
    };
    assert_eq!(connected::<Ax25>(outcome(&mut events).await).established, expected);
}

#[tokio::test]
async fn a_call_to_a_flexnet_neighbor_goes_to_it_directly() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;
    let _events = station.dial_ax25(&client, "NJ7P-7", unrouted("DB0FHN")).await.unwrap();
    assert_eq!(station.sabm_sent().await, sabm("NJ7P-7", "DB0FHN"));
}

#[tokio::test]
async fn a_call_to_an_address_in_a_flexnet_neighbors_range_goes_to_it_directly() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;
    let _events = station.dial_ax25(&client, "NJ7P-7", unrouted("DB0FHN-12")).await.unwrap();
    assert_eq!(station.sabm_sent().await, sabm("NJ7P-7", "DB0FHN-12"));
}

#[tokio::test]
async fn a_call_into_a_flexnet_neighbors_range_goes_in_the_neighbors_mode() {
    let il2p = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;
    station.switch.modem_lists(VHF, vec![il2p]);
    let db0fhn = Neighbor { mode: Some(il2p), ..direct("DB0FHN") };
    station.adds_neighbor(&client, db0fhn).await.unwrap();
    let _events = station.dial_ax25(&client, "NJ7P-7", unrouted("DB0FHN-12")).await.unwrap();
    let sent = loop {
        let sent = station.on_the_air().await;
        if Frame::parse(&sent).unwrap() == sabm("NJ7P-7", "DB0FHN-12") {
            break sent;
        }
    };
    assert_eq!(sent.mode, Some(il2p));

    let vhf = station.switch.mac(VHF).unwrap();
    let mode_to_db0fhn_12 = || vhf.mode_to(Some(id("DB0FHN-12")), None);
    assert_eq!(mode_to_db0fhn_12(), Some(il2p));
    station.configure(&client, station_wire::Identity::default(), None).await.unwrap();
    assert_eq!(mode_to_db0fhn_12(), vhf.mode_to(None, None), "FlexNet no longer runs");
}

#[tokio::test]
async fn a_route_given_with_a_call_is_followed_whatever_the_flexnet_table_says() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;
    let on_vhf = ax25::wire::Dial { destination: id("VK2DOT-5"), ..to_w1aw() };
    let through_k1abc = ax25::wire::Dial { via: path(&["K1ABC"]), ..on_vhf.clone() };
    let _events = station.dial_ax25(&client, "NJ7P-7", through_k1abc).await.unwrap();
    let expected = along(sabm("NJ7P-7", "VK2DOT-5"), &[("K1ABC", false)]);
    assert_eq!(station.sabm_sent().await, expected);
    let _events = station.dial_ax25(&client, "NJ7P-8", on_vhf).await.unwrap();
    assert_eq!(station.sabm_sent().await, sabm("NJ7P-8", "VK2DOT-5"));
}

#[tokio::test]
async fn a_call_for_a_user_has_passed_our_address_before_the_flexnet_neighbors() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;
    let node = station.bind_ax25(&client, digipeater("NJ7P-6")).await.unwrap().endpoint;
    let behalf = Some(ax25::wire::Behalf { source: id("W1AW"), behind: vec![] });
    let for_w1aw = ax25::wire::Dial { behalf, ..unrouted("VK2DOT-5") };
    let mut events = station.connect_ax25(&client, &node, for_w1aw).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let out = [("NJ7P-6", true), ("DB0FHN", false)];
    assert_eq!(station.sabm_sent().await, along(sabm("W1AW", "VK2DOT-5"), &out));

    let ua = Frame::response_u(id("W1AW"), id("VK2DOT-5"), Unnumbered::Ua, Final::Final);
    station.hears(&along(ua, &[("DB0FHN", true), ("NJ7P-6", false)]));
    let circuit = connected::<Ax25>(outcome(&mut events).await);
    assert_eq!(circuit.established.via, path(&["DB0FHN"]));
}

#[tokio::test]
async fn a_users_call_by_the_flexnet_table_goes_out_through_the_node_and_its_answer_comes_back() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;
    let mut events = station.calls_as_w1aw(&client, unrouted("VK2DOT-5")).await;
    let out = [("NJ7P-3", true), ("DB0FHN", false)];
    assert_eq!(station.sabm_sent().await, along(sabm("W1AW", "VK2DOT-5"), &out));

    let ua = Frame::response_u(id("W1AW"), id("VK2DOT-5"), Unnumbered::Ua, Final::Final);
    station.hears(&along(ua, &[("DB0FHN", true), ("NJ7P-3", false)]));
    let expected = ax25::wire::Established {
        remote: id("VK2DOT-5"),
        local: id("W1AW"),
        via: path(&["DB0FHN"]),
        ..over_afsk(ax25::wire::Version::V2_0)
    };
    assert_eq!(connected::<Ax25>(outcome(&mut events).await).established, expected);
}

#[tokio::test]
async fn a_users_call_into_a_flexnet_neighbors_range_goes_out_through_the_node() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;
    let _events = station.calls_as_w1aw(&client, unrouted("DB0FHN-12")).await;
    let expected = along(sabm("W1AW", "DB0FHN-12"), &[("NJ7P-3", true)]);
    assert_eq!(station.sabm_sent().await, expected);
}

#[tokio::test]
async fn a_call_for_another_station_passes_the_digipeater_and_then_the_node() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;
    let digi = station.bind_ax25(&client, digipeater("KZ2X-6")).await.unwrap().endpoint;
    let behalf = Some(ax25::wire::Behalf { source: id("W1AW"), behind: vec![] });
    let for_w1aw = ax25::wire::Dial { behalf, ..unrouted("VK2DOT-5") };
    let _events = station.connect_ax25(&client, &digi, for_w1aw).await.unwrap();
    let out = [("KZ2X-6", true), ("NJ7P-3", true), ("DB0FHN", false)];
    assert_eq!(station.sabm_sent().await, along(sabm("W1AW", "VK2DOT-5"), &out));
}

#[tokio::test]
async fn a_call_from_an_endpoint_that_is_not_on_the_flexnet_neighbors_port_has_no_route() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.knows_db0fhn_hb9aj_and_vk2dot(&client).await;
    let on_uhf = station.bind_ax25(&client, on(&["uhf"], ax25("NJ7P-7"))).await.unwrap().endpoint;
    let mut events = station.connect_ax25(&client, &on_uhf, unrouted("VK2DOT-5")).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    assert_eq!(outcome(&mut events).await, no_route());
}

#[tokio::test]
async fn a_call_goes_by_its_sources_port_when_the_identity_names_no_flexnet_node() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    let identity =
        station_wire::Identity { ports: vec![vhf_answers_as("NJ7P-4")], ..Default::default() };
    station.configure(&client, identity, None).await.unwrap();
    let _events = station.dial_ax25(&client, "NJ7P-4", unrouted("VK2DOT-5")).await.unwrap();
    assert_eq!(station.sabm_sent().await, sabm("NJ7P-4", "VK2DOT-5"));
}
