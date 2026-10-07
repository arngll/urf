// SPDX-License-Identifier: ISC

//! ttylinkd — the station answering a call from a person.
//!
//! Design: [keyboard-to-keyboard](/docs/sessiond/design/keyboard-to-keyboard.md)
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

mod login;
mod operators;

use std::sync::Arc;

use anyhow::Context;
use bytes::Bytes;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{broadcast, mpsc};

use login::Refused;
use operators::{Answered as Taken, Operators, Unanswered};
use urf::circuit::{Circuit, Received};
use urf::engine::{Attached, Listeners};
use urf::identity;
use urf::transport::{Address, Connector};
use urf::transport::{Answered, Info, Router};
use urf::types::config::ttylinkd::Config;
use urf::types::station;

/// How much a circuit or a terminal holds before it waits.
const QUEUE: usize = 64;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let signals =
        urf::shutdown::Signals::register().context("Failed to install signal handlers")?;
    let path = std::env::args().nth(1).context("usage: ttylinkd <config.kdl>")?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let config = Arc::new(urf::config::parse_kdl_ttylinkd_config(&text)?);

    // The station's one way of setting up logging, so a workspace
    // that unifies features does not end up with two loggers.
    let _telemetry =
        urf::telemetry::init("ttylinkd", &urf::types::config::TelemetryConfig::default())?;

    let serving = answer(config).await?;
    tokio::select! {
        biased;
        () = signals.received() => log::info!("Shutdown signal received"),
        served = serving => return served,
    }
    log::info!("Shutdown complete.");
    Ok(())
}

async fn answer(config: Arc<Config>) -> anyhow::Result<impl Future<Output = anyhow::Result<()>>> {
    let operators = Operators::spawn(config.talk.at_once);
    let identities = identity::store::Handle::open(&config.talk.operator.identity)
        .with_context(|| format!("opening {}", config.talk.operator.identity.display()))?;
    let identity = identity::Local::new(identities);

    let listener = tokio::net::TcpListener::bind(config.talk.operator.address)
        .await
        .with_context(|| format!("binding {} for operators", config.talk.operator.address))?;
    let at = listener.local_addr().unwrap_or(config.talk.operator.address);
    log::info!("ttylinkd is listening for operators on {at}");

    let (monitor, _) = broadcast::channel(urf::monitor::MONITOR_BROADCAST_CAPACITY);
    let (datagrams, _) = broadcast::channel(urf::transport::DATAGRAM_BROADCAST_CAPACITY);
    let attached =
        Attached::attach(&config.daemon, Listeners::at(&config.talk.addresses), monitor, datagrams);
    attached.listen(Arc::new(Talk { config: Arc::clone(&config), operators: operators.clone() }));
    for address in &config.talk.addresses {
        log::info!("ttylinkd answers at {address} through {}", config.daemon);
    }

    Ok(async move {
        let _attached = attached;
        operator_terminals(listener, operators, identity, config).await
    })
}

/// Take an operator's terminal and hold it until it goes away.
///
/// A terminal that is not in a conversation is a terminal waiting for
/// one: what it types goes nowhere until a call reaches it.
async fn operator_terminals(
    listener: tokio::net::TcpListener,
    operators: Operators,
    identity: identity::Local,
    config: Arc<Config>,
) -> anyhow::Result<()> {
    loop {
        let (stream, from) = listener.accept().await?;
        let operators = operators.clone();
        let identity = identity.clone();
        let config = Arc::clone(&config);
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut read = BufReader::new(read);
            let who = match login(&mut read, &mut write, &config.talk.operator.callsigns, &identity)
                .await
            {
                Ok(who) => who,
                Err(refused) => {
                    log::info!("a terminal from {from} was refused: {refused}");
                    let _ = write.write_all(format!("ttylinkd: {refused}.\r\n").as_bytes()).await;
                    return;
                }
            };
            log::info!("operator {who} logged in from {from}");
            operator_session(read, write, operators, who).await;
        });
    }
}

async fn operator_session<R, W>(
    mut read: R,
    mut write: W,
    operators: Operators,
    who: station::Callsign,
) where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (to_terminal, mut out) = mpsc::channel::<Bytes>(QUEUE);
    let Some(id) = operators.attach(who.clone(), to_terminal).await else {
        log::error!("operator {who}: no operators task to hold the terminal");
        let _ = write.write_all(b"ttylinkd: the station is shutting down.\r\n").await;
        return;
    };
    log::info!("operator {who} ({id}) attached a terminal");
    let _ = write.write_all(format!("ttylinkd: {who}, waiting for a call.\r\n").as_bytes()).await;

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
                if let Some(talking) = operators.typed(id).await {
                    let _ = talking.send(Bytes::copy_from_slice(&buf[..n])).await;
                }
            }
        }
    }
    writing.abort();
    operators.detach(id).await;
    log::info!("operator {who} ({id}) went away");
}

async fn login(
    read: &mut BufReader<OwnedReadHalf>,
    write: &mut OwnedWriteHalf,
    operators: &[station::Callsign],
    identity: &identity::Local,
) -> Result<station::Callsign, Refused> {
    let mut line = String::new();
    let mut asked = async |prompt: &str, line: &mut String| -> Result<(), Refused> {
        line.clear();
        write.write_all(prompt.as_bytes()).await.map_err(|_| Refused::Failed)?;
        match read.read_line(line).await {
            Ok(n) if n > 0 => Ok(()),
            _ => Err(Refused::Failed),
        }
    };
    asked("callsign: ", &mut line).await?;
    let who = login::operator(operators, &line)?;
    asked("password: ", &mut line).await?;
    let verified =
        identity.verify(&who, line.trim_end_matches(['\r', '\n'])).await.map_err(|e| {
            log::error!("verifying {who}: {e}");
            Refused::Failed
        })?;
    login::proven(verified)?;
    Ok(who)
}

struct Talk {
    config: Arc<Config>,
    operators: Operators,
}

#[async_trait::async_trait]
impl Router for Talk {
    async fn route(&self, info: Info, circuit: Circuit) -> Answered {
        let caller = Caller { who: info.user.map_or(info.remote, Address::Station) };
        tokio::spawn(serve(Arc::clone(&self.config), self.operators.clone(), caller, circuit));
        Answered::Transfer
    }
}

struct Caller {
    who: Address,
}

/// Answer one call: put an operator on it, or say why not.
async fn serve(config: Arc<Config>, operators: Operators, caller: Caller, mut circuit: Circuit) {
    let who = caller.who;
    let Taken { id, who: operator, to_terminal } = match operators.answer(circuit.sender()).await {
        Ok(taken) => taken,
        Err(why) => {
            let said = match why {
                Unanswered::Busy => &config.talk.busy,
                Unanswered::Away => &config.talk.away,
            };
            log::info!("{who}: {why:?}, with {} terminal(s) attached", operators.attached().await);
            let _ = circuit.send(Bytes::from(format!("{said}\r\n"))).await;
            circuit.disconnect();
            return;
        }
    };

    log::info!("{who} is talking to operator {operator} ({id})");
    let _ = to_terminal.send(Bytes::from(format!("{} {who}\r\n", config.talk.offer))).await;
    let _ = circuit.send(Bytes::from(format!("{operator} here.  Go ahead.\r\n"))).await;

    // From here it is a relay: what the caller sends reaches the
    // terminal, and what the terminal types reaches the caller.
    while let Ok(Received::Data(data)) = circuit.recv().await {
        if to_terminal.send(data).await.is_err() {
            break;
        }
    }

    let _ = to_terminal.send(Bytes::from(format!("*** {who} hung up.\r\n"))).await;
    operators.done(id).await;
    circuit.disconnect();
    log::info!("{who} hung up on operator {operator} ({id})");
}
