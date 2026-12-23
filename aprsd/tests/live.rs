// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use aprs_api::aprs_client::AprsClient;
use testkit::packetd::{Bins, Ether, Packetd, Station};
use testkit::{ChildGuard, log_dir, socket_at, write_file};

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

    let serve = socket_at(&dir, "aprsd.sock");
    let config = write_file(
        &dir,
        "aprsd.kdl",
        &format!(
            r#"
daemon {{
    address {}
}}
serve {{
    address unix "{}"
}}
aprs {{
    id "N7LEM-9"
}}
"#,
            hearing.sessions.kdl(),
            serve.display()
        ),
    );
    let aprsd = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_aprsd")),
        &[config.to_str().unwrap()],
        &dir.join("aprsd.log"),
        &[("RUST_LOG", "debug")],
    );
    testkit::wait::wait_for_socket("aprsd", &serve, Duration::from_secs(10));

    send_position(&bins, &sending.sessions.url());

    let heard = heard(&serve, "W1AW", 1, &aprsd);
    assert_eq!(heard.last_port, "vhf");
    assert_eq!(heard.packet_count, 1);
    assert_eq!(heard.position, Some(aprs_api::Position { lat: 42.0, lon: -72.0, ambiguity: 0 }));
    assert_eq!(
        heard.symbol,
        Some(aprs_api::Symbol { table: u32::from(b'/'), code: u32::from(b'#') })
    );
}

fn send_position(bins: &Bins, sessions: &str) {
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
            sessions,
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
}

fn record(serve: &Path, id: &str) -> Option<aprs_api::StationRecord> {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let address = urf::dial::Address::Unix(serve.to_path_buf());
        let mut client = AprsClient::new(urf::dial::dial_lazy(&address));
        let stations =
            client.stations(aprs_api::StationsRequest {}).await.unwrap().into_inner().stations;
        stations.into_iter().find(|s| s.id == id)
    })
}

fn heard(serve: &Path, id: &str, packets: u32, aprsd: &ChildGuard) -> aprs_api::StationRecord {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(station) = record(serve, id).filter(|s| s.packet_count == packets) {
            return station;
        }
        assert!(
            Instant::now() < deadline,
            "{id}'s packet {packets} never reached the station database:\n{}",
            aprsd.tail()
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
#[ignore = "stands a live packetd up: tools/interop.sh"]
fn aprsd_hears_again_once_packetd_restarts() {
    let bins = Bins::from_env();
    let dir = log_dir();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let socket = socket_at(&dir, "n7lem.sock");
    let station = Station::new("N7LEM", &ether.at).sessions_at(&socket).port("vhf", "2m");
    let hearing = Packetd::start(&bins, &dir, "n7lem", &station);
    let sending =
        Packetd::start(&bins, &dir, "w1aw", &Station::new("W1AW", &ether.at).port("vhf", "2m"));

    let serve = socket_at(&dir, "aprsd.sock");
    let config = write_file(
        &dir,
        "aprsd.kdl",
        &format!(
            r#"
daemon {{
    address unix "{}"
}}
serve {{
    address unix "{}"
}}
aprs {{
    id "N7LEM-9"
}}
"#,
            socket.display(),
            serve.display()
        ),
    );
    let aprsd = testkit::process::spawn_with(
        Path::new(env!("CARGO_BIN_EXE_aprsd")),
        &[config.to_str().unwrap()],
        &dir.join("aprsd.log"),
        &[("RUST_LOG", "debug")],
    );
    testkit::wait::wait_for_socket("aprsd", &serve, Duration::from_secs(10));
    send_position(&bins, &sending.sessions.url());
    heard(&serve, "W1AW", 1, &aprsd);

    drop(hearing);
    let _again = Packetd::start(&bins, &dir, "n7lem-again", &station);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        send_position(&bins, &sending.sessions.url());
        let count = record(&serve, "W1AW").map_or(0, |s| s.packet_count);
        if count > 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "aprsd heard nothing after packetd restarted:\n{}",
            aprsd.tail()
        );
        std::thread::sleep(Duration::from_secs(1));
    }
}
