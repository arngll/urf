// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use testkit::packetd::{Bins, Ether, Netrom, Packetd, Station};
use urf::ax25::wire::Path;
use urf::dial::SocketPath;
use urf::netrom::routing::Quality;
use urf::netrom::wire::NeighborSettings;
use urf::netrom::{self, Alias};
use urf::packet::Control;
use urf::packet::wire::Bounded;
use urf::port;
use urf::rose;
use urf::rose::Address;
use urf::station;
use urf::station::wire::{Identity, Neighbor, NeighborOptions, PortIdentity};

use interop::stationd as support;

const WITHIN: Duration = Duration::from_secs(30);

const IDENTITY: &str = r#"
netrom {
    id "N7LEM-3"
    route "VK2DOT" port="vhf" quality=200 inp3=#false
}
rose {
    ax25 "N7LEM-3"
    address "3100555123"
    route "3100" via="VK2DOT" port="vhf" mask=4
}
port "vhf" {
    address "N7LEM-3"
    digipeat "RELAY"
}
services {
    node { address netrom "LEMNOD" }
    chat {
        address ax25 "N7LEM-2"
        address netrom "LEMCHT" quality=200
    }
}
"#;

fn id(call: &str) -> station::Id {
    call.parse().unwrap()
}

fn vhf() -> port::Name {
    "vhf".parse().unwrap()
}

async fn configured(control: &Control, wanted: &Identity, said: impl Fn() -> String) {
    let deadline = Instant::now() + WITHIN;
    loop {
        let there = control.configuration().await.unwrap().identity;
        if there == *wanted {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "packetd's identity stayed {there:?}; stationd said:\n{}",
            said()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn neighbors_and_routes(control: &Control) -> (Vec<Neighbor>, Vec<rose::wire::Route>) {
    let neighbors = control.neighbors().await.unwrap().into_iter();
    let configured = neighbors.filter(|status| status.configured).map(|status| status.neighbor);
    (configured.collect(), control.routes().await.unwrap().rose)
}

#[test]
fn stationd_gives_packetd_the_identity_and_routes_its_configuration_names() {
    let bins = Bins::from_env();
    let dir = tempfile::tempdir().unwrap();
    let ether = Ether::start(&bins, dir.path(), &["2m"]);
    let n7lem = Packetd::configured(
        &bins,
        dir.path(),
        "n7lem",
        &Station::new("N7LEM", &ether.at)
            .port("vhf", "2m")
            .block(&Netrom::every(60).kdl())
            .block("rose {\n}\n")
            .netrom_route(r#"route "W1AW" port="vhf" quality=150"#)
            .rose("3100555123", ""),
    );
    let config = format!("{}{IDENTITY}{}", support::in_memory(dir.path()), n7lem.tnc());
    let stationd = support::stationd_up(dir.path(), &config, &[]);

    let wanted = Identity {
        netrom: Some(netrom::wire::Node {
            id: id("N7LEM-3"),
            alias: Some(Alias::parse("LEMNOD").unwrap()),
            addresses: [id("N7LEM-2")].into(),
        }),
        rose: Some(rose::wire::Node {
            ax25: id("N7LEM-3"),
            address: "3100555123".parse::<Address>().unwrap(),
            coverage: vec![],
            far_ends: Default::default(),
        }),
        flexnet: None,
        arngll: None,
        ports: vec![PortIdentity {
            port: vhf(),
            digipeat: vec![id("RELAY")],
            address: Some(id("N7LEM-3")),
        }],
    };
    let vk2dot = Neighbor {
        port: vhf(),
        address: id("VK2DOT"),
        via: Path::DIRECT,
        mode: None,
        netrom: Some(NeighborSettings { quality: Some(Quality::new(200).unwrap()), inp3: None }),
        max_calls: None,
        options: NeighborOptions::default(),
    };
    let route = rose::wire::Route {
        prefix: "3100000000".parse::<Address>().unwrap(),
        digits: Bounded::new(4).unwrap(),
        neighbor: id("VK2DOT"),
        port: vhf(),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let at = SocketPath::new(&n7lem.control).unwrap();
        let control = Control::over(urf::dial::dial(&at.into()).await.unwrap());
        configured(&control, &wanted, || stationd.output_so_far()).await;
        let expected = (vec![vk2dot], vec![route]);
        let deadline = Instant::now() + WITHIN;
        while neighbors_and_routes(&control).await != expected && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert_eq!(neighbors_and_routes(&control).await, expected);
    });
    drop(stationd);
    drop(n7lem);
    drop(ether);
}
