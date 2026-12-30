// SPDX-License-Identifier: ISC

use std::time::Duration;

use interop::packetd as support;
use support::{
    Address, LogDir, Packetd, Station, bins, client_at, free_ports, ipmodemd, log_dir, port_named,
    until_async,
};
use testkit::packetd::Bins;
use urf::flexnet::Addresses;
use urf::packet::Handle;
use urf::station::testing::{id, who};
use urf::station::{Ssid, SsidRange};

const TO_JOIN: Duration = Duration::from_secs(30);

fn flexnet_station(callsign: &str, modem: &Address, highest_ssid: u8) -> Station {
    Station::new(callsign, modem)
        .port_with("vhf", "2m", "flexnet { find-neighbors #true; }")
        .block("flexnet {}\n")
        .flexnet_node(highest_ssid)
}

fn start_ipmodemd(
    bins: &Bins,
    dir: &LogDir,
    port: u16,
    (peer, peer_port): (&str, u16),
) -> (support::ChildGuard, Address) {
    let file = format!(
        "socket \"udp0\" bind udp \"127.0.0.1\" {port}\n\
         channel \"2m\" {{\n    broadcast \"FLXNET\"\n    \
         route \"{peer}\" udp \"udp0\" \"127.0.0.1\" {peer_port}\n}}\n"
    );
    let log = dir.join(format!("ipmodemd-for-{peer}.log"));
    ipmodemd::Config::start_with_file(bins, &log, &file)
}

async fn joins(client: &Handle, neighbor: &str, highest: Ssid) {
    let found = until_async(
        TO_JOIN,
        |routes| format!("{neighbor} was not found: {routes:?}"),
        async || {
            let routes = client.routes().await.unwrap();
            if routes.flexnet.is_empty() { Err(routes) } else { Ok(routes.flexnet) }
        },
    )
    .await;
    let [found] = &found[..] else {
        panic!("one destination: {found:?}");
    };
    let ssids = SsidRange::new(Ssid::S0, highest).unwrap();
    assert_eq!(found.addresses, Addresses { callsign: who(neighbor), ssids });
    assert_eq!(found.neighbor, id(neighbor));
    assert_eq!(found.port, port_named("vhf"));
    assert!(!found.held_down);
}

#[test]
fn two_nodes_that_are_told_of_no_neighbor_find_each_other_and_join() {
    let dir = log_dir();
    let bins = bins();
    let [kz2x_udp, n7lem_udp] = free_ports::<2>();
    let (_kz2x_ipmodemd, kz2x_modem) = start_ipmodemd(&bins, &dir, kz2x_udp, ("N7LEM", n7lem_udp));
    let (_n7lem_ipmodemd, n7lem_modem) = start_ipmodemd(&bins, &dir, n7lem_udp, ("KZ2X", kz2x_udp));
    let kz2x = Packetd::start(&bins, &dir, "kz2x", &flexnet_station("KZ2X", &kz2x_modem, 9));
    let n7lem = Packetd::start(&bins, &dir, "n7lem", &flexnet_station("N7LEM", &n7lem_modem, 7));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let on_kz2x = client_at(&kz2x.client.url()).await;
        let on_n7lem = client_at(&n7lem.client.url()).await;
        joins(&on_kz2x, "N7LEM", Ssid::S7).await;
        joins(&on_n7lem, "KZ2X", Ssid::S9).await;
    });
}
