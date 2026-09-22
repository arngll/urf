// SPDX-License-Identifier: MIT

//! ttylinkd — the station answering a call from a person.
//!
//! Design: [keyboard-to-keyboard](/docs/design/keyboard-to-keyboard.md)
//!
//! A client of the session interface, as noded is.  It registers the
//! talk addresses, takes the circuits that arrive on them, and puts
//! an operator on the far end -- or tells the caller why it cannot,
//! which is the case a caller meets most often.
//!
//! The node knows nothing about it: talk is not a mode, and this
//! answers over whatever protocol the caller reached the station on,
//! because a listener is registered by address and a circuit is a
//! circuit once it is taken.

mod operators;

use std::sync::Arc;

use anyhow::Context;
use bytes::Bytes;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc};

use operators::{Operators, Unanswered};
use usrv::core::engine::{Attached, Listeners};
use usrv::core::session::{Answered, Info, Router};
use usrv::core::transport::Connector;
use usrv::protocol::transport::{Circuit, Received};
use usrv::types::config::ttylinkd::Config;

/// How much a circuit or a terminal holds before it waits.
const QUEUE: usize = 64;

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).context("usage: ttylinkd <config.kdl>")?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let config = Arc::new(usrv::config::parse_kdl_ttylinkd_config(&text)?);

    // The station's one way of setting up logging, so a workspace
    // that unifies features does not end up with two loggers.
    let _telemetry =
        usrv::telemetry::init("ttylinkd", &usrv::types::config::TelemetryConfig::default())?;

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(config))
}

async fn run(config: Arc<Config>) -> anyhow::Result<()> {
    let operators = Operators::new(config.talk.at_once.get());

    let listener = tokio::net::TcpListener::bind(config.talk.operator)
        .await
        .with_context(|| format!("binding {} for operators", config.talk.operator))?;
    let at = listener.local_addr().unwrap_or(config.talk.operator);
    log::info!("ttylinkd is listening for operators on {at}");

    let (monitor, _) = broadcast::channel(usrv::core::monitor::MONITOR_BROADCAST_CAPACITY);
    let (datagrams, _) = broadcast::channel(usrv::core::transport::DATAGRAM_BROADCAST_CAPACITY);
    let attached =
        Attached::attach(&config.daemon, Listeners::at(&config.talk.addresses), monitor, datagrams);
    attached.listen(Arc::new(Talk { config: Arc::clone(&config), operators: operators.clone() }));
    for address in &config.talk.addresses {
        log::info!("ttylinkd answers at {address:?} through {}", config.daemon);
    }

    operator_terminals(listener, operators).await
}

/// Take an operator's terminal and hold it until it goes away.
///
/// A terminal that is not in a conversation is a terminal waiting for
/// one: what it types goes nowhere until a call reaches it.
async fn operator_terminals(
    listener: tokio::net::TcpListener,
    operators: Operators,
) -> anyhow::Result<()> {
    loop {
        let (stream, from) = listener.accept().await?;
        let operators = operators.clone();
        tokio::spawn(async move {
            let (to_terminal, mut out) = mpsc::channel::<Bytes>(QUEUE);
            let id = operators.attach(to_terminal);
            log::info!("operator {id} attached a terminal from {from}");

            let (mut read, mut write) = stream.into_split();
            let _ = write.write_all(b"ttylinkd: waiting for a call.\r\n").await;

            let writing = tokio::spawn(async move {
                while let Some(data) = out.recv().await {
                    if write.write_all(&data).await.is_err() {
                        break;
                    }
                }
            });

            // The terminal is held until the operator drops it; what
            // they type while no call is up is theirs to keep.
            let mut buf = [0u8; 1024];
            loop {
                match read.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Some(talking) = operators.typed(id) {
                            let _ = talking.send(Bytes::copy_from_slice(&buf[..n])).await;
                        }
                    }
                }
            }
            writing.abort();
            operators.detach(id);
            log::info!("operator {id} went away");
        });
    }
}

struct Talk {
    config: Arc<Config>,
    operators: Operators,
}

#[async_trait::async_trait]
impl Router for Talk {
    async fn route(&self, info: Info, circuit: Circuit) -> Answered {
        let who = match info.user {
            Some(user) => user.to_string(),
            None => info.remote.to_string(),
        };
        tokio::spawn(serve(Arc::clone(&self.config), self.operators.clone(), who, circuit));
        Answered::Transfer
    }
}

/// Answer one call: put an operator on it, or say why not.
async fn serve(config: Arc<Config>, operators: Operators, who: String, mut circuit: Circuit) {
    let (id, operator) = match operators.answer() {
        Ok(taken) => taken,
        Err(why) => {
            let said = match why {
                Unanswered::Busy => &config.talk.busy,
                Unanswered::Away => &config.talk.away,
            };
            log::info!("{who}: {why:?}, with {} terminal(s) attached", operators.attached());
            let _ = circuit.send(Bytes::from(format!("{said}\r\n"))).await;
            circuit.disconnect();
            return;
        }
    };

    log::info!("{who} is talking to operator {id}");
    let _ =
        operator.to_terminal.send(Bytes::from(format!("{} {who}\r\n", config.talk.offer))).await;
    let _ = circuit.send(Bytes::from("Go ahead.\r\n")).await;

    operators.talking(id, circuit.sender());

    // From here it is a relay: what the caller sends reaches the
    // terminal, and what the terminal types reaches the caller.
    while let Ok(Received::Data(data)) = circuit.recv().await {
        if operator.to_terminal.send(data).await.is_err() {
            break;
        }
    }

    let _ = operator.to_terminal.send(Bytes::from(format!("*** {who} hung up.\r\n"))).await;
    operators.done(id);
    circuit.disconnect();
    log::info!("{who} hung up on operator {id}");
}
