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

use bytes::Bytes;
use clap::Parser;
use urf::dial;
use urf::packet;
use urf::types::circuit::Received;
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
    sessions: dial::Address,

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

/// What the operator asked for, read from the arguments together.
enum Command {
    Call { station_name: String, to: packet::Connect, send: Option<String>, seconds: u64 },
    Msg { station: String, port: port::Name, bound: packet::Bound, send: Outgoing },
    Recv { port: port::Name, bound: packet::Bound, seconds: u64 },
}

enum Outgoing {
    Ui {
        destination: station::Id,
        via: Vec<station::Id>,
        pid: packet::ClientPid,
        info: Bytes,
    },
    Arngll {
        destination: arngll::Address,
        relay: Option<arngll::Address>,
        acknowledge: bool,
        payload: Bytes,
    },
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

fn bound(protocol: Protocol, from: &str) -> Result<packet::Bound, Refused> {
    match protocol {
        Protocol::Arngll => Ok(packet::Bound::Arngll(ham(from)?)),
        Protocol::Ax25 => Ok(packet::Bound::Ax25 { address: id(from)?, pids: Vec::new() }),
        Protocol::Netrom | Protocol::Inp3 | Protocol::Rose => Err(Refused::DatagramByCircuit),
    }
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
            let bound = bound(self.protocol, from)?;
            let port = port::Name::parse(port)?;
            return Ok(Command::Recv { port, bound, seconds: self.seconds });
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
        let bound = bound(self.protocol, &from)?;
        let port = port::Name::parse(&port)?;
        let send = match self.protocol {
            Protocol::Arngll => Outgoing::Arngll {
                destination: ham(&station_name)?,
                relay: self.relay.as_deref().map(ham).transpose()?,
                acknowledge: !self.no_ack,
                payload: Bytes::from(text),
            },
            _ => Outgoing::Ui {
                destination: id(&station_name)?,
                via: ids(&self.digipeaters)?,
                pid: packet::ClientPid::try_from(u32::from(self.pid.unwrap_or(0xF0)))?,
                info: Bytes::from(text),
            },
        };
        Ok(Command::Msg { station: station_name, port, bound, send })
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

fn ax25_shown(ui: &packet::Ui) -> String {
    let pid = format!(" pid {:#04x}", ui.pid);
    let (src, dst) = (ui.source, ui.destination);
    if ui.via.is_empty() {
        return format!("AX.25 {src} > {dst}{pid}");
    }
    let via: Vec<String> = ui.via.iter().map(|(hop, _)| hop.to_string()).collect();
    format!("AX.25 {src} > {dst} via {}{pid}", via.join(","))
}

fn arngll_shown(datagram: &packet::Datagram) -> String {
    let relay = match &datagram.relay {
        Some(packet::Relay::Toward(relay)) => format!(" via {relay} outbound"),
        Some(packet::Relay::From(relay)) => format!(" via {relay} inbound"),
        None => String::new(),
    };
    format!("ARNGLL {} > {}{relay}", datagram.source, datagram.destination)
}

fn not_sent(status: &tonic::Status) -> i32 {
    eprintln!("not sent: {}: {}", status.code(), status.message());
    1
}

async fn send_msg(
    handle: &packet::Handle,
    station_name: &str,
    port: port::Name,
    bound: packet::Bound,
    send: Outgoing,
) -> anyhow::Result<i32> {
    let bind = match handle.bind(port.clone(), bound).await {
        Ok(bind) => bind,
        Err(packet::Error::Status(status)) => return Ok(not_sent(&status)),
        Err(e) => return Err(e.into()),
    };
    let sent = match send {
        Outgoing::Ui { destination, via, pid, info } => {
            bind.send_ui(destination, &via, pid, info).await
        }
        Outgoing::Arngll { destination, relay, acknowledge, payload } => {
            bind.send_arngll(destination, relay, Some(acknowledge), payload).await
        }
    };
    match sent {
        Ok(packet::Sent::Arngll { acknowledged: true, tries }) => {
            eprintln!("acknowledged by {station_name} on port {port}, try {tries}");
        }
        Ok(packet::Sent::Arngll { tries, .. }) if tries > 1 => {
            eprintln!("no acknowledgment from {station_name} after {tries} tries");
        }
        Ok(packet::Sent::Arngll { .. }) => {
            eprintln!("sent to {station_name} on port {port}, unacknowledged");
        }
        Ok(packet::Sent::Ax25) => eprintln!("sent to {station_name} on port {port}"),
        Err(packet::Error::Status(status)) => return Ok(not_sent(&status)),
        Err(e) => return Err(e.into()),
    }
    Ok(0)
}

async fn recv_msg(
    handle: &packet::Handle,
    port: port::Name,
    bound: packet::Bound,
    seconds: u64,
) -> anyhow::Result<()> {
    let mut bind = handle.bind(port, bound).await?;
    eprintln!("listening for {seconds}s");
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(deadline);
    let mut out = std::io::stdout();
    loop {
        let (who, port, payload) = tokio::select! {
            () = &mut deadline => break,
            heard = bind.recv() => match heard {
                Some(packet::Received::Ui { port, ui, .. }) => (ax25_shown(&ui), port, ui.info),
                Some(packet::Received::Arngll { port, datagram, .. }) => {
                    (arngll_shown(&datagram), port, datagram.payload)
                }
                Some(packet::Received::Dropped(_)) => continue,
                None => {
                    eprintln!("the node stopped");
                    break;
                }
            },
        };
        writeln!(out, "{who} on port {port}: {}", String::from_utf8_lossy(&payload))?;
        out.flush()?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let sessions = args.sessions.clone();
    let command = match args.command() {
        Ok(command) => command,
        Err(refused) => {
            eprintln!("{refused}");
            std::process::exit(2);
        }
    };
    let channel = dial::dial(&sessions).await?;
    let handle = packet::Handle::register(channel).await?;
    let outcome = match command {
        Command::Msg { station, port, bound, send } => {
            send_msg(&handle, &station, port, bound, send).await
        }
        Command::Recv { port, bound, seconds } => {
            recv_msg(&handle, port, bound, seconds).await.map(|()| 0)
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
            eprintln!("call failed: {failed}");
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
                Received::Data(data) => {
                    out.write_all(&data)?;
                    out.flush()?;
                }
                Received::Closed(closed) => {
                    eprintln!("\nthe call ended: {closed}");
                    break;
                }
                Received::Reset(_) | Received::Lost(_) | Received::Terminal(_) => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "call/tests.rs"]
mod tests;
