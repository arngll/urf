// SPDX-License-Identifier: MIT

//! A NET/ROM circuit between two ukza, over the ether.
//!
//! Two ukza share one `ether` channel, a modem with no radio in it.
//! Each does NET/ROM.  The test serves N7LEM over NET/ROM on the
//! first, as a session daemon would, and places a call from the
//! second with ukza's `call --protocol netrom`: the second must learn
//! N7LEM from the first's NODES, the call must reach the listener on
//! the first, and what the listener says must come back to the
//! caller.  A plain AX.25 call on the same link gets its own text
//! session while the circuit's link is up.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md), router.

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use tokio_stream::StreamExt;
use usession::sessions_client::SessionsClient;

/// A spawned child that is killed on drop, so a failing assertion
/// never leaks a live process.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// Ask the kernel for `N` distinct free ports.
fn free_ports<const N: usize>() -> [u16; N] {
    let listeners: Vec<TcpListener> = (0..N)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    let mut ports = [0u16; N];
    for (port, listener) in ports.iter_mut().zip(&listeners) {
        *port = listener.local_addr().unwrap().port();
    }
    ports
}

/// Wait until something answers on `port`.
fn wait_for_port(what: &str, port: u16, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(_) => return,
            Err(e) if Instant::now() >= deadline => {
                panic!("{what} is not listening on port {port} after {timeout:?}: {e}")
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn write_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::File::create(&path)
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
    path
}

/// A ukza station on the ether's 2m channel that does NET/ROM, with
/// NODES every second so a test need not wait an hour.
fn ukza_config(callsign: &str, alias: &str) -> String {
    format!(
        r#"
node {{
    callsign "{callsign}"
    hamaddr "{callsign}"
    alias "{alias}"
}}

port "vhf" {{
    number 1
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}}

netrom {{
    quality 200
    broadcast-interval 1
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
}}
"#
    )
}

/// Spawn a program with what it logs kept in `log`, so a failure can
/// say what the program saw.
fn spawn(program: &Path, args: &[&str], log: &Path) -> ChildGuard {
    let out = std::fs::File::create(log).unwrap();
    let err = out.try_clone().unwrap();
    ChildGuard(
        Command::new(program)
            .args(args)
            .env("RUST_LOG", "ukza=debug")
            .stdout(out)
            .stderr(err)
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {}: {e}", program.display())),
    )
}

/// The last lines of a program's log, for a failure to show.
fn tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(40);
    lines[from..].join("\n")
}

/// A client of the session interface at `sessions`.  `connect` is
/// an RPC of the service, so the client is built by hand.
async fn client_at(sessions: &str) -> SessionsClient<tonic::transport::Channel> {
    let channel = tonic::transport::Endpoint::from_shared(sessions.to_owned())
        .unwrap()
        .connect()
        .await
        .unwrap();
    SessionsClient::new(channel)
}

fn station(call: &str) -> usession::Station {
    let id = protocol::station::Id::try_from(call).unwrap();
    usession::Station {
        callsign: id.callsign().to_string(),
        ssid: u32::from(id.ssid().get()),
    }
}

/// Serve `call` over NET/ROM on the node at `sessions`, and answer
/// the first circuit taken with `greeting`, then close it.
async fn serve_netrom(sessions: String, call: &str, alias: &str, greeting: &str) {
    let mut client = client_at(&sessions).await;
    let listener = client
        .listen(usession::ListenRequest {
            listen: Some(usession::listen_request::Listen::Netrom(
                usession::NetromListen {
                    station: Some(station(call)),
                    advertise: vec![usession::Advertisement {
                        alias: Some(usession::Alias {
                            alias: alias.into(),
                        }),
                        quality: 255,
                    }],
                },
            )),
            backlog: None,
        })
        .await
        .unwrap()
        .into_inner()
        .listener;
    let (to_engine, from_us) = tokio::sync::mpsc::channel(4);
    to_engine
        .send(usession::Inbound {
            message: Some(usession::inbound::Message::Take(usession::Take {
                listener,
            })),
        })
        .await
        .unwrap();
    let mut circuit = client
        .accept(tokio_stream::wrappers::ReceiverStream::new(from_us))
        .await
        .unwrap()
        .into_inner();
    let first = circuit.message().await.unwrap().expect("Established");
    let Some(usession::from_engine::Message::Established(e)) = first.message else {
        panic!("expected Established, got {:?}", first.message);
    };
    assert_eq!(e.protocol, usession::Protocol::Netrom as i32);
    assert_eq!(e.port, None);
    to_engine
        .send(usession::Inbound {
            message: Some(usession::inbound::Message::Data(
                format!("{greeting}\r").into_bytes(),
            )),
        })
        .await
        .unwrap();
    // Stay until the caller hangs up, as a session daemon would: a
    // session that ends brings its circuit down, greeting or not.
    let mut heard = Vec::new();
    while let Some(Ok(msg)) = circuit.next().await {
        if let Some(usession::from_engine::Message::Data(data)) = msg.message {
            heard.extend(data);
        }
    }
    assert!(
        String::from_utf8_lossy(&heard).contains("hello from the caller"),
        "the caller's text did not arrive: {heard:?}"
    );
}

#[test]
fn a_netrom_call_between_two_ukza_reaches_the_listener_and_answers() {
    let dir = tempfile::tempdir().unwrap();
    let [ether_port, a_port, b_port] = free_ports::<3>();

    let _ether = spawn(
        Path::new(env!("CARGO_BIN_EXE_ether")),
        &[
            "--listen",
            &format!("127.0.0.1:{ether_port}"),
            "--channel",
            "2m",
        ],
        &dir.path().join("ether.log"),
    );
    wait_for_port("ether", ether_port, Duration::from_secs(10));

    let modem = format!("http://127.0.0.1:{ether_port}");
    let a_config = write_file(dir.path(), "a.kdl", &ukza_config("N7LEM", "NODEA"));
    let b_config = write_file(dir.path(), "b.kdl", &ukza_config("VK2DOT", "NODEB"));
    let _a = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[
            a_config.to_str().unwrap(),
            "--address",
            &modem,
            "--sessions",
            &format!("127.0.0.1:{a_port}"),
        ],
        &dir.path().join("a.log"),
    );
    let _b = spawn(
        Path::new(env!("CARGO_BIN_EXE_ukza")),
        &[
            b_config.to_str().unwrap(),
            "--address",
            &modem,
            "--sessions",
            &format!("127.0.0.1:{b_port}"),
        ],
        &dir.path().join("b.log"),
    );
    wait_for_port("ukza N7LEM", a_port, Duration::from_secs(10));
    wait_for_port("ukza VK2DOT", b_port, Duration::from_secs(10));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let a_sessions = format!("http://127.0.0.1:{a_port}");
    let b_sessions = format!("http://127.0.0.1:{b_port}");

    // B learns N7LEM from A's NODES within a few intervals.
    runtime.block_on(async {
        let mut on_b = client_at(&b_sessions).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let routes = on_b
                .routes(usession::RoutesRequest {})
                .await
                .unwrap()
                .into_inner();
            if routes
                .destinations
                .iter()
                .any(|d| d.station == Some(station("N7LEM")))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "B never learned N7LEM: {routes:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });

    // A serves N7LEM over NET/ROM, answering the circuit with a greeting.
    let server = runtime.spawn(serve_netrom(
        a_sessions.clone(),
        "N7LEM",
        "NODEA",
        "hello from NODEA",
    ));

    // The call from B, over NET/ROM.
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK2DOT-5",
            "--protocol",
            "netrom",
            "--sessions",
            &b_sessions,
            "--send",
            "hello from the caller",
            "--seconds",
            "10",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("connected to N7LEM"),
        "the call was not placed:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.path().join("a.log")),
        tail(&dir.path().join("b.log"))
    );
    assert!(
        stdout.contains("hello from NODEA"),
        "the listener's greeting did not reach the caller:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.path().join("a.log")),
        tail(&dir.path().join("b.log"))
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("the listener should finish")
            .unwrap();
    });

    // A plain AX.25 call on the same link gets its own text session:
    // A serves N7LEM over AX.25 too, registered before the call so the
    // caller's first text finds it, and answers.
    let (mut ax25_client, ax25_listener) = runtime.block_on(async {
        let mut client = client_at(&a_sessions).await;
        let listener = client
            .listen(usession::ListenRequest {
                listen: Some(usession::listen_request::Listen::Ax25(
                    usession::Ax25Listen {
                        station: Some(station("N7LEM")),
                        ports: vec![],
                    },
                )),
                backlog: None,
            })
            .await
            .unwrap()
            .into_inner()
            .listener;
        (client, listener)
    });
    let ax25_server = runtime.spawn(async move {
        let (to_engine, from_us) = tokio::sync::mpsc::channel(4);
        to_engine
            .send(usession::Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener: ax25_listener,
                })),
            })
            .await
            .unwrap();
        let mut circuit = ax25_client
            .accept(tokio_stream::wrappers::ReceiverStream::new(from_us))
            .await
            .unwrap()
            .into_inner();
        let first = circuit.message().await.unwrap().expect("Established");
        let Some(usession::from_engine::Message::Established(e)) = first.message else {
            panic!("expected Established, got {:?}", first.message);
        };
        assert_eq!(e.protocol, usession::Protocol::Ax25 as i32);
        to_engine
            .send(usession::Inbound {
                message: Some(usession::inbound::Message::Data(b"text link\r".to_vec())),
            })
            .await
            .unwrap();
        let mut heard = Vec::new();
        while let Some(Ok(msg)) = circuit.next().await {
            if let Some(usession::from_engine::Message::Data(data)) = msg.message {
                heard.extend(data);
            }
        }
        assert!(
            String::from_utf8_lossy(&heard).contains("over ax25"),
            "the caller's text did not arrive: {heard:?}"
        );
    });
    let output = Command::new(env!("CARGO_BIN_EXE_call"))
        .args([
            "N7LEM",
            "--from",
            "VK2DOT",
            "--sessions",
            &b_sessions,
            "--send",
            "over ax25",
            "--seconds",
            "5",
        ])
        .output()
        .expect("run call");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stdout.contains("text link"),
        "the AX.25 call did not get its own session:\nstdout: {stdout}\nstderr: {stderr}\nA:\n{}\nB:\n{}",
        tail(&dir.path().join("a.log")),
        tail(&dir.path().join("b.log"))
    );
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), ax25_server)
            .await
            .expect("the AX.25 listener should finish")
            .unwrap();
    });
}
