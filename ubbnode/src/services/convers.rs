// SPDX-License-Identifier: ISC

//! The CONVERS conference as a task.
//!
//! Design: [convers](/docs/sessiond/design/convers.md)
//!
//! The task owns the [`Conference`] and every circuit it can reach,
//! the people and the other conference hosts alike.  Nothing else
//! touches either, so there are no locks: sessions and link tasks
//! send commands and the task answers them.
//!
//! Which circuit holds which is not asked here.  A line goes to the
//! conference as it arrived, and the conference tells a host from a
//! person by what it sends.
//!
//! One task per configured link keeps that link up: it opens a
//! circuit, relays lines until it ends, and opens it again after
//! `RELINK`.

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};

use crate::convers::protocol::Channel;

use crate::convers::Conference;
use crate::convers::Id;
use crate::convers::Say;
use crate::convers::protocol::Host;
use urf::circuit::Received;
use urf::circuit::lines;
use urf::transport::Connector;
use urf::transport::Endpoint;
use urf::transport::EngineError;
use urf::types::config::ConversConfig;
use urf::types::station;
use urf::types::time::Clock;

/// Capacity for the conference command channel.
const CMD_CHANNEL_CAPACITY: usize = 64;

/// How much one caller or link holds before the task waits.
const QUEUE: usize = 64;

/// How long to wait before opening a link again.
const RELINK: std::time::Duration = std::time::Duration::from_secs(30);

const LOOPED_AT_MOST: std::time::Duration = std::time::Duration::from_secs(600);

const STAYED_UP: jiff::SignedDuration = jiff::SignedDuration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    Lost,
    Looped,
}

struct Relink {
    clock: Clock,
    since: jiff::Timestamp,
    after_loop: Option<std::time::Duration>,
}

impl Relink {
    fn new(clock: Clock) -> Self {
        let since = clock.now();
        Self { clock, since, after_loop: None }
    }

    fn linked(&mut self) {
        self.since = self.clock.now();
    }

    fn ended(&mut self, how: Ended) -> std::time::Duration {
        if self.clock.now().duration_since(self.since) >= STAYED_UP {
            self.after_loop = None;
        }
        match how {
            Ended::Lost => RELINK,
            Ended::Looped => {
                let wait =
                    self.after_loop.map_or(2 * RELINK, |last| (2 * last).min(LOOPED_AT_MOST));
                self.after_loop = Some(wait);
                wait
            }
        }
    }
}

/// Commands sent to the conference task.
#[derive(Debug)]
enum Command {
    /// A circuit arrived, reachable on `to_them`.
    Arrived { to_them: mpsc::Sender<Bytes>, name: Option<String>, reply: oneshot::Sender<Id> },
    /// A whole line off a circuit, from a caller or from a host.
    Arrival { id: Id, line: Vec<u8> },
    /// A circuit ended.
    Left { id: Id },
    /// A link this station opened came up, reachable on `to_host`.
    Linked { link: Id, to_host: mpsc::Sender<Bytes> },
    /// A link this station opened went down.
    Unlinked { link: Id, ended: oneshot::Sender<Ended> },
}

enum Circuit {
    Open(mpsc::Sender<Bytes>),
    LetGo,
}

/// Clone-friendly handle for reaching the conference task.
#[derive(Debug, Clone)]
pub struct Handle {
    cmd_tx: mpsc::Sender<Command>,
}

impl Handle {
    /// A circuit arrived, reachable on `to_them`.
    ///
    /// Whether it holds a person or another host is not asked here:
    /// the conference learns that from what the circuit sends.
    pub(crate) async fn arrived(&self, to_them: mpsc::Sender<Bytes>) -> Option<Id> {
        self.arrive(to_them, None).await
    }

    pub(crate) async fn signed_on(
        &self,
        to_them: mpsc::Sender<Bytes>,
        caller: &station::Id,
    ) -> Option<Id> {
        self.arrive(to_them, Some(caller.operator().to_string().to_ascii_lowercase())).await
    }

    async fn arrive(&self, to_them: mpsc::Sender<Bytes>, name: Option<String>) -> Option<Id> {
        let (reply, answer) = oneshot::channel();
        self.cmd_tx.send(Command::Arrived { to_them, name, reply }).await.ok()?;
        answer.await.ok()
    }

    /// A whole line off a circuit.
    pub(crate) async fn arrival(&self, id: Id, line: Vec<u8>) {
        let _ = self.cmd_tx.send(Command::Arrival { id, line }).await;
    }

    /// This circuit is gone.
    pub(crate) async fn left(&self, id: Id) {
        let _ = self.cmd_tx.send(Command::Left { id }).await;
    }
}

/// Spawn the conference task and the task for each configured link.
///
/// The conference goes by `config.host` on the wire, or the station's
/// callsign lowercased when the configuration names none.
pub fn spawn(
    config: &ConversConfig,
    local: &station::Id,
    connector: &Arc<dyn Connector>,
    cancel: tokio_util::sync::CancellationToken,
) -> Handle {
    let host =
        config.host.clone().unwrap_or_else(|| local.operator().to_string().to_ascii_lowercase());
    let names = channel_names(&config.channels);
    let clock = Clock::system();
    let conference = Conference::new(&host, names, clock.clone());

    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);

    // Links are named first, so a caller never takes a link's name.
    for (which, dst) in config.links.iter().enumerate() {
        let link = Id(which as u64 + 1);
        tokio::spawn(run_link(
            link,
            dst.clone(),
            local.clone(),
            cmd_tx.clone(),
            connector.clone(),
            Relink::new(clock.clone()),
            cancel.clone(),
        ));
    }
    let first_caller = Id(config.links.len() as u64 + 1);

    tokio::spawn(run(conference, cmd_rx, first_caller, cancel));

    Handle { cmd_tx }
}

fn channel_names(numbers: &BTreeMap<String, u32>) -> BTreeMap<String, Channel> {
    numbers.iter().map(|(name, &number)| (name.clone(), Channel(number))).collect()
}

/// The conference task.
async fn run(
    mut conference: Conference,
    mut cmd_rx: mpsc::Receiver<Command>,
    first_caller: Id,
    cancel: tokio_util::sync::CancellationToken,
) {
    // Every circuit the conference can reach, person or host alike.
    let mut reach: BTreeMap<Id, Circuit> = BTreeMap::new();
    let mut next = first_caller;

    loop {
        let command = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            command = cmd_rx.recv() => match command {
                Some(command) => command,
                None => break,
            },
        };

        match command {
            Command::Arrived { to_them, name, reply } => {
                let id = next;
                next = Id(next.0 + 1);
                reach.insert(id, Circuit::Open(to_them));
                if reply.send(id).is_err() {
                    reach.remove(&id);
                    continue;
                }
                let said = match name {
                    Some(name) => conference.signed_on(id, &name),
                    None => conference.arrived(id),
                };
                deliver(&conference, &mut reach, said, None).await;
            }
            Command::Arrival { id, line } => {
                let said = conference.arrived_on(id, &line);
                deliver(&conference, &mut reach, said, Some(id)).await;
            }
            Command::Left { id } => {
                let said = conference.left(id);
                deliver(&conference, &mut reach, said, Some(id)).await;
                reach.remove(&id);
            }
            Command::Linked { link, to_host } => {
                reach.insert(link, Circuit::Open(to_host));
                let said = conference.linked(link);
                deliver(&conference, &mut reach, said, None).await;
            }
            Command::Unlinked { link, ended } => {
                let how = match reach.remove(&link) {
                    Some(Circuit::LetGo) => Ended::Looped,
                    Some(Circuit::Open(_)) | None => Ended::Lost,
                };
                let _ = ended.send(how);
                let said = conference.unlinked(link);
                deliver(&conference, &mut reach, said, Some(link)).await;
            }
        }
    }
    log::info!("the conference is closing");
}

/// Say what the conference wants said.
///
/// A caller the conference has closed is dropped, which is what ends
/// their session: the mode sees its channel close.
async fn deliver(
    conference: &Conference,
    reach: &mut BTreeMap<Id, Circuit>,
    said: Vec<Say>,
    from: Option<Id>,
) {
    for one in said {
        match one {
            Say::To(id, text) => {
                say(reach, id, Bytes::from(crlf(&text))).await;
            }
            Say::Channel(channel, except, text) => {
                let line = Bytes::from(crlf(&text));
                for id in conference.on(channel).into_iter().filter(|id| Some(*id) != except) {
                    say(reach, id, line.clone()).await;
                }
            }
            Say::Hosts(message) => {
                let line = Bytes::from(message.encode());
                for id in conference.hosts().into_iter().filter(|id| Some(*id) != from) {
                    say(reach, id, line.clone()).await;
                }
            }
            Say::ToHost(id, message) => {
                if let Host::Loop { looped, via, .. } = &message {
                    log::warn!(
                        "the conference closed a link that loops: {looped} was already heard through {via}"
                    );
                }
                say(reach, id, Bytes::from(message.encode())).await;
            }
            Say::Close(id) => {
                reach.insert(id, Circuit::LetGo);
            }
        }
    }
}

/// Send one line to one circuit, forgetting a circuit that is gone.
async fn say(reach: &mut BTreeMap<Id, Circuit>, id: Id, line: Bytes) {
    if let Some(Circuit::Open(to)) = reach.get(&id)
        && to.send(line).await.is_err()
    {
        reach.remove(&id);
    }
}

/// What a terminal expects at the end of a line.
fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n")
}

/// Keep a link to another host up, opening it again when it is lost.
async fn run_link(
    link: Id,
    dst: station::Id,
    local: station::Id,
    cmd_tx: mpsc::Sender<Command>,
    connector: Arc<dyn Connector>,
    mut relink: Relink,
    cancel: tokio_util::sync::CancellationToken,
) {
    loop {
        match open(link, &dst, &local, &cmd_tx, connector.as_ref(), &mut relink, &cancel).await {
            Ok(()) => log::info!("the conference link to {dst} ended"),
            Err(e) => log::warn!("the conference link to {dst} is not up: {e}"),
        }
        let (ended, how) = oneshot::channel();
        if cmd_tx.send(Command::Unlinked { link, ended }).await.is_err() {
            return;
        }
        let Ok(how) = how.await else {
            return;
        };
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(relink.ended(how)) => {}
        }
    }
}

/// Open one link and relay it until it ends.
///
/// The conference greets the far end as the link comes up, which is
/// what says we are a host and not a person; this task only carries
/// the lines.
async fn open(
    link: Id,
    dst: &station::Id,
    local: &station::Id,
    cmd_tx: &mpsc::Sender<Command>,
    connector: &dyn Connector,
    relink: &mut Relink,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), EngineError> {
    let established =
        connector.connect(Endpoint::Netrom { dst: dst.clone(), user: local.clone() }).await?;
    let mut circuit = established.circuit;
    log::info!("the conference is linked to {dst}");
    relink.linked();

    let (to_host, mut outbound) = mpsc::channel::<Bytes>(QUEUE);
    if cmd_tx.send(Command::Linked { link, to_host }).await.is_err() {
        circuit.disconnect();
        return Ok(());
    }

    let mut held = Vec::new();
    loop {
        tokio::select! {
            biased;

            () = cancel.cancelled() => break,

            outgoing = outbound.recv() => match outgoing {
                Some(line) => {
                    if circuit.send(line).await.is_err() {
                        break;
                    }
                }
                None => break,
            },

            incoming = circuit.recv() => match incoming {
                Ok(Received::Data(data)) => {
                    held.extend_from_slice(&data);
                    for line in lines(&mut held, b"\r\n") {
                        if cmd_tx.send(Command::Arrival { id: link, line }).await.is_err() {
                            break;
                        }
                    }
                }
                Ok(Received::Terminal(_)) => {}
                Ok(Received::Reset(_) | Received::Lost(_) | Received::Closed(_)) | Err(_) => break,
            },
        }
    }
    circuit.disconnect();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use jiff::{SignedDuration, Timestamp};

    use super::*;

    fn relink() -> (Relink, Arc<Mutex<Timestamp>>) {
        let at = Arc::new(Mutex::new(Timestamp::constant(1_700_000_000, 0)));
        (Relink::new(Clock::following(Arc::clone(&at))), at)
    }

    fn up_for(relink: &mut Relink, at: &Mutex<Timestamp>, secs: i64, how: Ended) -> Duration {
        relink.linked();
        let now = *at.lock().unwrap();
        *at.lock().unwrap() = now.checked_add(SignedDuration::from_secs(secs)).unwrap();
        relink.ended(how)
    }

    #[test]
    fn a_link_closed_as_a_loop_waits_twice_as_long_each_time_up_to_ten_minutes() {
        let (mut relink, at) = relink();
        let waits: Vec<u64> =
            (0..6).map(|_| up_for(&mut relink, &at, 5, Ended::Looped).as_secs()).collect();
        assert_eq!(waits, vec![60, 120, 240, 480, 600, 600]);
    }

    #[test]
    fn a_link_that_stays_up_ten_minutes_starts_over() {
        let (mut relink, at) = relink();
        up_for(&mut relink, &at, 5, Ended::Looped);
        up_for(&mut relink, &at, 5, Ended::Looped);
        assert_eq!(up_for(&mut relink, &at, 600, Ended::Lost), Duration::from_secs(30));
        assert_eq!(up_for(&mut relink, &at, 5, Ended::Looped), Duration::from_secs(60));
    }

    #[test]
    fn a_link_lost_soon_after_a_loop_is_retried_as_usual_but_the_loop_is_remembered() {
        let (mut relink, at) = relink();
        up_for(&mut relink, &at, 5, Ended::Looped);
        assert_eq!(up_for(&mut relink, &at, 5, Ended::Lost), Duration::from_secs(30));
        assert_eq!(up_for(&mut relink, &at, 5, Ended::Looped), Duration::from_secs(120));
    }
}
