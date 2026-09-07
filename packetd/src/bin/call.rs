// SPDX-License-Identifier: MIT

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

use std::io::Write;

use clap::Parser;
use tokio_stream::StreamExt;

use usession::sessions_client::SessionsClient;
use usession::{
    Ax25Endpoint, Endpoint, Inp3Endpoint, NetromEndpoint, Outbound, Station, endpoint, from_engine,
    outbound,
};

/// What the call is placed over.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Protocol {
    /// An AX.25 link to a station within reach.
    Ax25,
    /// A NET/ROM circuit to a node the network knows a route to.
    Netrom,
    /// The same circuit, asked for by INP3's word.
    Inp3,
}

#[derive(Parser)]
#[command(
    name = "call",
    about = "Place a call through a node's session interface"
)]
struct Args {
    /// The station to call.
    station: String,

    /// The source address of its frames: our own callsign.
    #[arg(long)]
    from: String,

    /// The node to place the call through.
    #[arg(long, default_value = "http://127.0.0.1:50052")]
    sessions: String,

    /// The port to transmit on.  Unset lets the node choose.  AX.25
    /// only: a circuit rides whatever link its next hop is on.
    #[arg(long)]
    port: Option<u32>,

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
fn station(text: &str) -> Result<Station, protocol::station::ParseError> {
    let id = protocol::station::Id::try_from(text)?;
    Ok(Station {
        callsign: id.callsign().to_string(),
        ssid: u32::from(id.ssid().get()),
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    let channel = tonic::transport::Endpoint::from_shared(args.sessions)?
        .connect()
        .await?;
    let mut sessions = SessionsClient::new(channel);

    let (to_engine, from_us) = tokio::sync::mpsc::channel(8);
    let endpoint = match args.protocol {
        Protocol::Ax25 => endpoint::Endpoint::Ax25(Ax25Endpoint {
            dst: Some(station(&args.station)?),
            src: Some(station(&args.from)?),
            via: vec![],
            port: args.port,
        }),
        Protocol::Netrom => endpoint::Endpoint::Netrom(NetromEndpoint {
            dst: Some(station(&args.station)?),
            user: Some(station(&args.from)?),
        }),
        Protocol::Inp3 => endpoint::Endpoint::Inp3(Inp3Endpoint {
            dst: Some(station(&args.station)?),
            user: Some(station(&args.from)?),
        }),
    };
    to_engine
        .send(Outbound {
            message: Some(outbound::Message::Endpoint(Endpoint {
                endpoint: Some(endpoint),
            })),
        })
        .await?;

    let mut circuit = sessions
        .connect(tokio_stream::wrappers::ReceiverStream::new(from_us))
        .await?
        .into_inner();

    // The first message says whether there is a call at all.
    match circuit.message().await? {
        Some(msg) => match msg.message {
            Some(from_engine::Message::Established(e)) => {
                let protocol = usession::Protocol::try_from(e.protocol).map_or_else(
                    |_| format!("protocol {}", e.protocol),
                    |p| p.as_str_name().to_owned(),
                );
                eprintln!(
                    "connected to {} on circuit {} (port {:?}) over {protocol}",
                    args.station, e.circuit_id, e.port
                );
            }
            Some(from_engine::Message::Failed(f)) => {
                let reason = usession::FailureReason::try_from(f.reason).map_or_else(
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
        },
        None => {
            eprintln!("the node closed the call without answering");
            std::process::exit(1);
        }
    }

    if let Some(line) = args.send {
        let mut data = line.into_bytes();
        data.push(b'\r');
        to_engine
            .send(Outbound {
                message: Some(outbound::Message::Data(data)),
            })
            .await?;
    }

    // Deliver what comes back until the far end stops or we give up.
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(args.seconds));
    tokio::pin!(deadline);
    let mut out = std::io::stdout();
    loop {
        tokio::select! {
            () = &mut deadline => {
                eprintln!("giving up after {}s", args.seconds);
                break;
            }
            message = circuit.next() => match message {
                Some(Ok(msg)) => match msg.message {
                    Some(from_engine::Message::Data(data)) => {
                        out.write_all(&data)?;
                        out.flush()?;
                    }
                    Some(from_engine::Message::Close(c)) => {
                        let reason = usession::CloseReason::try_from(c.reason)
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
