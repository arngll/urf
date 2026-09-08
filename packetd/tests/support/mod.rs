// SPDX-License-Identifier: MIT

//! What the integration tests share: processes on the ether, ports,
//! logs, and a client of the session interface.

#![allow(dead_code)]

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use tokio_stream::StreamExt;
use usession::sessions_client::SessionsClient;

/// A spawned child that is killed on drop, so a failing assertion
/// never leaks a live process.
pub struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// Where a test's processes log: gone with the test, unless
/// `UKZA_TEST_LOGS` names a directory to keep the logs under, for
/// reading a whole run after a failure the tail did not explain.
pub struct LogDir {
    path: PathBuf,
    removed_with: Option<tempfile::TempDir>,
}

impl std::ops::Deref for LogDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

pub fn log_dir() -> LogDir {
    match std::env::var_os("UKZA_TEST_LOGS") {
        Some(under) => {
            let path = tempfile::Builder::new()
                .prefix("ukza-")
                .tempdir_in(under)
                .unwrap()
                .keep();
            eprintln!("logs kept under {}", path.display());
            LogDir {
                path,
                removed_with: None,
            }
        }
        None => {
            let dir = tempfile::tempdir().unwrap();
            LogDir {
                path: dir.path().to_owned(),
                removed_with: Some(dir),
            }
        }
    }
}

/// Ask the kernel for `N` distinct free ports.
pub fn free_ports<const N: usize>() -> [u16; N] {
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
pub fn wait_for_port(what: &str, port: u16, timeout: Duration) {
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

pub fn write_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::File::create(&path)
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
    path
}

/// Spawn a program with what it logs kept in `log`, so a failure can
/// say what the program saw.
pub fn spawn(program: &Path, args: &[&str], log: &Path) -> ChildGuard {
    let out = std::fs::File::create(log).unwrap();
    let err = out.try_clone().unwrap();
    ChildGuard(
        Command::new(program)
            .args(args)
            .env("RUST_LOG", "ukza=debug,ether=debug")
            .stdout(out)
            .stderr(err)
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {}: {e}", program.display())),
    )
}

/// A log's text without the colour codes the daemon writes.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\x1b[") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match rest.find('m') {
            Some(end) => rest = &rest[end + 1..],
            None => rest = "",
        }
    }
    out.push_str(rest);
    out
}

/// The last lines of a program's log, for a failure to show.
pub fn tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(40);
    lines[from..].join("\n")
}

/// A client of the session interface at `sessions`.  `connect` is
/// an RPC of the service, so the client is built by hand.
pub async fn client_at(sessions: &str) -> SessionsClient<tonic::transport::Channel> {
    let channel = tonic::transport::Endpoint::from_shared(sessions.to_owned())
        .unwrap()
        .connect()
        .await
        .unwrap();
    SessionsClient::new(channel)
}

pub fn station(call: &str) -> usession::Station {
    let id = protocol::station::Id::try_from(call).unwrap();
    usession::Station {
        callsign: id.callsign().to_string(),
        ssid: u32::from(id.ssid().get()),
    }
}

/// A listener the node at `sessions` has taken, its first circuit
/// not yet accepted.  It is registered before the caller starts, so
/// the call cannot beat it and be refused.
pub struct Listening {
    client: SessionsClient<tonic::transport::Channel>,
    to_engine: tokio::sync::mpsc::Sender<usession::Inbound>,
    from_us: tokio::sync::mpsc::Receiver<usession::Inbound>,
}

/// The circuit a listener took: what the engine said establishing
/// it, its messages, and the way to send on it.
pub struct Taken {
    pub established: usession::Established,
    pub circuit: tonic::Streaming<usession::FromEngine>,
    pub to_engine: tokio::sync::mpsc::Sender<usession::Inbound>,
}

/// Listen as `listen` says on the node at `sessions`.
pub async fn listening(sessions: &str, listen: usession::listen_request::Listen) -> Listening {
    let mut client = client_at(sessions).await;
    let listener = client
        .listen(usession::ListenRequest {
            listen: Some(listen),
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
    Listening {
        client,
        to_engine,
        from_us,
    }
}

/// A NET/ROM listener for `call`, advertised as `alias`.
pub fn netrom_listen(call: &str, alias: &str) -> usession::listen_request::Listen {
    usession::listen_request::Listen::Netrom(usession::NetromListen {
        station: Some(station(call)),
        advertise: vec![usession::Advertisement {
            alias: Some(usession::Alias {
                alias: alias.into(),
            }),
            quality: 255,
        }],
    })
}

impl Listening {
    /// Take the first circuit, once the engine establishes it.
    pub async fn accept(mut self) -> Taken {
        let mut circuit = self
            .client
            .accept(tokio_stream::wrappers::ReceiverStream::new(self.from_us))
            .await
            .unwrap()
            .into_inner();
        let first = circuit.message().await.unwrap().expect("Established");
        let Some(usession::from_engine::Message::Established(established)) = first.message else {
            panic!("expected Established, got {:?}", first.message);
        };
        Taken {
            established,
            circuit,
            to_engine: self.to_engine,
        }
    }
}

impl Taken {
    /// A line of text down the circuit.
    pub async fn say(&mut self, text: &str) {
        self.to_engine
            .send(usession::Inbound {
                message: Some(usession::inbound::Message::Data(
                    format!("{text}\r").into_bytes(),
                )),
            })
            .await
            .unwrap();
    }
}

/// Answer the first circuit `listening` takes with `greeting` and end
/// the request stream at once, as a service that says its piece and
/// hangs up.  The engine owes the greeting to the far end before it
/// takes the link down (ukza-7fy.10, ukza-7fy.11).
pub async fn say_and_hang_up(listening: Listening, greeting: &str) {
    let mut taken = listening.accept().await;
    taken.say(greeting).await;
    drop(taken.to_engine);
    // Read until the engine closes the circuit, so the RPC is not
    // reset before it can.
    while let Some(Ok(_)) = taken.circuit.next().await {}
}

/// Wait for the caller to say something, answer with `greeting`, and
/// end the request stream at once.
///
/// A listener may greet a caller the moment the connection arrives
/// (ukza-7fy.14), but a test about what happens to the greeting wants
/// the caller established first, or a lossy channel will still be
/// retrying its SABM when the link comes down.
pub async fn hear_then_say_and_hang_up(listening: Listening, greeting: &str) {
    let mut taken = listening.accept().await;
    while let Some(Ok(msg)) = taken.circuit.next().await {
        if matches!(msg.message, Some(usession::from_engine::Message::Data(_))) {
            break;
        }
    }
    taken.say(greeting).await;
    drop(taken.to_engine);
    while let Some(Ok(_)) = taken.circuit.next().await {}
}

/// Answer the first NET/ROM circuit `listening` takes with `greeting`,
/// and stay until the caller hangs up.
pub async fn serve_netrom(listening: Listening, greeting: &str, user: &str) {
    serve_circuit(
        listening,
        greeting,
        usession::Protocol::Netrom,
        None,
        Some(station(user)),
    )
    .await;
}

/// Answer the first circuit `listening` takes, which must be over
/// `protocol` on `port` (none for a circuit above the links), with
/// `greeting`, and stay until the caller hangs up.
pub async fn serve_circuit(
    listening: Listening,
    greeting: &str,
    protocol: usession::Protocol,
    port: Option<u32>,
    user: Option<usession::Station>,
) {
    let mut taken = listening.accept().await;
    assert_eq!(taken.established.protocol, protocol as i32);
    assert_eq!(taken.established.port, port);
    assert_eq!(
        taken.established.user, user,
        "the operator behind the circuit"
    );
    taken.say(greeting).await;
    // Stay until the caller hangs up, as a session daemon would: a
    // session that ends brings its circuit down, greeting or not.
    let mut heard = Vec::new();
    while let Some(Ok(msg)) = taken.circuit.next().await {
        if let Some(usession::from_engine::Message::Data(data)) = msg.message {
            heard.extend(data);
        }
    }
    assert!(
        String::from_utf8_lossy(&heard).contains("hello from the caller"),
        "the caller's text did not arrive: {heard:?}"
    );
}
