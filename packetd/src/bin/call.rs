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

use std::fmt::Display;
use std::io::Write;

use bytes::Bytes;
use clap::Parser;
use urf::ax25::wire::{ClientPid, Path};
use urf::circuit::{loss_shown, reset_shown};
use urf::dial;
use urf::packet;
use urf::packet::calls::{Ax25, Bind, Netrom, Rose};
use urf::packet::link::Link;
use urf::packet::wire::{Malformed, Settings};
use urf::rose::wire as x25;
use urf::station;
use urf::{arngll, ax25, netrom, port, rose};

/// What the call is placed over, or the datagram sent by.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Protocol {
    /// An AX.25 link to a station within reach; with --msg, a UI frame.
    Ax25,
    /// A NET/ROM circuit to a node the network knows a route to.
    Netrom,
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
    client: dial::Address,

    /// The port to transmit on, by the name packetd gives it.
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
    text.parse()
}

fn path(hops: &[String]) -> Result<Path, Refused> {
    let hops = hops.iter().map(|hop| id(hop)).collect::<Result<Vec<_>, _>>()?;
    Path::new(hops).map_err(|hops| Refused::TooManyDigipeaters(hops.len()))
}

fn ham(text: &str) -> Result<arngll::Address, arngll::Error> {
    arngll::Address::parse(text)
}

/// What the operator asked for, read from the arguments together.
#[derive(Debug, PartialEq)]
enum Command {
    Call { station: String, to: Dial, send: Option<String>, seconds: u64 },
    Msg { station: String, send: Outgoing },
    Recv { bound: Bound, seconds: u64 },
}

#[derive(Debug, PartialEq)]
enum Dial {
    Ax25 { from: ax25::wire::Name, dial: ax25::wire::Dial },
    Netrom { name: station::Id, user: station::Id },
    Rose { user: station::Id, dial: x25::Dial },
}

#[derive(Debug, PartialEq)]
enum Outgoing {
    Ui(ax25::wire::Send),
    Arngll(arngll::wire::Send),
}

#[derive(Debug, PartialEq)]
enum Bound {
    Ax25(ax25::wire::Name),
    Arngll(arngll::wire::Name),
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
    X121(#[from] rose::ParseError),
    #[error("{0}")]
    Ham(#[from] arngll::Error),
    #[error("{0}")]
    Port(#[from] port::NameError),
    #[error("{0}")]
    Pid(#[from] Malformed),
    #[error("{0} digipeaters: 8 is the most")]
    TooManyDigipeaters(usize),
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
            let port = port.parse::<port::Name>()?;
            let bound = match self.protocol {
                Protocol::Arngll => Bound::Arngll(arngll::wire::Name {
                    address: ham(from)?,
                    port,
                    groups: Vec::new(),
                    protocols: None,
                }),
                Protocol::Ax25 => Bound::Ax25(ax25::wire::Name::new(id(from)?.into(), vec![port])),
                Protocol::Netrom | Protocol::Rose => return Err(Refused::DatagramByCircuit),
            };
            return Ok(Command::Recv { bound, seconds: self.seconds });
        }
        self.call_command()
    }

    fn msg_command(self, text: String) -> Result<Command, Refused> {
        let (Some(station), Some(from)) = (self.station, self.from) else {
            return Err(Refused::MsgNeedsStations);
        };
        let port = self.port.ok_or(Refused::MsgNeedsPort)?.parse::<port::Name>()?;
        let send = match self.protocol {
            Protocol::Arngll => Outgoing::Arngll(arngll::wire::Send {
                port,
                source: ham(&from)?,
                destination: arngll::wire::Destination::Station(ham(&station)?),
                relay: self.relay.as_deref().map(ham).transpose()?,
                acknowledge: Some(!self.no_ack),
                payload: Bytes::from(text),
                mode: None,
                protocol: None,
            }),
            Protocol::Ax25 => Outgoing::Ui(ax25::wire::Send {
                port,
                source: id(&from)?,
                destination: id(&station)?,
                via: path(&self.digipeaters)?,
                pid: ClientPid::try_from(self.pid.unwrap_or(0xF0))?,
                info: Bytes::from(text),
                mode: None,
            }),
            Protocol::Netrom | Protocol::Rose => return Err(Refused::DatagramByCircuit),
        };
        Ok(Command::Msg { station, send })
    }

    fn call_command(self) -> Result<Command, Refused> {
        let (Some(station), Some(from)) = (self.station, self.from) else {
            return Err(Refused::CallNeedsStations);
        };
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
            Protocol::Arngll => return Err(Refused::ArngllNotConnected),
        };
        Ok(Command::Call { station, to, send: self.send, seconds: self.seconds })
    }
}

fn ax25_shown(ui: &ax25::wire::Received) -> String {
    let pid = format!(" pid {:#04x}", ui.pid);
    let (src, dst) = (ui.source, ui.destination);
    if ui.via.is_empty() {
        return format!("AX.25 {src} > {dst}{pid}");
    }
    let via: Vec<String> = ui.via.iter().map(|hop| hop.id.to_string()).collect();
    format!("AX.25 {src} > {dst} via {}{pid}", via.join(","))
}

fn arngll_shown(packet: &arngll::wire::Received) -> String {
    let destination = match &packet.destination {
        arngll::wire::Destination::Station(station) => station.to_string(),
        arngll::wire::Destination::AllStations => "all stations".into(),
        arngll::wire::Destination::Group(group) => format!("group {group}"),
    };
    let relayed = packet.relayed.as_ref().map(|relayed| {
        let way = relayed.direction.map(|way| format!(", {way}")).unwrap_or_default();
        format!(" via {}{way}", relayed.relay)
    });
    format!("ARNGLL {} > {destination}{}", packet.source, relayed.unwrap_or_default())
}

fn arngll_sent(station: &str, port: &port::Name, sent: arngll::wire::Sent) -> String {
    match sent {
        arngll::wire::Sent { acknowledged: true, tries } => {
            format!("acknowledged by {station} on port {port}, try {tries}")
        }
        arngll::wire::Sent { tries, .. } if tries > 1 => {
            format!("no acknowledgment from {station} after {tries} tries")
        }
        arngll::wire::Sent { .. } => format!("sent to {station} on port {port}, unacknowledged"),
    }
}

async fn send_msg(handle: &packet::Handle, station: &str, send: Outgoing) -> i32 {
    let sent = match send {
        Outgoing::Ui(ui) => {
            let port = ui.port.clone();
            handle.send(ui).await.map(|()| format!("sent to {station} on port {port}"))
        }
        Outgoing::Arngll(packet) => {
            let port = packet.port.clone();
            handle.send_arngll(packet).await.map(|sent| arngll_sent(station, &port, sent))
        }
    };
    match sent {
        Ok(said) => {
            eprintln!("{said}");
            0
        }
        Err(why) => {
            eprintln!("not sent: {why}");
            1
        }
    }
}

enum Listening {
    Ax25(packet::Endpoint<Ax25>),
    Arngll(packet::Endpoint<arngll::wire::Arngll>),
}

impl Listening {
    async fn open(handle: &packet::Handle, bound: Bound) -> Result<Self, packet::Error> {
        Ok(match bound {
            Bound::Ax25(name) => {
                let bind = Bind { name, backlog: None, answer_time: None };
                Self::Ax25(handle.bind(bind).await?)
            }
            Bound::Arngll(name) => Self::Arngll(handle.bind(arngll::wire::Bind { name }).await?),
        })
    }

    async fn heard(&mut self) -> Option<(String, port::Name, Bytes)> {
        loop {
            match self {
                Self::Ax25(endpoint) => {
                    if let packet::Arrival::Packet(ui) = endpoint.next().await? {
                        return Some((ax25_shown(&ui), ui.port, ui.info));
                    }
                }
                Self::Arngll(endpoint) => {
                    if let arngll::wire::ListenEvent::Received(packet) = endpoint.next().await? {
                        return Some((arngll_shown(&packet), packet.port, packet.payload));
                    }
                }
            }
        }
    }
}

async fn recv_msg(handle: &packet::Handle, bound: Bound, seconds: u64) -> anyhow::Result<()> {
    let mut listening = Listening::open(handle, bound).await?;
    eprintln!("listening for {seconds}s");
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(deadline);
    let mut out = std::io::stdout();
    loop {
        let heard = tokio::select! {
            () = &mut deadline => break,
            heard = listening.heard() => heard,
        };
        let Some((who, port, payload)) = heard else {
            eprintln!("the node stopped");
            break;
        };
        writeln!(out, "{who} on port {port}: {}", String::from_utf8_lossy(&payload))?;
        out.flush()?;
    }
    Ok(())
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
    let outcome = match command {
        Command::Msg { station, send } => Ok(send_msg(&handle, &station, send).await),
        Command::Recv { bound, seconds } => recv_msg(&handle, bound, seconds).await.map(|()| 0),
        Command::Call { station, to, send, seconds } => {
            let asked = Asked { station, send, seconds };
            match to {
                Dial::Ax25 { from, dial } => {
                    talk(handle.call::<Ax25>(from, dial).await, asked).await
                }
                Dial::Netrom { name, user } => {
                    talk(handle.call_node_or_alias(name, user, Settings::stream()).await, asked)
                        .await
                }
                Dial::Rose { user, dial } => talk(handle.call_rose(user, dial).await, asked).await,
            }
        }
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
