#![warn(
    clippy::cast_lossless,
    clippy::manual_let_else,
    clippy::map_unwrap_or,
    clippy::single_match_else,
    clippy::unused_self,
    clippy::unnecessary_wraps,
    clippy::struct_excessive_bools,
    clippy::needless_pass_by_value
)]
// SPDX-License-Identifier: ISC

//! Place a call through a node's session interface.
//!
//! The counterpart to a station answering one: this dials, then
//! connects the terminal to whatever answers.  It is what an operator
//! reaches for to find out whether a node is reachable and what it
//! says, and what an interop test uses to make a call from a known
//! starting point.
//!
//! It is a client of the same interface a session daemon uses, so it
//! also serves as a check that the interface works without one.
//!
//! With `--msg` it sends one datagram instead, an AX.25 UI frame or
//! an ARNGLL message, and with `--recv` it prints the datagrams the
//! node hears: the whole of ARNGLL at this interface.

use std::io::Write;

use anyhow::Context;
use clap::Parser;
use packet_api::v1;
use tokio_stream::StreamExt;
use urf::dial;
use urf::packet;
use urf::types::{arngll, port, rose, station};

/// What the call is placed over, or the datagram sent by.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Protocol {
    /// An AX.25 link to a station within reach; with --msg, a UI frame.
    Ax25,
    /// A NET/ROM circuit to a node the network knows a route to.
    Netrom,
    /// The same circuit, asked for by INP3's word.
    Inp3,
    /// An ARNGLL message: datagrams only, --msg or --recv.
    Arngll,
    /// A ROSE virtual call to an X.121 address the node has a route to.
    Rose,
}

#[derive(Parser)]
#[command(name = "call", about = "Place a call through a node's session interface")]
struct Args {
    /// The station to call, or to send the message to.
    #[arg(required_unless_present = "recv")]
    station: Option<String>,

    /// The source address of its frames: our own callsign.
    #[arg(long, required_unless_present = "recv")]
    from: Option<String>,

    /// Send this as one datagram to the station on the port, over
    /// --protocol ax25 (a UI frame) or arngll, and say whether it
    /// was acknowledged; no call is placed.
    #[arg(long, conflicts_with_all = ["send", "recv"])]
    msg: Option<String>,

    /// Print the datagrams the node hears, over --protocol ax25 or
    /// arngll (both when the protocol is a circuit's), on the port or
    /// on all of them, until the timeout expires; no call is placed.
    #[arg(long, conflicts_with = "send")]
    recv: bool,

    /// The node to place the call through.
    #[arg(long, default_value = "http://127.0.0.1:50052")]
    sessions: String,

    /// The port to transmit on, by the name the engine gives it.
    /// Unset lets the node choose.  AX.25 only: a circuit rides
    /// whatever link its next hop is on.
    #[arg(long)]
    port: Option<String>,

    /// The PID of an AX.25 datagram sent with --msg: 0xF0, no layer
    /// 3, unless given.
    #[arg(long)]
    pid: Option<u8>,

    /// The digipeaters an AX.25 call or datagram goes through, in
    /// the order the frame visits them, as `--via A --via B`.
    #[arg(long = "via")]
    digipeaters: Vec<String>,

    /// The relay station an ARNGLL datagram sent with --msg goes
    /// through.
    #[arg(long)]
    relay: Option<String>,

    /// The callsign called at the X.121 address, over --protocol
    /// rose: --from's own unless given.
    #[arg(long)]
    to_call: Option<String>,

    /// Ask for no acknowledgment of an ARNGLL datagram sent with
    /// --msg: it goes once.
    #[arg(long)]
    no_ack: bool,

    /// What to call over.
    #[arg(long, value_enum, default_value_t = Protocol::Ax25)]
    protocol: Protocol,

    /// Send this line once connected, then read until the far end
    /// stops or the timeout expires.
    #[arg(long)]
    send: Option<String>,

    /// Give up this many seconds after the call is answered.
    #[arg(long, default_value_t = 10)]
    seconds: u64,
}

fn id(text: &str) -> Result<station::Id, station::Error> {
    station::Id::try_from(text)
}

fn ids(texts: &[String]) -> Result<Vec<station::Id>, station::Error> {
    texts.iter().map(|text| id(text)).collect()
}

fn ham(text: &str) -> Result<arngll::Address, arngll::Error> {
    arngll::Address::parse(text)
}

fn hop(id: station::Id) -> v1::ax25::Digipeater {
    v1::ax25::Digipeater { address: Some(id.into()), repeated: false }
}

/// What the operator asked for, read from the arguments together.
enum Command {
    Call { station_name: String, to: packet::Connect, send: Option<String>, seconds: u64 },
    Msg { station: String, bind: v1::BindRequest, send: v1::datagram_send::Message, arngll: bool },
    Recv { bind: v1::BindRequest, filter: v1::datagram_open::Filter, seconds: u64 },
}

#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error("--msg needs the station to send to and --from")]
    MsgNeedsStations,
    #[error("--msg needs --port: a datagram goes out on one port")]
    MsgNeedsPort,
    #[error("--recv needs --from and --port: datagrams are heard through a bind")]
    RecvNeedsBind,
    #[error("a datagram goes by AX.25 or ARNGLL; NET/ROM, INP3 and ROSE are circuits")]
    DatagramByCircuit,
    #[error("a call needs the station to call and --from")]
    CallNeedsStations,
    #[error("ARNGLL has no connected mode: use --msg or --recv")]
    ArngllNotConnected,
    #[error("{0}")]
    Station(#[from] station::Error),
    #[error("{0}")]
    X121(#[from] rose::Error),
    #[error("{0}")]
    Ham(#[from] arngll::Error),
    #[error("{0}")]
    Port(#[from] port::NameError),
    #[error("{0}")]
    Pid(#[from] packet::Malformed),
}

fn bind_request(protocol: Protocol, from: &str, port: &str) -> Result<v1::BindRequest, Refused> {
    let protocol = match protocol {
        Protocol::Arngll => v1::bind_request::Protocol::Arngll(ham(from)?.into()),
        Protocol::Ax25 => v1::bind_request::Protocol::Ax25(id(from)?.into()),
        Protocol::Netrom | Protocol::Inp3 | Protocol::Rose => {
            return Err(Refused::DatagramByCircuit);
        }
    };
    Ok(v1::BindRequest { port: port::Name::parse(port)?.to_string(), protocol: Some(protocol) })
}

impl Args {
    fn command(self) -> Result<Command, Refused> {
        if let Some(text) = self.msg.clone() {
            return self.msg_command(text);
        }
        if self.recv {
            let (Some(from), Some(port)) = (&self.from, &self.port) else {
                return Err(Refused::RecvNeedsBind);
            };
            let bind = bind_request(self.protocol, from, port)?;
            let filter = match self.protocol {
                Protocol::Arngll => v1::datagram_open::Filter::Arngll(v1::arngll::ReceiveFilter {
                    destination: None,
                }),
                _ => v1::datagram_open::Filter::Ax25(v1::ax25::ReceiveFilter {
                    destination: None,
                    pids: Vec::new(),
                }),
            };
            return Ok(Command::Recv { bind, filter, seconds: self.seconds });
        }
        self.call_command()
    }

    fn msg_command(self, text: String) -> Result<Command, Refused> {
        let (Some(station_name), Some(from)) = (self.station, self.from) else {
            return Err(Refused::MsgNeedsStations);
        };
        let Some(port) = self.port else {
            return Err(Refused::MsgNeedsPort);
        };
        let bind = bind_request(self.protocol, &from, &port)?;
        let send = match self.protocol {
            Protocol::Arngll => v1::datagram_send::Message::Arngll(v1::arngll::Send {
                destination: Some(ham(&station_name)?.into()),
                relay: self.relay.as_deref().map(ham).transpose()?.map(Into::into),
                acknowledge: Some(!self.no_ack),
                payload: text.into_bytes(),
            }),
            _ => v1::datagram_send::Message::Ui(v1::ax25::UiFrame {
                source: None,
                destination: Some(id(&station_name)?.into()),
                via: ids(&self.digipeaters)?.into_iter().map(hop).collect(),
                pid: u32::from(packet::ClientPid::try_from(u32::from(self.pid.unwrap_or(0xF0)))?),
                command: true,
                poll: false,
                info: text.into_bytes(),
            }),
        };
        let arngll = self.protocol == Protocol::Arngll;
        Ok(Command::Msg { station: station_name, bind, send, arngll })
    }

    fn call_command(self) -> Result<Command, Refused> {
        let (Some(station_name), Some(from)) = (self.station, self.from) else {
            return Err(Refused::CallNeedsStations);
        };
        let to = match self.protocol {
            Protocol::Ax25 => packet::Connect::Ax25 {
                destination: id(&station_name)?,
                source: id(&from)?,
                via: ids(&self.digipeaters)?,
                port: self.port.as_deref().map(port::Name::parse).transpose()?,
            },
            Protocol::Netrom | Protocol::Inp3 => {
                packet::Connect::Netrom { destination: id(&station_name)?, user: id(&from)? }
            }
            Protocol::Rose => packet::Connect::Rose {
                destination: rose::Address::parse(&station_name)?,
                called: self.to_call.as_deref().map(id).transpose()?,
                user: id(&from)?,
            },
            Protocol::Arngll => return Err(Refused::ArngllNotConnected),
        };
        Ok(Command::Call { station_name, to, send: self.send, seconds: self.seconds })
    }
}

fn ax25_shown(frame: &v1::ax25::UiFrame) -> anyhow::Result<String> {
    let station = |a: Option<&v1::ax25::Address>| -> anyhow::Result<station::Id> {
        Ok(station::Id::try_from(a.context("an AX.25 datagram with no address")?)?)
    };
    let src = station(frame.source.as_ref())?;
    let dst = station(frame.destination.as_ref())?;
    let via = frame
        .via
        .iter()
        .map(|hop| station(hop.address.as_ref()).map(|id| id.to_string()))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let pid = format!(" pid {:#04x}", frame.pid);
    Ok(if via.is_empty() {
        format!("AX.25 {src} > {dst}{pid}")
    } else {
        format!("AX.25 {src} > {dst} via {}{pid}", via.join(","))
    })
}

fn arngll_shown(heard: &v1::arngll::Received) -> String {
    let name =
        |a: &Option<v1::arngll::Address>| a.as_ref().map_or("?".to_owned(), |a| a.address.clone());
    let relay = match (&heard.relay, v1::arngll::Direction::try_from(heard.direction)) {
        (Some(relay), Ok(v1::arngll::Direction::TowardRelay)) => {
            format!(" via {} outbound", relay.address)
        }
        (Some(relay), _) => format!(" via {} inbound", relay.address),
        (None, _) => String::new(),
    };
    format!("ARNGLL {} > {}{relay}", name(&heard.source), name(&heard.destination))
}

async fn opened(
    client: &mut v1::packet_client::PacketClient<tonic::transport::Channel>,
    bind: v1::BindRequest,
    filter: Option<v1::datagram_open::Filter>,
) -> anyhow::Result<(tokio::sync::mpsc::Sender<v1::DatagramUp>, tonic::Streaming<v1::DatagramEvent>)>
{
    let bound = client.bind(bind).await?.into_inner().bind;
    let (up, rx) = tokio::sync::mpsc::channel(4);
    let open = v1::DatagramOpen { bind: bound, filter };
    up.send(v1::DatagramUp { message: Some(v1::datagram_up::Message::Open(open)) }).await?;
    let events =
        client.datagram(tokio_stream::wrappers::ReceiverStream::new(rx)).await?.into_inner();
    Ok((up, events))
}

async fn send_msg(
    client: &mut v1::packet_client::PacketClient<tonic::transport::Channel>,
    station_name: &str,
    bind: v1::BindRequest,
    message: v1::datagram_send::Message,
    arngll: bool,
) -> anyhow::Result<i32> {
    let port = bind.port.clone();
    let failed = |status: tonic::Status| {
        eprintln!("not sent: {}: {}", status.code(), status.message());
        Ok(1)
    };
    let (up, mut events) = match opened(client, bind, None).await {
        Ok(opened) => opened,
        Err(e) => match e.downcast::<tonic::Status>() {
            Ok(status) => return failed(status),
            Err(e) => return Err(e),
        },
    };
    let send = v1::DatagramSend { sequence: 1, message: Some(message) };
    up.send(v1::DatagramUp { message: Some(v1::datagram_up::Message::Send(send)) }).await?;
    loop {
        match events.message().await {
            Ok(Some(v1::DatagramEvent { event: Some(v1::datagram_event::Event::Sent(sent)) })) => {
                match sent.protocol {
                    Some(v1::sent::Protocol::Arngll(a)) if a.acknowledged => {
                        eprintln!("acknowledged by {station_name} on port {port}, try {}", a.tries);
                    }
                    Some(v1::sent::Protocol::Arngll(a)) if arngll && a.tries > 1 => {
                        eprintln!("no acknowledgment from {station_name} after {} tries", a.tries);
                    }
                    _ if arngll => {
                        eprintln!("sent to {station_name} on port {port}, unacknowledged")
                    }
                    _ => eprintln!("sent to {station_name} on port {port}"),
                }
                return Ok(0);
            }
            Ok(Some(_)) => {}
            Ok(None) => anyhow::bail!("the node ended the stream before saying it was sent"),
            Err(status) => return failed(status),
        }
    }
}

async fn recv_msg(
    client: &mut v1::packet_client::PacketClient<tonic::transport::Channel>,
    bind: v1::BindRequest,
    filter: v1::datagram_open::Filter,
    seconds: u64,
) -> anyhow::Result<()> {
    let port = bind.port.clone();
    let (_up, mut heard) = opened(client, bind, Some(filter)).await?;
    eprintln!("listening for {seconds}s");
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(deadline);
    let mut out = std::io::stdout();
    loop {
        tokio::select! {
            () = &mut deadline => break,
            event = heard.next() => match event {
                Some(Ok(v1::DatagramEvent { event: Some(v1::datagram_event::Event::Received(received)) })) => {
                    let (who, payload) = match &received.protocol {
                        Some(v1::received::Protocol::Ax25(ui)) => (ax25_shown(ui), ui.info.clone()),
                        Some(v1::received::Protocol::Arngll(a)) => (Ok(arngll_shown(a)), a.payload.clone()),
                        None => continue,
                    };
                    match who {
                        Ok(who) => {
                            writeln!(out, "{who} on port {port}: {}", String::from_utf8_lossy(&payload))?;
                            out.flush()?;
                        }
                        Err(e) => eprintln!("a datagram on port {port}: {e}"),
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    eprintln!("the stream broke: {e}");
                    break;
                }
                None => {
                    eprintln!("the node stopped");
                    break;
                }
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let sessions_at = args.sessions.clone();
    let command = match args.command() {
        Ok(command) => command,
        Err(refused) => {
            eprintln!("{refused}");
            std::process::exit(2);
        }
    };
    let channel = dial::dial(&sessions_at).await?;
    let handle = packet::Handle::register(channel.clone()).await?;
    let mut client = v1::packet_client::PacketClient::new(channel);
    let outcome = match command {
        Command::Msg { station, bind, send, arngll } => {
            send_msg(&mut client, &station, bind, send, arngll).await
        }
        Command::Recv { bind, filter, seconds } => {
            recv_msg(&mut client, bind, filter, seconds).await.map(|()| 0)
        }
        Command::Call { station_name, to, send, seconds } => {
            call(&handle, &station_name, to, send, seconds).await
        }
    };
    let _ = handle.unregister().await;
    match outcome? {
        0 => Ok(()),
        code => std::process::exit(code),
    }
}

fn protocol(ends: &packet::Ends) -> &'static str {
    match ends {
        packet::Ends::Ax25 { .. } => "ax25",
        packet::Ends::Netrom { .. } => "netrom",
        packet::Ends::Rose { .. } => "rose",
    }
}

fn port_of(ends: &packet::Ends) -> Option<String> {
    match ends {
        packet::Ends::Ax25 { port, .. } => port.as_ref().map(ToString::to_string),
        packet::Ends::Netrom { .. } | packet::Ends::Rose { .. } => None,
    }
}

async fn call(
    handle: &packet::Handle,
    station_name: &str,
    to: packet::Connect,
    send: Option<String>,
    seconds: u64,
) -> anyhow::Result<i32> {
    let mut circuit = handle.connect(to).await?;
    match circuit.established().await {
        Ok(established) => eprintln!(
            "connected to {station_name} on circuit {} (port {:?}) over {}",
            established.number,
            port_of(&established.ends),
            protocol(&established.ends)
        ),
        Err(failed) => {
            eprintln!("call failed: {failed:?}");
            return Ok(1);
        }
    }
    if let Some(line) = send {
        let mut data = line.into_bytes();
        data.push(b'\r');
        let _ = circuit.send(data.into()).await;
    }
    deliver(circuit, seconds).await.map(|()| 0)
}

async fn deliver(mut circuit: packet::Circuit, seconds: u64) -> anyhow::Result<()> {
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(deadline);
    let mut out = std::io::stdout();
    loop {
        tokio::select! {
            () = &mut deadline => {
                eprintln!("giving up after {seconds}s");
                let _ = circuit.disconnect().await;
                break;
            }
            event = circuit.recv() => match event {
                packet::Event::Data(data) => {
                    out.write_all(&data)?;
                    out.flush()?;
                }
                packet::Event::Closed(closed) => {
                    eprintln!("\nthe call ended: {closed:?}");
                    break;
                }
                packet::Event::Reset | packet::Event::Loss(_) => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "call/tests.rs"]
mod tests;
