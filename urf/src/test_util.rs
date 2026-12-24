// SPDX-License-Identifier: ISC

//! Shared test utilities for the urf workspace.
//!
//! Provides common configuration builders and callsign helpers used across
//! crate test suites.  A crate should enable it (feature `test-util`) only
//! in its `[dev-dependencies]`.
//!
//! Each crate that uses these adds its own thin wrappers (node creation,
//! test stores, etc.) in crate-local `#[cfg(test)]` modules.

use crate::types::station;

pub mod serving;

/// Default test callsign.
const TEST_CALL: &str = "N7LEM";

/// Return the default test callsign as a parsed [`station::Id`].
pub fn test_call() -> station::Id {
    station::Id::parse(TEST_CALL).unwrap()
}

pub fn who(text: &str) -> station::Callsign {
    station::Callsign::of(text).unwrap()
}

pub fn password_hash() -> crate::identity::Params {
    crate::identity::Params::new(8, 1, 1, None).unwrap()
}

pub fn seeded_identity(seed: u64) -> crate::identity::Local {
    use rand::SeedableRng;
    crate::identity::Local::with_rng(
        crate::identity::store::Handle::in_memory(),
        rand::rngs::StdRng::seed_from_u64(seed),
    )
}

/// Build a minimal [`crate::config::Config`] with in-memory SQLite databases.
///
/// SQLite stores use `:memory:` for speed and to avoid stray WAL files.
/// Mail is disabled by default.  Tests that exercise mail file I/O should
/// set the mail `data_dir`, which defaults to `./mail`, to a
/// `TempDir`-backed path.
pub fn test_config() -> crate::config::Config {
    let mut sc = crate::config::Config::new(crate::config::StationConfig::new(test_call()));
    sc.storage.sqlite_data_dir = ":memory:".into();
    sc
}

/// Build a [`crate::config::Config`] with mail (BBS) enabled.
pub fn test_config_with_bbs() -> crate::config::Config {
    let mut config = test_config();
    config.services.get_or_insert_with(Default::default).bbs =
        Some(crate::config::MailConfig::default());
    config
}

pub fn station(to: &str, at: &str) -> crate::types::message::Destination {
    crate::types::message::Destination::Station {
        to: to.into(),
        at: crate::types::message::At::new(at),
    }
}

pub fn header(
    id: u32,
    msg_type: crate::types::message::Type,
    from: &str,
    to: &str,
    subject: &str,
    created: jiff::Timestamp,
) -> crate::types::message::Header {
    let id = crate::types::message::Id(id);
    crate::types::message::Header {
        id,
        msg_type,
        from: from.into(),
        dst: station(to, ""),
        bid: crate::types::message::Bid::assigned(id, &test_call()),
        subject: subject.into(),
        body_length: 0,
        created,
        read_at: None,
        forwarded_at: None,
        attachments: Vec::new(),
        killed: false,
        held: false,
        delivered: false,
    }
}

pub fn new_message(
    msg_type: crate::types::message::Type,
    from: &str,
    to: &str,
    subject: &str,
    created: jiff::Timestamp,
) -> crate::types::message::New {
    crate::types::message::New {
        msg_type,
        from: from.into(),
        dst: station(to, ""),
        subject: subject.into(),
        created,
        ..Default::default()
    }
}

pub struct Scripted(
    pub tokio::sync::mpsc::Receiver<Result<crate::types::circuit::Received, crate::circuit::Error>>,
);

#[async_trait::async_trait]
impl crate::circuit::Reader for Scripted {
    async fn recv(&mut self) -> Result<crate::types::circuit::Received, crate::circuit::Error> {
        self.0.recv().await.unwrap_or(Err(crate::circuit::Error::Disconnected))
    }
}

pub type Script =
    tokio::sync::mpsc::Sender<Result<crate::types::circuit::Received, crate::circuit::Error>>;

/// A stand-in for packetd whose answers a test chooses: the ports it
/// lists, the routes it knows, and where it connects a call.
#[derive(Default)]
pub struct Double {
    pub ports: Vec<(u16, &'static str)>,
    pub routes: Option<crate::types::netrom::routing::Tables>,
    pub answering:
        Option<tokio::sync::mpsc::Sender<(crate::transport::Endpoint, crate::circuit::Circuit)>>,
    pub ui: Option<tokio::sync::mpsc::UnboundedSender<crate::packetd::SentUi>>,
    pub status: Option<crate::transport::Status>,
}

impl Double {
    /// A double with three ports and nothing else.
    pub fn offering() -> Self {
        Self { ports: vec![(1, "vhf0"), (2, "vhf1"), (3, "udp0")], ..Self::default() }
    }

    /// A double that answers every call by sending its far end to `calls`.
    pub fn answering(
        calls: tokio::sync::mpsc::Sender<(crate::transport::Endpoint, crate::circuit::Circuit)>,
    ) -> Self {
        Self { ports: vec![(1, "vhf0"), (7, "hf0")], answering: Some(calls), ..Self::default() }
    }

    /// A double with the given route table and the ports of
    /// [`offering`](Self::offering).
    pub fn routing(tables: crate::types::netrom::routing::Tables) -> Self {
        Self { routes: Some(tables), ..Self::offering() }
    }
}

impl Double {
    pub fn protocol(self) -> crate::packetd::Protocol {
        let dial = self.answering.map(|calls| -> crate::packetd::Dial {
            Box::new(move |endpoint| {
                let calls = calls.clone();
                Box::pin(async move {
                    let (near, far) = crate::circuit::pair(16);
                    let (protocol, port) = (endpoint.protocol(), endpoint.port());
                    calls.send((endpoint, far)).await.expect("the test holds the far end");
                    Ok(crate::session::Established {
                        id: crate::transport::CircuitId(9),
                        protocol,
                        port,
                        circuit: near,
                    })
                })
            })
        });
        crate::packetd::Protocol::double(crate::packetd::Scripted {
            ports: ports_named(&self.ports),
            dial,
            ui: self.ui,
            routes: self.routes,
            status: self.status,
        })
    }
}

pub fn ports_named(
    ports: &[(u16, &str)],
) -> std::collections::BTreeMap<crate::types::port::Num, crate::transport::Port> {
    ports
        .iter()
        .map(|&(num, name)| {
            let num = crate::types::port::Num::new(num).expect("a port number");
            (
                num,
                crate::transport::Port {
                    num,
                    name: crate::types::port::Name::parse(name).unwrap(),
                },
            )
        })
        .collect()
}

pub struct TestStation {
    pub my_id: crate::types::station::Id,
    pub config: std::sync::Arc<crate::config::Config>,
    pub stores: crate::store::Stores,
    pub identity: crate::identity::Local,
    pub auth: crate::auth::AuthService,
}

pub fn spawn_station() -> (TestStation, tokio_util::sync::CancellationToken) {
    spawn_station_with_config(crate::test_util::test_config())
}

pub fn spawn_station_with_config(
    config: crate::config::Config,
) -> (TestStation, tokio_util::sync::CancellationToken) {
    let config = std::sync::Arc::new(config);
    let stores = crate::store::open_stores(&config).expect("open test stores");
    let identity = crate::identity::Local::new(crate::identity::store::Handle::in_memory());
    let auth =
        crate::auth::AuthService::new(crate::auth::Config::from(config.as_ref()), identity.clone());
    let station =
        TestStation { my_id: config.station.id, config: config.clone(), stores, identity, auth };
    (station, tokio_util::sync::CancellationToken::new())
}

pub const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_700_000_000, 0);

pub fn abtp_key() -> crate::types::abtp::Key {
    crate::types::abtp::Key::from([0xAA; 32])
}

pub fn tx_entry(msg_id: u32, bid: &str, to: &str, body: &[u8]) -> crate::mail::session::TxEntry {
    use crate::mail::fbb::proposal;
    use crate::types::message;
    crate::mail::session::TxEntry {
        proposal: proposal::Message {
            format: proposal::Kind::Binary,
            header: proposal::Header {
                msg_type: message::Type::Personal,
                from: TEST_CALL.into(),
                to: to.into(),
                at_bbs: message::At::new("NOAM"),
                bid: message::Bid::new(bid).expect("a test BID is not blank"),
            },
            size: body.len(),
        },
        msg_id: message::Id(msg_id),
        body: body.to_vec(),
        created: NOW,
        subject: String::new(),
    }
}

#[derive(Debug, Default)]
pub struct Recorded {
    pub delivered: Vec<crate::mail::Delivery>,
    pub confirmed: Vec<(crate::types::message::Id, station::Id)>,
}

impl Recorded {
    pub fn bids(&self) -> Vec<String> {
        self.delivered
            .iter()
            .map(|delivery| delivery.bid.as_ref().map_or_else(String::new, ToString::to_string))
            .collect()
    }
}

pub fn recording_forward(
    offer: Option<&'static str>,
    mut store: impl FnMut(
        &crate::mail::Delivery,
    ) -> Result<crate::types::message::Id, crate::mail::forward::Rejection>
    + Send
    + 'static,
) -> (crate::mail::forward::Handle, tokio::task::JoinHandle<Recorded>) {
    use crate::mail::fbb::proposal::Disposition;
    use crate::mail::forward::Command;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let recorder = tokio::spawn(async move {
        let mut recorded = Recorded::default();
        while let Some(command) = rx.recv().await {
            match command {
                Command::Offer { reply, .. } => {
                    let _ =
                        reply.send(offer.and_then(crate::mail::fbb::sid::parse_sid).map(|sid| {
                            crate::mail::fbb::sid::Offer {
                                sid,
                                open_for: std::time::Duration::from_secs(120),
                            }
                        }));
                }
                Command::Dispositions { proposals, reply } => {
                    let _ = reply.send(vec![Disposition::Accept; proposals.len()]);
                }
                Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(store(&delivery));
                    recorded.delivered.push(delivery);
                }
                Command::ConfirmSent { msg_id, remote } => {
                    recorded.confirmed.push((msg_id, remote))
                }
                Command::TxQueue { reply, .. } => {
                    let _ = reply.send(Ok(Vec::new()));
                }
                Command::Partner { reply, .. } => {
                    let _ = reply.send(Ok(None));
                }
                Command::RoutePending { reply } => {
                    let _ = reply.send(0);
                }
                Command::Reached { .. } => {}
                Command::SessionEnded { reply, .. } => {
                    let _ = reply.send(());
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        recorded
    });
    (crate::mail::forward::Handle::new(tx), recorder)
}

pub async fn serve_station(
    router: tonic::transport::server::Router,
    socket: std::os::unix::net::UnixStream,
) {
    socket.set_nonblocking(true).expect("a nonblocking socket");
    let socket = tokio::net::UnixStream::from_std(socket).expect("a tokio socket");
    let _ = router
        .serve_with_incoming(tokio_stream::StreamExt::chain(
            tokio_stream::once(Ok::<_, std::io::Error>(socket)),
            tokio_stream::pending(),
        ))
        .await;
}

pub async fn station_socket(router: tonic::transport::server::Router) -> crate::station::Socket {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
    tokio::spawn(serve_station(router, ours));
    crate::station::Socket::over(theirs.into()).await.expect("the station socket")
}

pub mod netns {
    use std::process::Command;

    const INSIDE: &str = "URF_IN_USER_NETNS";

    pub fn inside(test: &str) -> bool {
        if std::env::var_os(INSIDE).is_some() {
            return true;
        }
        let me = std::env::current_exe().expect("the test binary");
        let status = Command::new("unshare")
            .args(["--user", "--map-root-user", "--net", "--"])
            .arg(me)
            .args([test, "--exact", "--ignored", "--nocapture"])
            .env(INSIDE, "1")
            .status()
            .expect("unshare runs");
        assert!(status.success(), "{test} in a user and network namespace: {status}");
        false
    }
}
