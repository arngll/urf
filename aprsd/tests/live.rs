// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use aprs_api::aprs_client::AprsClient;
use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::{log_dir, write_file};

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn a_position_heard_on_the_air_is_in_the_station_database_ubbnode_reads() {
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let hearing =
        Packetd::start(&bins, &dir, "n7lem", &Station::new("N7LEM", &ether.at).port("vhf", "2m"));
    let sending =
        Packetd::start(&bins, &dir, "w1aw", &Station::new("W1AW", &ether.at).port("vhf", "2m"));

    let [serve] = testkit::free_ports::<1>();
    let config = write_file(
        &dir,
        "aprsd.kdl",
        &format!(
            r#"
daemon {{
    address url "{}"
}}
serve {{
    address tcp "127.0.0.1" {serve}
}}
aprs {{
    id "N7LEM-9"
}}
"#,
            hearing.sessions.url()
        ),
    );
    let aprsd = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_aprsd")),
        &[config.to_str().unwrap()],
        &dir.join("aprsd.log"),
        &[("RUST_LOG", "debug")],
    );
    aprsd.says("aprsd is serving ubbnode", Duration::from_secs(10));

    let sent = Command::new(bins.call())
        .args([
            "APRS",
            "--from",
            "W1AW",
            "--protocol",
            "ax25",
            "--port",
            "vhf",
            "--sessions",
            &sending.sessions.url(),
            "--msg",
            "!4200.00N/07200.00W#",
        ])
        .output()
        .expect("run call");
    assert!(
        sent.status.success(),
        "the datagram went out: {}",
        String::from_utf8_lossy(&sent.stderr)
    );

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let heard = runtime.block_on(async {
        let mut client =
            AprsClient::new(urf::dial::dial_lazy(&format!("http://127.0.0.1:{serve}")).unwrap());
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let stations =
                client.stations(aprs_api::StationsRequest {}).await.unwrap().into_inner().stations;
            if let Some(station) = stations.into_iter().find(|s| s.id == "W1AW") {
                break station;
            }
            assert!(
                Instant::now() < deadline,
                "W1AW never reached the station database:\n{}",
                aprsd.tail()
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    assert_eq!(heard.last_port, "vhf");
    assert_eq!(heard.packet_count, 1);
    assert_eq!(heard.position, Some(aprs_api::Position { lat: 42.0, lon: -72.0, ambiguity: 0 }));
    assert_eq!(
        heard.symbol,
        Some(aprs_api::Symbol { table: u32::from(b'/'), code: u32::from(b'#') })
    );
}
