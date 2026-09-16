// SPDX-License-Identifier: MIT

//! The daemon's health follows its modem, and a modem that comes
//! back takes its links down with it.
//!
//! A modem is the daemon's only way onto the air, so `grpc.health.v1`
//! on the session interface says SERVING only while every modem's
//! receive stream is up; a probe sees NOT_SERVING while the modem is
//! gone and SERVING again once the adapter has reconnected.  A link
//! that was up across a modem restart has state the modem no longer
//! shares (a DCD it never saw, frames it never carried), so the switch
//! disconnects every link on that modem's ports when the stream comes
//! back, and the peers establish afresh (ukza-rvm, ukza-y09).
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md),
//! "Modem state".

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use tokio_stream::StreamExt as _;
use tonic_health::pb::HealthCheckRequest;
use tonic_health::pb::health_check_response::ServingStatus;
use tonic_health::pb::health_client::HealthClient;

mod support;
use support::{
    ChildGuard, LogDir, dial, free_ports, listening, log_dir, spawn, station, tail, wait_for_port,
    write_file,
};

fn ukza_config(modem: &str, sessions: u16, callsign: &str) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
}}

sessions {{
    address tcp "127.0.0.1" {sessions}
}}

modem "tw" {{
    address url "{modem}"
}}

port "vhf" {{
    number 1
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
    t1 1000
    t2 300
}}
"#
    )
}

fn ether(dir: &LogDir, port: u16, log: &str) -> ChildGuard {
    let child = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &["--listen", &format!("127.0.0.1:{port}"), "--channel", "2m"],
        &dir.join(log),
    );
    wait_for_port("ether", port, Duration::from_secs(10));
    child
}

async fn health(sessions: &str) -> ServingStatus {
    let channel = dial::dial(sessions).await.unwrap();
    let mut client = HealthClient::new(channel);
    let response = client
        .check(HealthCheckRequest {
            service: String::new(),
        })
        .await
        .unwrap()
        .into_inner();
    ServingStatus::try_from(response.status).unwrap()
}

async fn health_becomes(sessions: &str, wanted: ServingStatus, within: Duration) -> ServingStatus {
    let deadline = Instant::now() + within;
    loop {
        let status = health(sessions).await;
        if status == wanted || Instant::now() >= deadline {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[test]
#[ignore]
fn health_says_serving_only_while_the_modem_is_there() {
    let [ether_port, a_port] = free_ports::<2>();
    let dir = log_dir();
    let first = ether(&dir, ether_port, "ether-1.log");

    let modem = format!("http://127.0.0.1:{ether_port}");
    let a_config = write_file(&dir, "a.kdl", &ukza_config(&modem, a_port, "N7LEM"));
    let _a = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[a_config.to_str().unwrap()],
        &dir.join("a.log"),
    );
    wait_for_port("A", a_port, Duration::from_secs(10));
    let a_sessions = format!("http://127.0.0.1:{a_port}");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        assert_eq!(
            health_becomes(&a_sessions, ServingStatus::Serving, Duration::from_secs(5)).await,
            ServingStatus::Serving,
            "A:\n{}",
            tail(&dir.join("a.log"))
        );
        drop(first);
        assert_eq!(
            health_becomes(
                &a_sessions,
                ServingStatus::NotServing,
                Duration::from_secs(10)
            )
            .await,
            ServingStatus::NotServing,
            "the modem is gone but A still says it serves:\n{}",
            tail(&dir.join("a.log"))
        );
        let _second = ether(&dir, ether_port, "ether-2.log");
        assert_eq!(
            health_becomes(&a_sessions, ServingStatus::Serving, Duration::from_secs(40)).await,
            ServingStatus::Serving,
            "the modem is back but A still says it does not serve:\n{}",
            tail(&dir.join("a.log"))
        );
    });
}

#[test]
#[ignore]
fn a_link_comes_down_when_its_modem_comes_back() {
    let [ether_port, a_port, b_port] = free_ports::<3>();
    let dir = log_dir();
    let first = ether(&dir, ether_port, "ether-1.log");

    let modem = format!("http://127.0.0.1:{ether_port}");
    let a_config = write_file(&dir, "a.kdl", &ukza_config(&modem, a_port, "N7LEM"));
    let b_config = write_file(&dir, "b.kdl", &ukza_config(&modem, b_port, "VK2DOT"));
    let _a = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[a_config.to_str().unwrap()],
        &dir.join("a.log"),
    );
    let _b = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[b_config.to_str().unwrap()],
        &dir.join("b.log"),
    );
    wait_for_port("A", a_port, Duration::from_secs(10));
    wait_for_port("B", b_port, Duration::from_secs(10));
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let b_sessions = format!("http://127.0.0.1:{b_port}");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(listening(
        &a_sessions,
        usession::listen_request::Listen::Ax25(usession::Ax25Listen {
            station: Some(station("N7LEM")),
            ports: vec![],
        }),
    ));
    let caller = std::thread::spawn(move || {
        Command::new(env!("CARGO_BIN_EXE_call"))
            .args([
                "N7LEM",
                "--from",
                "VK2DOT",
                "--protocol",
                "ax25",
                "--port",
                "1",
                "--sessions",
                &b_sessions,
                "--send",
                "hello from the caller",
                "--seconds",
                "90",
            ])
            .output()
            .expect("run call")
    });

    let closed_by = runtime.block_on(async {
        let mut taken = listener.accept().await;
        while let Some(Ok(msg)) = taken.circuit.next().await {
            if matches!(msg.message, Some(usession::from_engine::Message::Data(_))) {
                break;
            }
        }
        drop(first);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _second = ether(&dir, ether_port, "ether-2.log");
        let restarted = Instant::now();
        let closed = tokio::time::timeout(Duration::from_secs(60), async {
            while let Some(Ok(msg)) = taken.circuit.next().await {
                if let Some(usession::from_engine::Message::Close(close)) = msg.message {
                    return Some(close);
                }
            }
            None
        })
        .await;
        (closed, restarted.elapsed())
    });
    let (closed, after) = closed_by;
    let closed = closed.unwrap_or_else(|_| {
        panic!(
            "the modem came back but A's link stayed up:\nA:\n{}\nB:\n{}",
            tail(&dir.join("a.log")),
            tail(&dir.join("b.log"))
        )
    });
    assert!(
        closed.is_some(),
        "the circuit ended without a Close:\nA:\n{}",
        tail(&dir.join("a.log"))
    );
    assert!(
        after < Duration::from_secs(45),
        "the link came down only after {after:?}"
    );
    let output = caller.join().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("connected to N7LEM"),
        "the call was not placed: {stderr}"
    );
    assert!(
        std::fs::read_to_string(dir.join("a.log"))
            .unwrap_or_default()
            .contains("modem came back; disconnecting its links"),
        "A did not say why it disconnected:\n{}",
        tail(&dir.join("a.log"))
    );
}
