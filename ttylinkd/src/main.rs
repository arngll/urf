// SPDX-License-Identifier: ISC

//! ttylinkd — the station answering a call from a person.
//!
//! Design: [keyboard-to-keyboard](/docs/sessiond/design/keyboard-to-keyboard.md)
//!
//! A client of the session interface, as ubbnode is.  It registers the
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
use urf::circuit::{Circuit, Reader, Received, Terminal};
use urf::config::ttylinkd::Config;
use urf::engine::{Attached, Listeners};
use urf::identity;
use urf::transport::{Address, Connector, Protocol};
use urf::transport::{Answered, Info, Router};
use urf::tty;
use urf::types::station;

/// How much a circuit or a terminal holds before it waits.
const QUEUE: usize = 64;

#[derive(clap::Parser)]
#[command(name = "ttylinkd")]
struct Args {
    config: std::path::PathBuf,
    #[arg(long, help = "Check the configuration, say what would run, and exit")]
    check: bool,
}

fn read(path: &std::path::Path) -> anyhow::Result<Config> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(urf::config::parse_kdl_ttylinkd_config(&text)?)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = <Args as clap::Parser>::parse();
    let signals =
        urf::shutdown::Signals::register().context("Failed to install signal handlers")?;
    let config = Arc::new(read(&args.config)?);
    if args.check {
        println!("{}", urf::config::ttylinkd::summary(&config).join("\n"));
        return Ok(());
    }

    // The station's one way of setting up logging, so a workspace
    // that unifies features does not end up with two loggers.
    let _telemetry = urf::telemetry::init("ttylinkd", &urf::telemetry::TelemetryConfig::default())?;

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
            operator_session(read, write, operators, who, from).await;
        });
    }
}

async fn to_operator<W>(mut write: W, mut out: mpsc::Receiver<Bytes>)
where
    W: tokio::io::AsyncWrite + Unpin,
{
    while let Some(data) = out.recv().await {
        if write.write_all(&data).await.is_err() {
            break;
        }
    }
}

async fn from_operator<R>(mut read: R, feed: mpsc::Sender<Bytes>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut buf = [0u8; 1024];
    loop {
        match read.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if feed.send(Bytes::copy_from_slice(&buf[..n])).await.is_err() {
                    break;
                }
            }
        }
    }
}

async fn operator_session<R, W>(
    read: R,
    mut write: W,
    operators: Operators,
    who: station::Callsign,
    from: std::net::SocketAddr,
) where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (to_terminal, out) = mpsc::channel::<Bytes>(QUEUE);
    let to_terminal_too = to_terminal.clone();
    let Some(id) = operators.attach(who, to_terminal).await else {
        log::error!("operator {who}: no operators task to hold the terminal");
        let _ = write.write_all(b"ttylinkd: the station is shutting down.\r\n").await;
        return;
    };
    log::info!("operator {who} ({id}) attached a terminal from {from}");
    let _ = write.write_all(format!("ttylinkd: {who}, waiting for a call.\r\n").as_bytes()).await;

    let writing = tokio::spawn(to_operator(write, out));

    let config = tty::Config {
        echo: None,
        line_ending: tty::LineEnding::CrLf,
        mode: tty::Mode::Cooked,
        charset: tty::Charset::Ascii,
    };
    let (lines, typing, feed) = tty::spawn(config, ToTerminal(to_terminal_too));
    let mut typed = tty::Tty::new(lines, typing);
    let feeding = tokio::spawn(from_operator(read, feed));

    // The terminal is held until the operator drops it; what
    // they type while no call is up is theirs to keep.
    while let Ok(line) = typed.read_line().await {
        if let Some(talking) = operators.typed(id).await {
            let mut said = line.to_vec();
            said.push(b'\n');
            let _ = talking.write_text(Bytes::from(said)).await;
        }
    }
    feeding.abort();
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
        let caller = Caller {
            terminal: matches!(info.protocol, Protocol::Telnet | Protocol::Ssh),
            local_echo: info.local_echo,
            who: info.user.map_or(info.remote, Address::Station),
        };
        tokio::spawn(serve(Arc::clone(&self.config), self.operators.clone(), caller, circuit));
        Answered::Transfer
    }
}

struct Caller {
    who: Address,
    terminal: bool,
    local_echo: bool,
}

fn tty_config(caller: &Caller) -> tty::Config {
    let echo = (caller.terminal && !caller.local_echo).then_some(tty::EchoPolicy::Character);
    let line_ending = if caller.terminal { tty::LineEnding::CrLf } else { tty::LineEnding::Cr };
    tty::Config { echo, line_ending, mode: tty::Mode::Cooked, charset: tty::Charset::Ascii }
}

/// Answer one call: put an operator on it, or say why not.
async fn serve(config: Arc<Config>, operators: Operators, caller: Caller, circuit: Circuit) {
    let (sender, reader) = circuit.split();
    let (lines, to_caller, feed) = tty::spawn(tty_config(&caller), ToCircuit(sender.clone()));
    let who = caller.who;
    let mut tty = tty::Tty::new(lines, to_caller.clone());
    let Taken { id, who: operator, to_terminal } = match operators.answer(to_caller.clone()).await {
        Ok(taken) => taken,
        Err(why) => {
            let said = match why {
                Unanswered::Busy => &config.talk.busy,
                Unanswered::Away => &config.talk.away,
            };
            log::info!("{who}: {why:?}, with {} terminal(s) attached", operators.attached().await);
            let _ = tty.send(&format!("{said}\n")).await;
            let _ = tty.flush().await;
            sender.disconnect();
            return;
        }
    };
    tokio::spawn(from_circuit(reader, feed, to_caller));

    log::info!("{who} is talking to operator {operator} ({id})");
    let _ = to_terminal.send(Bytes::from(format!("{} {who}\r\n", config.talk.offer))).await;
    let _ = tty.send(&format!("{operator} here.  Go ahead.\n")).await;

    // From here it is a relay: what the caller sends reaches the
    // terminal, and what the terminal types reaches the caller.
    while let Ok(line) = tty.read_line().await {
        let mut said = line.to_vec();
        said.extend_from_slice(b"\r\n");
        if to_terminal.send(Bytes::from(said)).await.is_err() {
            break;
        }
    }

    let _ = to_terminal.send(Bytes::from(format!("*** {who} hung up.\r\n"))).await;
    operators.done(id).await;
    sender.disconnect();
    log::info!("{who} hung up on operator {operator} ({id})");
}

struct ToCircuit(urf::circuit::Sender);

impl tty::NetworkHandle for ToCircuit {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.0.send(Bytes::copy_from_slice(data)).await;
    }

    async fn flush(&mut self) {}

    async fn set_mode(&mut self, mode: tty::Mode) {
        let _ = self.0.set_terminal(Terminal::Binary(mode == tty::Mode::Raw)).await;
    }
}

struct ToTerminal(mpsc::Sender<Bytes>);

impl tty::NetworkHandle for ToTerminal {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.0.send(Bytes::copy_from_slice(data)).await;
    }

    async fn flush(&mut self) {}

    async fn set_mode(&mut self, _mode: tty::Mode) {}
}

async fn from_circuit(mut reader: Box<dyn Reader>, feed: mpsc::Sender<Bytes>, tty: tty::TtyWriter) {
    loop {
        match reader.recv().await {
            Ok(Received::Data(data)) => {
                if feed.send(data).await.is_err() {
                    break;
                }
            }
            Ok(Received::Terminal(Terminal::LocalEcho(echoes))) => {
                if tty.set_echo((!echoes).then_some(tty::EchoPolicy::Character)).await.is_err() {
                    break;
                }
            }
            Ok(
                Received::Reset(_) | Received::Lost(_) | Received::Terminal(Terminal::Binary(_)),
            ) => {}
            Ok(Received::Closed(_)) | Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncRead, DuplexStream};
    use urf::circuit::pair;

    fn config() -> Arc<Config> {
        let text = r#"
daemon {
    address unix "/run/packetd/sessions.sock"
}
talk {
    address ax25 "KZ2X-4"
    operator {
        address tcp "127.0.0.1" 9030
        callsign "KZ2X"
        identity "/var/lib/ubbnode/identity.db"
    }
}
"#;
        Arc::new(urf::config::parse_kdl_ttylinkd_config(text).unwrap())
    }

    fn caller(terminal: bool, local_echo: bool) -> Caller {
        Caller { who: Address::Station(station::Id::parse("N7LEM").unwrap()), terminal, local_echo }
    }

    async fn read_until(
        stream: &mut (impl AsyncRead + Unpin),
        heard: &mut Vec<u8>,
        needle: &[u8],
    ) -> Vec<u8> {
        let mut chunk = [0u8; 256];
        tokio::time::timeout(Duration::from_secs(5), async {
            while !heard.windows(needle.len()).any(|w| w == needle) {
                let n = stream.read(&mut chunk).await.unwrap();
                assert!(n > 0, "the terminal closed before {needle:?}: {heard:?}");
                heard.extend_from_slice(&chunk[..n]);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {needle:?} within five seconds: {heard:?}"));
        let end = heard.windows(needle.len()).position(|w| w == needle).unwrap() + needle.len();
        heard.drain(..end).collect()
    }

    async fn hear_until(circuit: &mut Circuit, heard: &mut Vec<u8>, needle: &[u8]) -> Vec<u8> {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !heard.windows(needle.len()).any(|w| w == needle) {
                match circuit.recv().await {
                    Ok(Received::Data(data)) => heard.extend_from_slice(&data),
                    Ok(_) => {}
                    Err(e) => panic!("the circuit ended before {needle:?}: {e} {heard:?}"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {needle:?} within five seconds: {heard:?}"));
        let end = heard.windows(needle.len()).position(|w| w == needle).unwrap() + needle.len();
        heard.drain(..end).collect()
    }

    struct Talking {
        terminal: DuplexStream,
        at_terminal: Vec<u8>,
        circuit: Circuit,
        on_circuit: Vec<u8>,
    }

    async fn talking(caller: Caller) -> Talking {
        let operators = Operators::spawn(std::num::NonZeroUsize::MIN);
        let (mut terminal, shack) = tokio::io::duplex(4096);
        let (read, write) = tokio::io::split(shack);
        let who = station::Callsign::new("KZ2X").unwrap();
        tokio::spawn(operator_session(
            read,
            write,
            operators.clone(),
            who,
            ([127, 0, 0, 1], 0).into(),
        ));
        let mut at_terminal = Vec::new();
        read_until(&mut terminal, &mut at_terminal, b"waiting for a call.\r\n").await;

        let (mut circuit, theirs) = pair(16);
        tokio::spawn(serve(config(), operators, caller, theirs));
        let mut on_circuit = Vec::new();
        hear_until(&mut circuit, &mut on_circuit, b"Go ahead.").await;
        read_until(&mut terminal, &mut at_terminal, b"N7LEM\r\n").await;
        Talking { terminal, at_terminal, circuit, on_circuit }
    }

    #[tokio::test]
    async fn a_radio_callers_edited_line_reaches_the_operator_whole_and_is_not_echoed() {
        let mut talk = talking(caller(false, false)).await;
        talk.circuit.send(Bytes::from_static(b"helo\x08lo\r")).await.unwrap();
        let line = read_until(&mut talk.terminal, &mut talk.at_terminal, b"\r\n").await;
        assert_eq!(line, b"hello\r\n");

        talk.terminal.write_all(b"hi\x7fi there\r").await.unwrap();
        let said = hear_until(&mut talk.circuit, &mut talk.on_circuit, b"there\r").await;
        assert_eq!(said, b"\rhi there\r", "nothing echoed, and the line ends CR");
    }

    #[tokio::test]
    async fn a_telnet_caller_is_echoed_and_its_lines_end_crlf() {
        let mut talk = talking(caller(true, false)).await;
        talk.circuit.send(Bytes::from_static(b"abc\r")).await.unwrap();
        let echoed = hear_until(&mut talk.circuit, &mut talk.on_circuit, b"abc\r\n").await;
        assert_eq!(echoed, b"\r\nabc\r\n");
        let line = read_until(&mut talk.terminal, &mut talk.at_terminal, b"\r\n").await;
        assert_eq!(line, b"abc\r\n");

        talk.terminal.write_all(b"ok\r").await.unwrap();
        let said = hear_until(&mut talk.circuit, &mut talk.on_circuit, b"ok\r\n").await;
        assert_eq!(said, b"ok\r\n");
    }

    #[tokio::test]
    async fn a_telnet_caller_that_echoes_for_itself_is_not_echoed() {
        let mut talk = talking(caller(true, true)).await;
        talk.circuit.send(Bytes::from_static(b"abc\r")).await.unwrap();
        let line = read_until(&mut talk.terminal, &mut talk.at_terminal, b"\r\n").await;
        assert_eq!(line, b"abc\r\n");
        talk.terminal.write_all(b"ok\r").await.unwrap();
        let said = hear_until(&mut talk.circuit, &mut talk.on_circuit, b"ok\r\n").await;
        assert_eq!(said, b"\r\nok\r\n", "only the greeting's end and the operator's line");
    }
}
