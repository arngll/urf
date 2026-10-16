// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::{Duration, Instant};

use packet_api::v1;
use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::write_file;

const WITHIN: Duration = Duration::from_secs(30);

const NETROM: &str = r#"
netrom {
    quality 200
    broadcast-interval 60
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
}
"#;

const STATION: &str = r#"
station {
    id "N7LEM"
    storage ":memory:"
}
netrom {
    id "N7LEM-3"
    route "VK2DOT" port="vhf" quality=200 inp3=#false
}
rose {
    callsign "N7LEM-3"
    address "3100555123"
    route "3100" via="VK2DOT" port="vhf" mask=4
}
port "vhf" {
    callsign "N7LEM-3"
    digipeat "RELAY"
}
services {
    node { address netrom "LEMNOD" quality=200 }
}
"#;

fn ax25(callsign: &str, ssid: u32) -> Option<v1::ax25::Address> {
    Some(v1::ax25::Address { callsign: callsign.into(), ssid })
}

async fn configured(
    handle: &urf::packet::Handle,
    wanted: &v1::ConfigureRequest,
    said: impl Fn() -> String,
) -> v1::ConfigureReply {
    let deadline = Instant::now() + WITHIN;
    loop {
        let reply = handle.configuration().await.unwrap();
        if reply.identity.as_ref() == Some(wanted) {
            return reply;
        }
        assert!(
            Instant::now() < deadline,
            "packetd's identity stayed {:?}; stationd said:\n{}",
            reply.identity,
            said()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn stationd_gives_packetd_the_identity_and_routes_its_configuration_names() {
    let bins = Bins::from_env();
    let dir = tempfile::tempdir().unwrap();
    let ether = Ether::start(&bins, dir.path(), &["2m"]);
    let n7lem = Packetd::start(
        &bins,
        dir.path(),
        "n7lem",
        &Station::new("N7LEM", &ether.at)
            .port("vhf", "2m")
            .block(NETROM)
            .block("rose {\n}\n")
            .netrom_route(r#"route "W1AW" port="vhf" quality=150"#)
            .rose("3100555123", ""),
    );
    let config = write_file(
        dir.path(),
        "stationd.kdl",
        &format!("{STATION}tnc {{\n    address {}\n}}\n", n7lem.sessions.kdl()),
    );
    let stationd = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_stationd")),
        &[config.to_str().unwrap()],
        &dir.path().join("stationd.log"),
        &[],
    );
    stationd.says("stationd daemon up", WITHIN);

    let wanted = v1::ConfigureRequest {
        expected_generation: None,
        netrom: Some(v1::netrom::Node {
            callsign: ax25("N7LEM", 3),
            alias: Some(v1::netrom::Alias { alias: "LEMNOD".into() }),
        }),
        rose: Some(v1::rose::Node {
            callsign: ax25("N7LEM", 3),
            addresses: vec![v1::rose::Address { dnic: "3100".into(), number: "555123".into() }],
        }),
        arngll: None,
        ports: vec![v1::PortIdentity {
            port: "vhf".into(),
            digipeat: vec![v1::ax25::Address { callsign: "RELAY".into(), ssid: 0 }],
            callsign: ax25("N7LEM", 3),
        }],
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let channel = urf::dial::dial(&n7lem.sessions.url().parse().unwrap()).await.unwrap();
        let handle = urf::packet::Handle::register(channel).await.unwrap();
        configured(&handle, &wanted, || stationd.output_so_far()).await;
        let deadline = Instant::now() + WITHIN;
        let tables = loop {
            let tables = handle.route_stat().await.unwrap();
            let locked: Vec<_> = tables.neighbours.iter().filter(|n| n.locked).collect();
            if locked.len() == 1 || Instant::now() >= deadline {
                break tables;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let locked: Vec<_> = tables
            .neighbours
            .iter()
            .filter(|n| n.locked)
            .map(|n| (n.node.clone(), n.port.clone(), n.quality, n.inp3))
            .collect();
        assert_eq!(locked, [(ax25("VK2DOT", 0), "vhf".to_owned(), 200, false)], "{tables:?}");
        assert_eq!(
            tables.rose,
            [v1::rose::Route {
                prefix: Some(v1::rose::Address { dnic: "3100".into(), number: "000000".into() }),
                digits: 4,
                neighbour: ax25("VK2DOT", 0),
                port: "vhf".into(),
            }]
        );
    });
    drop(stationd);
    drop(n7lem);
    drop(ether);
}
