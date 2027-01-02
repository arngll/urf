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

use std::fmt::Display;
use std::io::Write;

use clap::Parser;
use urf::ax25::wire::Path;
use urf::circuit::{loss_shown, reset_shown};
use urf::dial;
use urf::packet;
use urf::packet::calls::{Ax25, Netrom, Rose};
use urf::packet::link::Link;
use urf::packet::wire::Settings;
use urf::rose::wire as x25;
use urf::station;
use urf::{ax25, netrom, port, rose};

/// What the call is placed over.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Protocol {
    /// An AX.25 link to a station within reach.
    Ax25,
    /// A NET/ROM circuit to a node the network knows a route to.
    Netrom,
    /// A ROSE virtual call to an X.121 address the node has a route to.
    Rose,
}

#[derive(Parser)]
#[command(name = "call", about = "Place a call through a node's session interface")]
struct Args {
    /// The station to call.
    station: String,

    /// The source address of its frames: our own callsign.
    #[arg(long)]
    from: String,

    /// The node to place the call through.
    #[arg(long, default_value = "http://127.0.0.1:50052")]
    client: dial::Address,

    /// The port to transmit on, by the name packetd gives it.
    /// Unset lets the node choose.  AX.25 only: a circuit rides
    /// whatever link its next hop is on.
    #[arg(long)]
    port: Option<String>,

    /// The digipeaters an AX.25 call goes through, in
    /// the order the frame visits them, as `--via A --via B`.
    #[arg(long = "via")]
    digipeaters: Vec<String>,

    /// The callsign called at the X.121 address, over --protocol
    /// rose: --from's own unless given.
    #[arg(long)]
    to_call: Option<String>,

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
    text.parse()
}

fn path(hops: &[String]) -> Result<Path, Refused> {
    let hops = hops.iter().map(|hop| id(hop)).collect::<Result<Vec<_>, _>>()?;
    Path::new(hops).map_err(|hops| Refused::TooManyDigipeaters(hops.len()))
}

/// What the operator asked for, read from the arguments together.
#[derive(Debug, PartialEq)]
struct Command {
    station: String,
    to: Dial,
    send: Option<String>,
    seconds: u64,
}

#[derive(Debug, PartialEq)]
enum Dial {
    Ax25 { from: ax25::wire::Name, dial: ax25::wire::Dial },
    Netrom { name: station::Id, user: station::Id },
    Rose { user: station::Id, dial: x25::Dial },
}

#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error("{0}")]
    Station(#[from] station::Error),
    #[error("{0}")]
    X121(#[from] rose::ParseError),
    #[error("{0}")]
    Port(#[from] port::NameError),
    #[error("{0} digipeaters: 8 is the most")]
    TooManyDigipeaters(usize),
}

impl Args {
    fn command(self) -> Result<Command, Refused> {
        let Self { station, from, .. } = self;
        let to = match self.protocol {
            Protocol::Ax25 => {
                let port = self.port.as_deref().map(str::parse::<port::Name>).transpose()?;
                Dial::Ax25 {
                    from: ax25::wire::Name::calls_only(id(&from)?, port.iter().cloned().collect()),
                    dial: ax25::wire::Dial {
                        destination: id(&station)?,
                        ssid: None,
                        via: path(&self.digipeaters)?,
                        port,
                        mode: None,
                        options: Settings::stream(),
                        behalf: None,
                    },
                }
            }
            Protocol::Netrom => Dial::Netrom { name: id(&station)?, user: id(&from)? },
            Protocol::Rose => Dial::Rose {
                user: id(&from)?,
                dial: x25::Dial {
                    destination: station.parse::<rose::Address>()?,
                    called: self.to_call.as_deref().map(id).transpose()?,
                    via: x25::Digipeaters::DIRECT,
                    user_data: x25::UserData::default(),
                    options: Settings::stream(),
                },
            },
        };
        Ok(Command { station, to, send: self.send, seconds: self.seconds })
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let address = args.client.clone();
    let command = match args.command() {
        Ok(command) => command,
        Err(refused) => {
            eprintln!("{refused}");
            std::process::exit(2);
        }
    };
    let channel = dial::dial(&address).await?;
    let handle = packet::Handle::register(channel).await?;
    let Command { station, to, send, seconds } = command;
    let asked = Asked { station, send, seconds };
    let outcome = match to {
        Dial::Ax25 { from, dial } => talk(handle.call::<Ax25>(from, dial).await, asked).await,
        Dial::Netrom { name, user } => {
            talk(handle.call_node_or_alias(name, user, Settings::stream()).await, asked).await
        }
        Dial::Rose { user, dial } => talk(handle.call_rose(user, dial).await, asked).await,
    };
    match outcome? {
        0 => Ok(()),
        code => std::process::exit(code),
    }
}

trait Called:
    packet::Calls<NotConnected: Display, Ended: Display, Reset: Display, Lost: Display>
{
    const PROTOCOL: &str;
    fn link(established: &Self::Established) -> &Link;
}

impl Called for Ax25 {
    const PROTOCOL: &str = "ax25";
    fn link(established: &ax25::wire::Established) -> &Link {
        &established.link
    }
}

impl Called for Netrom {
    const PROTOCOL: &str = "netrom";
    fn link(established: &netrom::wire::Established) -> &Link {
        &established.through.link
    }
}

impl Called for Rose {
    const PROTOCOL: &str = "rose";
    fn link(established: &x25::Established) -> &Link {
        &established.through.link
    }
}

struct Asked {
    station: String,
    send: Option<String>,
    seconds: u64,
}

async fn talk<P: Called>(
    placed: Result<packet::Circuit<P>, packet::NotConnected<P>>,
    Asked { station, send, seconds }: Asked,
) -> anyhow::Result<i32> {
    let circuit = match placed {
        Ok(circuit) => circuit,
        Err(failed) => {
            eprintln!("call failed: {failed}");
            return Ok(1);
        }
    };
    eprintln!(
        "connected to {station} on circuit {} (port {}) over {}",
        circuit.number(),
        P::link(circuit.established()).port,
        P::PROTOCOL
    );
    if let Some(line) = send {
        let writer = circuit.writer();
        writer.send(format!("{line}\r").into()).await?;
        writer.flush().await?;
    }
    deliver(circuit, seconds).await.map(|()| 0)
}

async fn deliver<P: Called>(mut circuit: packet::Circuit<P>, seconds: u64) -> anyhow::Result<()> {
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(deadline);
    let mut out = std::io::stdout();
    loop {
        tokio::select! {
            () = &mut deadline => {
                eprintln!("giving up after {seconds}s");
                circuit.disconnect(None).await;
                break;
            }
            event = circuit.recv() => match event {
                packet::Received::Packet(data) => {
                    out.write_all(&data)?;
                    out.flush()?;
                }
                packet::Received::Closed(closed) => {
                    eprintln!("\nthe call ended: {closed}");
                    break;
                }
                event => {
                    if let Some(line) = shown(&event) {
                        eprintln!("\n{line}");
                    }
                }
            }
        }
    }
    Ok(())
}

fn shown<P: Called>(event: &packet::Received<P>) -> Option<String> {
    match event {
        packet::Received::Reset(why) => Some(reset_shown(why)),
        packet::Received::Lost(why) => Some(loss_shown(why)),
        packet::Received::Packet(_)
        | packet::Received::Closed(_)
        | packet::Received::Under(_)
        | packet::Received::Qualified(_)
        | packet::Received::Interrupt(_)
        | packet::Received::Dropped(_)
        | packet::Received::Through(_) => None,
    }
}

#[cfg(test)]
#[path = "call/tests.rs"]
mod tests;
