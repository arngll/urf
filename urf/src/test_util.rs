// SPDX-License-Identifier: ISC

//! Shared test utilities for the urf workspace.
//!
//! Provides common configuration builders and callsign helpers used
//! across crate test suites.  This crate should only ever appear as a
//! `[dev-dependencies]` entry.
//!
//! Each consuming crate builds on these foundations with its own thin
//! wrappers for node creation (`Station::new`, test stores, etc.) that
//! live in crate-local `#[cfg(test)]` modules.

use crate::types::station;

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
/// SQLite stores use `:memory:` for speed and to avoid stray WAL
/// files.  `mail_data_dir` retains its default (`./mail`) but nothing
/// writes there when mail is disabled (the default).  Tests that
/// exercise mail file I/O should set `mail_data_dir` to a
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
    pub tokio::sync::mpsc::Receiver<Result<crate::circuit::Received, crate::circuit::Error>>,
);

#[async_trait::async_trait]
impl crate::circuit::Reader for Scripted {
    async fn recv(&mut self) -> Result<crate::circuit::Received, crate::circuit::Error> {
        self.0.recv().await.unwrap_or(Err(crate::circuit::Error::Disconnected))
    }
}

pub type Script =
    tokio::sync::mpsc::Sender<Result<crate::circuit::Received, crate::circuit::Error>>;

/// A packet that offers the engine's answers a test chooses: the
/// ports it lists, the routes it knows, and where it puts a call.
#[derive(Default)]
pub struct Double {
    pub ports: Vec<(u16, &'static str)>,
    pub routes: Option<crate::types::netrom::routing::Tables>,
    pub answering:
        Option<tokio::sync::mpsc::Sender<(crate::transport::Endpoint, crate::circuit::Circuit)>>,
    pub status: Option<crate::transport::Status>,
}

impl Double {
    /// Three ports and nothing else.
    pub fn offering() -> Self {
        Self { ports: vec![(1, "vhf0"), (2, "vhf1"), (3, "udp0")], ..Self::default() }
    }

    /// Every call is answered by handing its far end to `calls`.
    pub fn answering(
        calls: tokio::sync::mpsc::Sender<(crate::transport::Endpoint, crate::circuit::Circuit)>,
    ) -> Self {
        Self { ports: vec![(1, "vhf0"), (7, "hf0")], answering: Some(calls), ..Self::default() }
    }

    /// The route table given, on the offering's three ports.
    pub fn routing(tables: crate::types::netrom::routing::Tables) -> Self {
        Self { routes: Some(tables), ..Self::offering() }
    }
}

impl Double {
    pub fn protocol(self) -> crate::packet::Protocol {
        let dial = self.answering.map(|calls| -> crate::packet::Dial {
            Box::new(move |endpoint| {
                let calls = calls.clone();
                Box::pin(async move {
                    let (near, far) = crate::circuit::pair(16);
                    calls.send((endpoint, far)).await.expect("the test holds the far end");
                    Ok(crate::transport::Established {
                        id: crate::transport::CircuitId(9),
                        protocol: crate::transport::Protocol::Ax25,
                        port: Some(crate::types::port::Name::parse("vhf0").unwrap()),
                        circuit: near,
                    })
                })
            })
        });
        crate::packet::Protocol::double(crate::packet::Scripted {
            ports: ports_named(&self.ports),
            dial,
            ui: None,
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
    pub messages: crate::store::message::Handle,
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
    let messages = stores.messages.clone();
    let identity = crate::identity::Local::new(crate::identity::store::Handle::in_memory());
    let auth =
        crate::auth::AuthService::new(crate::auth::Config::from(config.as_ref()), identity.clone());
    let station = TestStation {
        my_id: config.station.id,
        config: config.clone(),
        stores,
        messages,
        identity,
        auth,
    };
    (station, tokio_util::sync::CancellationToken::new())
}

fn stored(
    messages: &crate::store::message::Handle,
    delivery: crate::mail::Delivery,
) -> Result<crate::types::message::Id, crate::mail::forward::Rejection> {
    let new = crate::types::message::New {
        msg_type: delivery.msg_type,
        from: delivery.from,
        dst: delivery.dst,
        bid: delivery.bid,
        subject: delivery.subject,
        created: jiff::Timestamp::now(),
        attachments: delivery.attachments.iter().map(crate::mail::Attachment::descriptor).collect(),
        held: false,
    };
    let data: Vec<Vec<u8>> = delivery.attachments.iter().map(|a| a.data.to_vec()).collect();
    let body = String::from_utf8_lossy(&delivery.body).into_owned();
    Ok(messages.create_message_with_attachments(new, &body, &data)?)
}

pub fn forward_for(messages: &crate::store::message::Handle) -> crate::mail::forward::Handle {
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let messages = messages.clone();
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            match command {
                crate::mail::forward::Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(stored(&messages, delivery));
                }
                crate::mail::forward::Command::RoutePending { reply } => {
                    let _ = reply.send(0);
                }
                _ => {}
            }
        }
    });
    crate::mail::forward::Handle::new(tx)
}
