// SPDX-License-Identifier: MIT

//! convers — the NOS and JNOS conference, beside the chat we have.
//!
//! Design: [convers](/docs/design/convers.md)
//!
//! A client of the session interface, as ttylinkd and noded are: it
//! registers its addresses, takes the circuits that arrive, and
//! serves the conference over them.  A host link is a circuit like
//! any other, told apart by the two bytes no terminal sends.

mod conference;
mod config;
mod wire;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Context;
use bytes::Bytes;
use tokio::sync::{Mutex, mpsc};
use tokio_stream::wrappers::ReceiverStream;

use conference::{Conference, Id, Say};
use config::{Address, Config};
use wire::Host;

use usession::sessions_client::SessionsClient;
use usession::{
    Ax25Listen, Inbound, ListenRequest, NetromListen, Outbound, Station, Take, from_engine,
    inbound, listen_request, outbound,
};

/// How many calls to keep waiting on each listener.
const OUTSTANDING: usize = 2;

/// How much a circuit holds before it waits.
const QUEUE: usize = 64;

/// Everyone the conference can reach: callers and linked hosts.
#[derive(Default)]
struct Reach {
    callers: BTreeMap<Id, mpsc::Sender<Bytes>>,
    hosts: BTreeMap<Id, mpsc::Sender<Bytes>>,
}

struct Station_ {
    conference: Mutex<Conference>,
    reach: Mutex<Reach>,
}

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).context("usage: convers <config.kdl>")?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let config = Arc::new(Config::parse(&text)?);

    let _telemetry = usrv::telemetry::init(&usrv::types::config::TelemetryConfig::default())?;

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(config))
}

async fn run(config: Arc<Config>) -> anyhow::Result<()> {
    let station = Arc::new(Station_ {
        conference: Mutex::new(Conference::new(&config.host, config.channels.clone())),
        reach: Mutex::new(Reach::default()),
    });

    let mut sessions = attach(&config).await?;

    let answering_at = config.addresses.iter().find_map(|a| match a {
        Address::Ax25(call) => Some(call.clone()),
        Address::Netrom { .. } => None,
    });

    let mut listeners = Vec::new();
    for address in &config.addresses {
        let request = ListenRequest {
            listen: Some(match address {
                Address::Ax25(call) => listen_request::Listen::Ax25(Ax25Listen {
                    station: Some(station_of(call)?),
                    ports: Vec::new(),
                }),
                Address::Netrom { alias, quality } => {
                    let at = answering_at
                        .as_deref()
                        .context("a netrom alias advertises a station, so name an ax25 one too")?;
                    listen_request::Listen::Netrom(NetromListen {
                        station: Some(station_of(at)?),
                        advertise: vec![usession::Advertisement {
                            alias: Some(usession::Alias { alias: alias.clone() }),
                            quality: u32::from(*quality),
                        }],
                    })
                }
            }),
            backlog: Some(OUTSTANDING as u32),
        };
        let listener = sessions
            .listen(request)
            .await
            .with_context(|| format!("the session daemon will not answer for {address:?}"))?
            .into_inner()
            .listener;
        log::info!("convers answers at {address:?} (listener {listener})");
        listeners.push(listener);
    }

    let mut taking = tokio::task::JoinSet::new();
    for listener in &listeners {
        for _ in 0..OUTSTANDING {
            taking.spawn(take(sessions.clone(), *listener));
        }
    }

    // Links get names below the callers, which start after them.
    let mut next: Id = 0;
    for to in &config.links {
        next += 1;
        tokio::spawn(link(
            Arc::clone(&station),
            sessions.clone(),
            to.clone(),
            config.host.clone(),
            next,
        ));
    }

    while let Some(joined) = taking.join_next().await {
        let (listener, to_caller, stream) = joined??;
        taking.spawn(take(sessions.clone(), listener));
        next += 1;
        tokio::spawn(serve(Arc::clone(&station), next, to_caller, stream));
    }
    anyhow::bail!("the session daemon stopped answering")
}

/// Serve one circuit: a caller, or another host once it says so.
async fn serve(
    station: Arc<Station_>,
    id: Id,
    to_them: mpsc::Sender<Bytes>,
    mut stream: tonic::Streaming<usession::FromEngine>,
) {
    station.reach.lock().await.callers.insert(id, to_them);
    let said = station.conference.lock().await.arrived(id);
    deliver(&station, said, None).await;

    pump(&station, id, &mut stream).await;
    finish(&station, id).await;
}

/// Read a circuit a line at a time until it ends.
///
/// The same loop for a caller and for a host: what tells them apart
/// is the two bytes at the head of a line, and a circuit that sends
/// them is moved from the callers to the hosts where it stands.
async fn pump(
    station: &Arc<Station_>,
    id: Id,
    stream: &mut tonic::Streaming<usession::FromEngine>,
) {
    let mut line = Vec::new();
    while let Ok(Some(message)) = stream.message().await {
        let Some(from_engine::Message::Data(data)) = message.message else {
            break;
        };
        line.extend_from_slice(&data);
        while let Some(end) = line.iter().position(|&b| b == b'\r' || b == b'\n') {
            let whole: Vec<u8> = line.drain(..=end).collect();
            let whole = &whole[..end];
            if whole.is_empty() {
                continue;
            }
            let said = match wire::host(whole) {
                Some(message) => {
                    let mut reach = station.reach.lock().await;
                    if let Some(theirs) = reach.callers.remove(&id) {
                        log::info!("circuit {id} is another host");
                        reach.hosts.insert(id, theirs);
                    }
                    drop(reach);
                    station.conference.lock().await.told(message)
                }
                None => {
                    let text = String::from_utf8_lossy(whole).into_owned();
                    station.conference.lock().await.typed(id, &text)
                }
            };
            if deliver(station, said, Some(id)).await {
                return;
            }
        }
    }
}

/// Keep a link to another host up, opening it again when it is lost.
///
/// A link is a circuit like any other; what makes it a host link is
/// the greeting it opens with.  The far end learns we are a host
/// from that, and we learn the same from theirs.
async fn link(
    station: Arc<Station_>,
    mut sessions: SessionsClient<tonic::transport::Channel>,
    link: config::Link,
    host: String,
    id: Id,
) {
    loop {
        match open(&mut sessions, &link, &host, &station, id).await {
            Ok(()) => log::info!("the link to {} ended", link.dst),
            Err(e) => log::warn!("the link to {} is not up: {e}", link.dst),
        }
        station.reach.lock().await.hosts.remove(&id);
        let said = station.conference.lock().await.unlinked(&link.dst);
        deliver(&station, said, Some(id)).await;
        tokio::time::sleep(RELINK).await;
    }
}

/// How long to wait before opening a link again.
const RELINK: std::time::Duration = std::time::Duration::from_secs(30);

async fn open(
    sessions: &mut SessionsClient<tonic::transport::Channel>,
    to: &config::Link,
    host: &str,
    station: &Arc<Station_>,
    id: Id,
) -> anyhow::Result<()> {
    let (to_host, rx) = mpsc::channel::<Bytes>(QUEUE);
    let first = Outbound {
        message: Some(outbound::Message::Endpoint(usession::Endpoint {
            endpoint: Some(usession::endpoint::Endpoint::Netrom(usession::NetromEndpoint {
                dst: Some(station_of(&to.dst)?),
                user: Some(station_of(&to.user)?),
            })),
        })),
    };
    let mut stream = sessions
        .connect(outbounds(first, rx))
        .await
        .with_context(|| format!("opening a link to {}", to.dst))?
        .into_inner();

    match stream.message().await? {
        Some(usession::FromEngine { message: Some(from_engine::Message::Established(_)) }) => {}
        other => anyhow::bail!("the daemon answered a connect with {other:?}"),
    }
    log::info!("linked to {}", to.dst);

    // The greeting is what says we are a host and not a person.
    let hello = Host::Hello { name: host.to_owned(), revision: "1.0".to_owned() };
    to_host.send(Bytes::from(hello.encode())).await?;
    station.reach.lock().await.hosts.insert(id, to_host);

    pump(station, id, &mut stream).await;
    Ok(())
}

/// The stream of messages an outbound circuit sends the daemon.
fn outbounds(
    first: Outbound,
    mut rx: mpsc::Receiver<Bytes>,
) -> impl tokio_stream::Stream<Item = Outbound> + Send + 'static {
    let (tx, out) = mpsc::channel(QUEUE);
    tokio::spawn(async move {
        if tx.send(first).await.is_err() {
            return;
        }
        while let Some(data) = rx.recv().await {
            let message = Outbound { message: Some(outbound::Message::Data(data.into())) };
            if tx.send(message).await.is_err() {
                return;
            }
        }
        let _ = tx
            .send(Outbound {
                message: Some(outbound::Message::Disconnect(usession::Disconnect {})),
            })
            .await;
    });
    ReceiverStream::new(out)
}

/// A circuit ended.
async fn finish(station: &Arc<Station_>, id: Id) {
    let said = station.conference.lock().await.left(id);
    deliver(station, said, Some(id)).await;
    let mut reach = station.reach.lock().await;
    reach.callers.remove(&id);
    reach.hosts.remove(&id);
}

/// Say what the conference wants said.  True when this caller is done.
async fn deliver(station: &Arc<Station_>, said: Vec<Say>, from: Option<Id>) -> bool {
    let mut done = false;
    for one in said {
        match one {
            Say::To(id, text) => {
                let to = station.reach.lock().await.callers.get(&id).cloned();
                if let Some(to) = to {
                    let _ = to.send(Bytes::from(crlf(&text))).await;
                }
            }
            Say::Channel(channel, except, text) => {
                let on = station.conference.lock().await.on(channel);
                let reach = station.reach.lock().await;
                for id in on.into_iter().filter(|id| Some(*id) != except) {
                    if let Some(to) = reach.callers.get(&id) {
                        let _ = to.send(Bytes::from(crlf(&text))).await;
                    }
                }
            }
            Say::Hosts(message) => {
                let reach = station.reach.lock().await;
                let line = message.encode();
                for (id, to) in reach.hosts.iter().filter(|(id, _)| Some(**id) != from) {
                    let _ = to.send(Bytes::from(line.clone())).await;
                    log::debug!("told host {id}: {}", String::from_utf8_lossy(&line).trim_end());
                }
            }
            Say::Close(id) if Some(id) == from => done = true,
            Say::Close(_) => {}
        }
    }
    done
}

/// What a terminal expects at the end of a line.
fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n")
}

async fn take(
    mut sessions: SessionsClient<tonic::transport::Channel>,
    listener: u64,
) -> anyhow::Result<(u64, mpsc::Sender<Bytes>, tonic::Streaming<usession::FromEngine>)> {
    let (to_them, rx) = mpsc::channel::<Bytes>(QUEUE);
    let first = Inbound { message: Some(inbound::Message::Take(Take { listener })) };
    let mut stream =
        sessions.accept(requests(first, rx)).await.context("taking a call")?.into_inner();
    match stream.message().await? {
        Some(usession::FromEngine { message: Some(from_engine::Message::Established(_)) }) => {}
        other => anyhow::bail!("the daemon answered a take with {other:?}"),
    }
    Ok((listener, to_them, stream))
}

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

async fn attach(config: &Config) -> anyhow::Result<SessionsClient<tonic::transport::Channel>> {
    match &config.daemon {
        config::Daemon::Url(url) => {
            let channel = tonic::transport::Endpoint::from_shared(url.clone())?
                .connect()
                .await
                .with_context(|| format!("connecting to {url}"))?;
            Ok(SessionsClient::new(channel))
        }
        config::Daemon::Unix(path) => {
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

fn station_of(text: &str) -> anyhow::Result<Station> {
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
    fn a_line_reaches_a_terminal_with_the_ending_it_expects() {
        assert_eq!(crlf("hello\n"), "hello\r\n");
        assert_eq!(crlf("a\nb\n"), "a\r\nb\r\n");
    }
}
