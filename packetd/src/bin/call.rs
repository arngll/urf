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
use tokio_stream::StreamExt;

use packet_api::packet_client::PacketClient;

use packet_api::{
    Ax25Endpoint, Endpoint, Inp3Endpoint, NetromEndpoint, Outbound, RoseEndpoint, Station,
    endpoint, from_engine, outbound,
};
use urf::dial;
use urf::types::station::Id;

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
#[command(
    name = "call",
    about = "Place a call through a node's session interface"
)]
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

/// A station as the operator typed it, checked before it goes on
/// the wire.
fn station(text: &str) -> Result<Station, urf::types::station::Error> {
    Ok(packet_api::Station::from(
        urf::types::station::Id::try_from(text)?,
    ))
}

/// The digipeaters as the operator typed them, in the order a frame
/// visits them.
fn digipeaters(texts: &[String]) -> Result<Vec<Station>, urf::types::station::Error> {
    texts.iter().map(|text| station(text)).collect()
}

/// An X.121 address as the operator typed it, ten digits.
fn x121(text: &str) -> Result<packet_api::X121, urf::types::rose::ParseError> {
    let address = urf::types::rose::Address::parse_str(text)?;
    Ok(packet_api::X121 {
        address: address.digits(),
    })
}

/// A HAM-64 address as the operator typed it, checked the same way.
fn ham(text: &str) -> Result<packet_api::HamAddress, urf::types::arngll::HamAddrError> {
    let address = urf::types::arngll::HamAddr::try_from_callsign(text)?;
    Ok(packet_api::HamAddress {
        address: address.to_callsign(),
    })
}

/// A datagram's addresses as text: who to whom, and by what.
fn addressed(addressing: &packet_api::message::Addressing) -> anyhow::Result<String> {
    Ok(match addressing {
        packet_api::message::Addressing::Ax25(ax25) => {
            let src = id_of(ax25.src.as_ref(), "source")?;
            let dst = id_of(ax25.dst.as_ref(), "destination")?;
            let via = ax25
                .via
                .iter()
                .map(|v| Id::try_from(v).map(|id| id.to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            let pid = ax25.pid.map_or(String::new(), |p| format!(" pid {p:#04x}"));
            if via.is_empty() {
                format!("AX.25 {src} > {dst}{pid}")
            } else {
                format!("AX.25 {src} > {dst} via {}{pid}", via.join(","))
            }
        }
        packet_api::message::Addressing::Arngll(arngll) => {
            let name = |h: &Option<packet_api::HamAddress>| {
                h.as_ref().map_or("?".to_owned(), |h| h.address.clone())
            };
            let relay = match (
                &arngll.relay,
                packet_api::Direction::try_from(arngll.direction),
            ) {
                (Some(relay), Ok(packet_api::Direction::Outbound)) => {
                    format!(" via {} outbound", relay.address)
                }
                (Some(relay), _) => format!(" via {} inbound", relay.address),
                (None, _) => String::new(),
            };
            format!(
                "ARNGLL {} > {}{relay}",
                name(&arngll.src),
                name(&arngll.dst)
            )
        }
    })
}

fn id_of(station: Option<&Station>, field: &str) -> anyhow::Result<Id> {
    let station = station.with_context(|| format!("an AX.25 datagram with no {field}"))?;
    Ok(Id::try_from(station)?)
}

/// What the operator asked for, read from the arguments together:
/// the endpoint or the datagram is built here, so what follows only
/// sends.
enum Command {
    /// A call to `station_name`, its endpoint built.
    Call {
        station_name: String,
        endpoint: endpoint::Endpoint,
        send: Option<String>,
        seconds: u64,
    },
    /// One datagram to `station` on `port`.
    Msg {
        station: String,
        port: String,
        addressing: packet_api::send_msg_request::Addressing,
        text: String,
        ack: Option<bool>,
        arngll: bool,
    },
    /// The datagrams the node hears, until `seconds` are up.
    Recv {
        protocols: Vec<i32>,
        ports: Vec<String>,
        seconds: u64,
    },
}

/// Why the arguments are not a command.
#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error("--msg needs the station to send to and --from")]
    MsgNeedsStations,
    #[error("--msg needs --port: a datagram goes out on one port")]
    MsgNeedsPort,
    #[error("a datagram goes by AX.25 or ARNGLL; NET/ROM, INP3 and ROSE are circuits")]
    DatagramByCircuit,
    #[error("a call needs the station to call and --from")]
    CallNeedsStations,
    #[error("ARNGLL has no connected mode: use --msg or --recv")]
    ArngllNotConnected,
    #[error("{0}")]
    Station(#[from] urf::types::station::Error),
    #[error("{0}")]
    X121(#[from] urf::types::rose::ParseError),
    #[error("{0}")]
    Ham(#[from] urf::types::arngll::HamAddrError),
}

impl Args {
    /// The command the arguments make, or what is wrong with them.
    fn command(self) -> Result<Command, Refused> {
        if let Some(text) = self.msg {
            let (Some(station_name), Some(from)) = (self.station, self.from) else {
                return Err(Refused::MsgNeedsStations);
            };
            let Some(port) = self.port else {
                return Err(Refused::MsgNeedsPort);
            };
            let addressing = match self.protocol {
                Protocol::Ax25 => {
                    packet_api::send_msg_request::Addressing::Ax25(packet_api::Ax25Datagram {
                        src: Some(station(&from)?),
                        dst: Some(station(&station_name)?),
                        via: digipeaters(&self.digipeaters)?,
                        pid: self.pid.map(u32::from),
                    })
                }
                Protocol::Arngll => {
                    packet_api::send_msg_request::Addressing::Arngll(packet_api::ArngllDatagram {
                        src: Some(ham(&from)?),
                        dst: Some(ham(&station_name)?),
                        relay: self.relay.as_deref().map(ham).transpose()?,
                        direction: packet_api::Direction::Unspecified as i32,
                    })
                }
                Protocol::Netrom | Protocol::Inp3 | Protocol::Rose => {
                    return Err(Refused::DatagramByCircuit);
                }
            };
            return Ok(Command::Msg {
                station: station_name,
                port,
                addressing,
                text,
                ack: self.no_ack.then_some(false),
                arngll: self.protocol == Protocol::Arngll,
            });
        }
        if self.recv {
            let protocols = match self.protocol {
                Protocol::Ax25 => vec![packet_api::Datagram::Ax25Ui as i32],
                Protocol::Arngll => vec![packet_api::Datagram::Arngll as i32],
                Protocol::Netrom | Protocol::Inp3 | Protocol::Rose => vec![],
            };
            return Ok(Command::Recv {
                protocols,
                ports: self.port.into_iter().collect(),
                seconds: self.seconds,
            });
        }
        let (Some(station_name), Some(from)) = (self.station, self.from) else {
            return Err(Refused::CallNeedsStations);
        };
        let endpoint = match self.protocol {
            Protocol::Ax25 => endpoint::Endpoint::Ax25(Ax25Endpoint {
                dst: Some(station(&station_name)?),
                src: Some(station(&from)?),
                via: digipeaters(&self.digipeaters)?,
                port: self.port,
                paclen: None,
                report_outstanding: false,
            }),
            Protocol::Netrom => endpoint::Endpoint::Netrom(NetromEndpoint {
                dst: Some(station(&station_name)?),
                user: Some(station(&from)?),
            }),
            Protocol::Inp3 => endpoint::Endpoint::Inp3(Inp3Endpoint {
                dst: Some(station(&station_name)?),
                user: Some(station(&from)?),
            }),
            Protocol::Rose => endpoint::Endpoint::Rose(RoseEndpoint {
                dst: Some(x121(&station_name)?),
                user: Some(station(&from)?),
                called: self.to_call.as_deref().map(station).transpose()?,
            }),
            Protocol::Arngll => return Err(Refused::ArngllNotConnected),
        };
        Ok(Command::Call {
            station_name,
            endpoint,
            send: self.send,
            seconds: self.seconds,
        })
    }
}

/// Send one datagram and say what became of it.
async fn send_msg(
    sessions: &mut PacketClient<tonic::transport::Channel>,
    station: &str,
    port: String,
    addressing: packet_api::send_msg_request::Addressing,
    text: &str,
    ack: Option<bool>,
    arngll: bool,
) -> anyhow::Result<()> {
    match sessions
        .send_msg(packet_api::SendMsgRequest {
            port: port.clone(),
            addressing: Some(addressing),
            payload: text.as_bytes().to_vec(),
            ack,
        })
        .await
    {
        Ok(reply) => {
            let reply = reply.into_inner();
            if reply.acknowledged {
                eprintln!(
                    "acknowledged by {station} on port {port}, try {}",
                    reply.tries
                );
            } else if arngll {
                eprintln!("sent to {station} on port {port}, unacknowledged");
            } else {
                eprintln!("sent to {station} on port {port}");
            }
            Ok(())
        }
        Err(status) => {
            eprintln!("not sent: {}: {}", status.code(), status.message());
            std::process::exit(1);
        }
    }
}

/// Print the datagrams the node hears until the timeout expires.
async fn recv_msg(
    sessions: &mut PacketClient<tonic::transport::Channel>,
    protocols: Vec<i32>,
    ports: Vec<String>,
    seconds: u64,
) -> anyhow::Result<()> {
    let mut heard = sessions
        .recv_msg(packet_api::RecvMsgRequest { protocols, ports })
        .await?
        .into_inner();
    eprintln!("listening for {seconds}s");
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(deadline);
    let mut out = std::io::stdout();
    loop {
        tokio::select! {
            () = &mut deadline => break,
            message = heard.next() => match message {
                Some(Ok(msg)) => {
                    match msg.addressing.as_ref().map(addressed) {
                        Some(Ok(who)) => {
                            writeln!(out, "{who} on port {}: {}", msg.port, String::from_utf8_lossy(&msg.payload))?;
                            out.flush()?;
                        }
                        Some(Err(e)) => eprintln!("a datagram on port {}: {e}", msg.port),
                        None => eprintln!("a datagram on port {} with no addressing", msg.port),
                    }
                }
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

    let mut sessions = PacketClient::new(dial::dial(&sessions_at).await?);

    match command {
        Command::Msg {
            station,
            port,
            addressing,
            text,
            ack,
            arngll,
        } => {
            send_msg(
                &mut sessions,
                &station,
                port,
                addressing,
                &text,
                ack,
                arngll,
            )
            .await
        }
        Command::Recv {
            protocols,
            ports,
            seconds,
        } => recv_msg(&mut sessions, protocols, ports, seconds).await,
        Command::Call {
            station_name,
            endpoint,
            send,
            seconds,
        } => call(&mut sessions, &station_name, endpoint, send, seconds).await,
    }
}

/// Place a call to `endpoint`, send `send` if there is one, and
/// deliver what comes back for `seconds`.
async fn call(
    sessions: &mut PacketClient<tonic::transport::Channel>,
    station_name: &str,
    endpoint: endpoint::Endpoint,
    send: Option<String>,
    seconds: u64,
) -> anyhow::Result<()> {
    let (to_engine, from_us) = tokio::sync::mpsc::channel(8);
    to_engine
        .send(Outbound {
            message: Some(outbound::Message::Endpoint(Endpoint {
                endpoint: Some(endpoint),
            })),
        })
        .await?;
    let mut circuit = sessions
        .dial(tokio_stream::wrappers::ReceiverStream::new(from_us))
        .await?
        .into_inner();
    answered(station_name, circuit.message().await?);
    if let Some(line) = send {
        let mut data = line.into_bytes();
        data.push(b'\r');
        to_engine
            .send(Outbound {
                message: Some(outbound::Message::Data(data)),
            })
            .await?;
    }
    deliver(&mut circuit, seconds).await
}

/// What the node's first message says of the call: connected, or
/// why not, in which case this is the end and the exit status says
/// so.
fn answered(station_name: &str, first: Option<packet_api::FromEngine>) {
    let Some(msg) = first else {
        eprintln!("the node closed the call without answering");
        std::process::exit(1);
    };
    match msg.message {
        Some(from_engine::Message::Established(e)) => {
            let protocol = packet_api::Protocol::try_from(e.protocol).map_or_else(
                |_| format!("protocol {}", e.protocol),
                |p| p.as_str_name().to_owned(),
            );
            eprintln!(
                "connected to {station_name} on circuit {} (port {:?}) over {protocol}",
                e.circuit_id, e.port
            );
        }
        Some(from_engine::Message::Failed(f)) => {
            let reason = packet_api::FailureReason::try_from(f.reason).map_or_else(
                |_| format!("reason {}", f.reason),
                |r| r.as_str_name().to_owned(),
            );
            eprintln!("call failed: {reason}: {}", f.detail);
            std::process::exit(1);
        }
        other => {
            eprintln!("the node said something unexpected: {other:?}");
            std::process::exit(2);
        }
    }
}

/// Deliver what comes back on `circuit` to stdout until the far end
/// stops or `seconds` pass.
async fn deliver(
    circuit: &mut tonic::Streaming<packet_api::FromEngine>,
    seconds: u64,
) -> anyhow::Result<()> {
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(deadline);
    let mut out = std::io::stdout();
    loop {
        tokio::select! {
            () = &mut deadline => {
                eprintln!("giving up after {seconds}s");
                break;
            }
            message = circuit.next() => match message {
                Some(Ok(msg)) => match msg.message {
                    Some(from_engine::Message::Data(data)) => {
                        out.write_all(&data)?;
                        out.flush()?;
                    }
                    Some(from_engine::Message::Close(c)) => {
                        let reason = packet_api::CloseReason::try_from(c.reason)
                            .map_or_else(|_| format!("reason {}", c.reason), |r| r.as_str_name().to_owned());
                        eprintln!("\nthe call ended: {reason} {}", c.detail);
                        break;
                    }
                    _ => {}
                },
                Some(Err(e)) => {
                    eprintln!("\nthe call broke: {e}");
                    break;
                }
                None => {
                    eprintln!("\nthe far end hung up");
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "call/tests.rs"]
mod tests;
