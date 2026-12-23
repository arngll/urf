// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use urf::codec::netrom::nodes::NodesEntry;

use super::*;

const NODE: &str = "NJ7P";
const NEIGHBOR: &str = "W1AW";

fn own(addresses: &[&str]) -> station_wire::Identity {
    let node = netrom::Node {
        address: id(NODE),
        alias: Alias::new("OZARK"),
        own_addresses: addresses.iter().copied().map(id).collect(),
    };
    station_wire::Identity { netrom: Some(node), rose: None, ..identity() }
}

fn nodes_naming(addresses: [&str; 2]) -> Frame {
    let entries = addresses.map(|address| NodesEntry {
        destination: id(address),
        alias: Alias::BLANK,
        best_neighbor: id(address),
        quality: Quality::new(200),
    });
    let nodes = Nodes { alias: Alias::BLANK, entries: entries.to_vec() }.encode();
    Frame::ui(id("NODES"), id(NEIGHBOR), &[], Pid::NetRom, &nodes)
}

impl Station {
    async fn destinations(&self) -> BTreeSet<station::Id> {
        let known = self.stack.router().expect("NET/ROM runs").routes().await.unwrap();
        known.destinations.iter().map(|known| known.station).collect()
    }

    async fn learns_a_route_to(&self, address: &str, beside: &str) -> bool {
        self.hears(&nodes_naming([address, beside]));
        let heard = async {
            loop {
                let known = self.destinations().await;
                if known.contains(&id(beside)) {
                    return known.contains(&id(address));
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(SOON, heard).await.expect("the broadcast is heard")
    }
}

#[tokio::test]
async fn an_address_an_endpoint_is_bound_at_takes_routes_unless_the_identity_lists_it() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, own(&["KZ2X-5"]), None).await.unwrap();
    station.bind_netrom(&client, "KZ2X-5", &[]).await.unwrap();
    station.bind_netrom(&client, "KZ2X-7", &[]).await.unwrap();
    assert!(!station.learns_a_route_to("KZ2X-5", "N0AAA").await);
    assert!(station.learns_a_route_to("KZ2X-7", "N0BBB").await);
}

#[tokio::test]
async fn a_change_of_the_identitys_further_addresses_takes_effect_without_a_restart() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, own(&["KZ2X-5"]), None).await.unwrap();
    assert!(!station.learns_a_route_to("KZ2X-5", "N0AAA").await);
    assert!(station.learns_a_route_to("KZ2X-6", "N0BBB").await);

    station.configure(&client, own(&["KZ2X-6"]), None).await.unwrap();
    let kept = BTreeSet::from(["N0AAA", "N0BBB", NEIGHBOR].map(id));
    assert_eq!(station.destinations().await, kept);
    assert!(station.learns_a_route_to("KZ2X-5", "N0CCC").await);
}

#[tokio::test]
async fn an_address_the_identity_lists_may_be_bound_and_is_still_listed_after() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, own(&["KZ2X-5", NODE]), None).await.unwrap();
    let bound = station.bind_netrom(&client, "KZ2X-5", &["CHAT"]).await.unwrap();
    let endpoint = v1::close_request::Endpoint::Netrom(bound.endpoint.into());
    assert_eq!(station.close(&client, endpoint).await.unwrap(), Found::Live);
    assert!(!station.learns_a_route_to("KZ2X-5", "N0AAA").await);
}
