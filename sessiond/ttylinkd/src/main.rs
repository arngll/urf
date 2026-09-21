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

mod config;
mod operators;

use std::sync::Arc;

use anyhow::Context;
use bytes::Bytes;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use config::{Address, Config, Daemon};
use operators::{Operators, Unanswered};

use usession::sessions_client::SessionsClient;
use usession::{
    Ax25Listen, Inbound, ListenRequest, NetromListen, Station, Take, from_engine, inbound,
    listen_request,
};

/// How many calls to keep waiting to be taken on each listener.
const OUTSTANDING: usize = 2;

/// How much a circuit or a terminal holds before it waits.
const QUEUE: usize = 64;

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).context("usage: ttylinkd <config.kdl>")?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let config = Arc::new(Config::parse(&text)?);

    // The station's one way of setting up logging, so a workspace
    // that unifies features does not end up with two loggers.
    let _telemetry =
        usrv::telemetry::init("ttylinkd", &usrv::types::config::TelemetryConfig::default())?;

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(config))
}

async fn run(config: Arc<Config>) -> anyhow::Result<()> {
    let operators = Operators::new(config.at_once);

    let listener = tokio::net::TcpListener::bind(config.operator)
        .await
        .with_context(|| format!("binding {} for operators", config.operator))?;
    let at = listener.local_addr().unwrap_or(config.operator);
    log::info!("ttylinkd is listening for operators on {at}");

    let terminals = tokio::spawn(operator_terminals(listener, operators.clone()));
    let calls = tokio::spawn(answer_calls(Arc::clone(&config), operators));

    tokio::select! {
        ended = terminals => ended?,
        ended = calls => ended?,
    }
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

/// Register the talk addresses and answer what arrives on them.
async fn answer_calls(config: Arc<Config>, operators: Operators) -> anyhow::Result<()> {
    let mut sessions = attach(&config.daemon).await?;

    // An advertised alias reaches a station, so a NET/ROM address
    // advertises the callsign the service answers at.
    let answering_at = config.addresses.iter().find_map(|a| match a {
        Address::Ax25(call) => Some(call.clone()),
        Address::Netrom { .. } => None,
    });

    let mut listeners = Vec::new();
    for address in &config.addresses {
        let request = ListenRequest {
            listen: Some(match address {
                Address::Ax25(call) => listen_request::Listen::Ax25(Ax25Listen {
                    station: Some(station(call)?),
                    ports: Vec::new(),
                }),
                Address::Netrom { alias, quality } => {
                    let at = answering_at.as_deref().context(
                        "a netrom alias advertises a station, so name an ax25 address too",
                    )?;
                    listen_request::Listen::Netrom(NetromListen {
                        station: Some(station(at)?),
                        advertise: vec![usession::Advertisement {
                            alias: Some(usession::Alias { alias: alias.clone() }),
                            quality: u32::from(*quality),
                        }],
                    })
                }
            }),
            backlog: Some(OUTSTANDING as u32),
        };
        let reply = sessions
            .listen(request)
            .await
            .with_context(|| format!("the session daemon will not answer for {address:?}"))?;
        let listener = reply.into_inner().listener;
        log::info!("ttylinkd answers at {address:?} (listener {listener})");
        listeners.push(listener);
    }
    if listeners.is_empty() {
        anyhow::bail!("ttylinkd answers nowhere");
    }

    let mut taking = tokio::task::JoinSet::new();
    for listener in &listeners {
        for _ in 0..OUTSTANDING {
            taking.spawn(take(sessions.clone(), *listener));
        }
    }

    while let Some(joined) = taking.join_next().await {
        let (listener, call) = joined??;
        taking.spawn(take(sessions.clone(), listener));
        tokio::spawn(serve(Arc::clone(&config), operators.clone(), call));
    }
    anyhow::bail!("the session daemon stopped answering")
}

/// A call taken from a listener: who called, and the stream each way.
struct Call {
    who: String,
    to_caller: mpsc::Sender<Bytes>,
    from_caller: tonic::Streaming<usession::FromEngine>,
}

async fn take(
    mut sessions: SessionsClient<tonic::transport::Channel>,
    listener: u64,
) -> anyhow::Result<(u64, Call)> {
    let (to_caller, rx) = mpsc::channel::<Bytes>(QUEUE);
    let first = Inbound { message: Some(inbound::Message::Take(Take { listener })) };
    let mut stream =
        sessions.accept(requests(first, rx)).await.context("taking a call")?.into_inner();

    let established = match stream.message().await? {
        Some(usession::FromEngine { message: Some(from_engine::Message::Established(e)) }) => e,
        other => anyhow::bail!("the daemon answered a take with {other:?}"),
    };
    let who = caller(&established);

    Ok((listener, Call { who, to_caller, from_caller: stream }))
}

/// How a station is written: the callsign, with its SSID when it has
/// one.
fn named(s: &Station) -> String {
    if s.ssid == 0 { s.callsign.clone() } else { format!("{}-{}", s.callsign, s.ssid) }
}

/// Who is calling, for the offer an operator answers.
///
/// The user is the operator behind a circuit where the protocol names
/// one apart from its addresses, and it is unset on an AX.25 link,
/// "whose remote is the operator" (session.proto).  Keyboard to
/// keyboard is mostly AX.25, so reading the user alone made every
/// caller "a caller" (usrv-vpx).
fn caller(established: &usession::Established) -> String {
    if let Some(user) = established.user.as_ref() {
        return named(user);
    }
    match established.remote.as_ref().and_then(|a| a.address.as_ref()) {
        Some(usession::address::Address::Station(s)) => named(s),
        Some(usession::address::Address::X121(x)) => x.address.clone(),
        Some(usession::address::Address::Socket(s)) => s.address.clone(),
        None => "a caller".to_owned(),
    }
}

/// Answer one call: put an operator on it, or say why not.
async fn serve(config: Arc<Config>, operators: Operators, mut call: Call) {
    let (id, operator) = match operators.answer() {
        Ok(taken) => taken,
        Err(why) => {
            let said = match why {
                Unanswered::Busy => &config.busy,
                Unanswered::Away => &config.away,
            };
            log::info!("{}: {why:?}, with {} terminal(s) attached", call.who, operators.attached());
            let _ = call.to_caller.send(Bytes::from(format!("{said}\r\n"))).await;
            return;
        }
    };

    log::info!("{} is talking to operator {id}", call.who);
    let _ =
        operator.to_terminal.send(Bytes::from(format!("{} {}\r\n", config.offer, call.who))).await;
    let _ = call.to_caller.send(Bytes::from("Go ahead.\r\n")).await;

    operators.talking(id, call.to_caller.clone());

    // From here it is a relay: what the caller sends reaches the
    // terminal, and what the terminal types reaches the caller.
    while let Ok(Some(message)) = call.from_caller.message().await {
        match message.message {
            Some(from_engine::Message::Data(data)) => {
                if operator.to_terminal.send(Bytes::from(data)).await.is_err() {
                    break;
                }
            }
            Some(from_engine::Message::Close(_) | from_engine::Message::Reset(_)) | None => break,
            Some(_) => {}
        }
    }

    let _ = operator.to_terminal.send(Bytes::from(format!("*** {} hung up.\r\n", call.who))).await;
    operators.done(id);
    log::info!("{} hung up on operator {id}", call.who);
}

/// The stream of messages a taken circuit sends the daemon.
fn requests(
    first: Inbound,
    mut rx: mpsc::Receiver<Bytes>,
) -> impl tokio_stream::Stream<Item = Inbound> + Send + 'static {
    let (tx, out) = mpsc::channel(QUEUE);
    tokio::spawn(async move {
        if tx.send(first).await.is_err() {
            return;
        }
        while let Some(data) = rx.recv().await {
            let message = Inbound { message: Some(inbound::Message::Data(data.into())) };
            if tx.send(message).await.is_err() {
                return;
            }
        }
        let _ = tx
            .send(Inbound { message: Some(inbound::Message::Disconnect(usession::Disconnect {})) })
            .await;
    });
    ReceiverStream::new(out)
}

/// Dial the session interface.
async fn attach(daemon: &Daemon) -> anyhow::Result<SessionsClient<tonic::transport::Channel>> {
    match daemon {
        Daemon::Url(url) => {
            let channel = tonic::transport::Endpoint::from_shared(url.clone())?
                .connect()
                .await
                .with_context(|| format!("connecting to {url}"))?;
            Ok(SessionsClient::new(channel))
        }
        Daemon::Unix(path) => {
            let path = path.clone();
            let channel = tonic::transport::Endpoint::try_from("http://[::]:50051")?
                .connect_with_connector(tower::service_fn(move |_| {
                    let path = path.clone();
                    async move {
                        let stream = tokio::net::UnixStream::connect(path).await?;
                        Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(stream))
                    }
                }))
                .await
                .context("connecting to the session socket")?;
            Ok(SessionsClient::new(channel))
        }
    }
}

/// A callsign as the interface names a station.
fn station(text: &str) -> anyhow::Result<Station> {
    let (callsign, ssid) = match text.split_once('-') {
        Some((call, ssid)) => (call, ssid.parse::<u32>().context("the SSID is 0-15")?),
        None => (text, 0),
    };
    Ok(Station { callsign: callsign.to_ascii_uppercase(), ssid })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_station_is_a_callsign_and_an_ssid() {
        assert_eq!(station("kz2x-4").unwrap(), Station { callsign: "KZ2X".to_owned(), ssid: 4 });
        assert_eq!(station("KZ2X").unwrap(), Station { callsign: "KZ2X".to_owned(), ssid: 0 });
    }
}
