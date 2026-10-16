// SPDX-License-Identifier: ISC

//! The CONVERS conference as a task.
//!
//! Design: [convers](/docs/ubbnode/design/convers.md)
//!
//! One task per configured link keeps that link up: it opens a
//! circuit, relays lines until it ends, and opens it again after
//! `RELINK`.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};

use super::conference::{Conference, Id, Say};
use crate::backlog::{self, Limits, Overrun};
use crate::bus::{Bus, Component, Heard, Published};
use urf::circuit::{Circuit, Received, lines};
use urf::config::ConversConfig;
use urf::convers::protocol::{Channel, Host};
use urf::packet::ProtocolError;
use urf::station::bus::{Conference as Which, Down, Event, Member, Node as Where, Topic};
use urf::transport::Endpoint;
use urf::types::station;
use urf::types::time::Clock;

/// Capacity for the conference command channel.
const CMD_CHANNEL_CAPACITY: usize = 64;

/// How long to wait before opening a link again.
const RELINK: std::time::Duration = std::time::Duration::from_secs(30);

const LOOPED_AT_MOST: std::time::Duration = std::time::Duration::from_secs(600);

const STAYED_UP: jiff::SignedDuration = jiff::SignedDuration::from_secs(600);

const HISTORY: usize = 1440;

const LINK: Limits = Limits { limit: 64, cap: 1024, period: std::time::Duration::from_secs(60) };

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

enum Command {
    Arrival { id: Id, line: Vec<u8> },
    Linked { link: Id, to_host: backlog::Writer<Bytes> },
    Unlinked { link: Id, ended: oneshot::Sender<Ended> },
}

#[derive(Clone)]
pub(crate) struct Handle {
    answered: mpsc::Sender<Circuit>,
    partners: Arc<Vec<station::Id>>,
}

impl Handle {
    pub(crate) async fn answer(
        &self,
        caller: &station::Id,
        circuit: Circuit,
    ) -> Result<(), Circuit> {
        if !self.partners.contains(caller) {
            return Err(circuit);
        }
        self.answered.send(circuit).await.map_err(|mpsc::error::SendError(circuit)| circuit)
    }
}

pub(crate) fn spawn(
    config: &ConversConfig,
    local: &station::Id,
    packet: Option<Arc<urf::packet::Protocol>>,
    bus: &Bus,
    clock: Clock,
    cancel: tokio_util::sync::CancellationToken,
) -> Handle {
    let host =
        config.host.clone().unwrap_or_else(|| local.operator().to_string().to_ascii_lowercase());
    let conference = Conference::new(&host, clock.clone());
    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);
    for (which, dst) in config.links.iter().enumerate() {
        let link = Id(which as u64 + 1);
        tokio::spawn(run_link(
            link,
            *dst,
            *local,
            cmd_tx.clone(),
            packet.clone(),
            Relink::new(clock.clone()),
            cancel.clone(),
        ));
    }
    let task = Convers {
        conference,
        bus: bus.component(Which::Convers),
        clock,
        reach: BTreeMap::new(),
        next: Id(config.links.len() as u64 + 1),
        history: BTreeMap::new(),
        cmd_tx: cmd_tx.clone(),
    };
    let (answered, calls) = mpsc::channel(1);
    tokio::spawn(task.run(cmd_rx, calls, cancel));
    Handle { answered, partners: Arc::new(config.links.clone()) }
}

enum Reach {
    Open(backlog::Writer<Bytes>),
    LetGo,
}

struct Convers {
    conference: Conference,
    bus: Component,
    clock: Clock,
    reach: BTreeMap<Id, Reach>,
    next: Id,
    history: BTreeMap<Channel, VecDeque<Down>>,
    cmd_tx: mpsc::Sender<Command>,
}

impl Convers {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::Receiver<Command>,
        mut calls: mpsc::Receiver<Circuit>,
        cancel: tokio_util::sync::CancellationToken,
    ) {
        loop {
            let said = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                Some(command) = cmd_rx.recv() => self.command(command),
                Some(circuit) = calls.recv() => self.answered(circuit),
                Some(heard) = self.bus.recv() => self.heard(heard),
                else => break,
            };
            self.deliver(said).await;
        }
        log::info!("the conference is closing");
    }

    fn answered(&mut self, circuit: Circuit) -> (Vec<Say>, Option<Id>) {
        let id = self.next;
        self.next = Id(self.next.0 + 1);
        let (to_host, outbound) = backlog::backlog(LINK);
        self.reach.insert(id, Reach::Open(to_host));
        self.conference.answered(id);
        tokio::spawn(carry(id, circuit, outbound, self.cmd_tx.clone(), None));
        (Vec::new(), None)
    }

    fn command(&mut self, command: Command) -> (Vec<Say>, Option<Id>) {
        match command {
            Command::Arrival { id, line } => (self.conference.heard(id, &line), Some(id)),
            Command::Linked { link, to_host } => {
                self.reach.insert(link, Reach::Open(to_host));
                (self.conference.linked(link), None)
            }
            Command::Unlinked { link, ended } => {
                let how = match self.reach.remove(&link) {
                    Some(Reach::LetGo) => Ended::Looped,
                    Some(Reach::Open(_)) | None => Ended::Lost,
                };
                let _ = ended.send(how);
                (self.conference.unlinked(link), Some(link))
            }
        }
    }

    fn heard(&mut self, heard: Heard) -> (Vec<Say>, Option<Id>) {
        let down = match heard {
            Heard::HistoryAsked { client, topic: Topic::Convers(channel) } => {
                let lines = self.history.get(&channel).map(|lines| lines.iter().cloned().collect());
                self.bus.replay(client, lines.unwrap_or_default());
                return (Vec::new(), None);
            }
            Heard::HistoryAsked { .. } => return (Vec::new(), None),
            Heard::Down(down) => *down,
        };
        let here = |member: &Member| (member.node == Where::Here).then(|| member.callsign.clone());
        let said = match &down.event {
            Event::Arrived { topic: Topic::Convers(to), member } => match here(member) {
                Some(callsign) => self.conference.joined(&callsign, &member.attributes, *to),
                None => Vec::new(),
            },
            Event::Departed { topic: Topic::Convers(from), member } => match here(member) {
                Some(callsign) => self.departed(&callsign, *from),
                None => Vec::new(),
            },
            Event::Changed { member, .. } => match here(member) {
                Some(callsign) => self.conference.changed(&callsign, &member.attributes),
                None => Vec::new(),
            },
            Event::Said { from, kind, text, to, .. } => {
                let said = match here(from) {
                    Some(callsign) => self.conference.said(&callsign, *kind, text, to.as_deref()),
                    None => Vec::new(),
                };
                self.remember(down.clone());
                said
            }
            Event::Invited { topic: Topic::Convers(channel), from, to } => match here(from) {
                Some(callsign) => self.conference.invited(&callsign, to, *channel),
                None => Vec::new(),
            },
            _ => Vec::new(),
        };
        (said, None)
    }

    fn departed(&mut self, callsign: &str, from: Channel) -> Vec<Say> {
        let next = self.bus.try_recv();
        let moved = next.as_ref().and_then(|next| match next {
            Heard::Down(down) => match &down.event {
                Event::Arrived { topic: Topic::Convers(to), member }
                    if member.node == Where::Here && member.callsign == callsign =>
                {
                    Some(*to)
                }
                _ => None,
            },
            Heard::HistoryAsked { .. } => None,
        });
        if let Some(to) = moved {
            return self.conference.moved(callsign, to);
        }
        let mut said = self.conference.left(callsign, from);
        if let Some(next) = next {
            said.extend(self.heard(next).0);
        }
        said
    }

    fn remember(&mut self, down: Down) {
        let Event::Said { topic: Topic::Convers(channel), .. } = &down.event else { return };
        let lines = self.history.entry(*channel).or_default();
        if lines.len() == HISTORY {
            lines.pop_front();
        }
        lines.push_back(down);
    }

    async fn deliver(&mut self, (said, from): (Vec<Say>, Option<Id>)) {
        for one in said {
            match one {
                Say::Bus(node, event) => {
                    let published =
                        Published { at: self.clock.now(), node: node.to_string(), event };
                    if let Some(down) = self.bus.publish(published).await {
                        self.remember(down);
                    }
                }
                Say::Hosts(message) => {
                    let line = Bytes::from(message.encode());
                    for id in self.conference.hosts().into_iter().filter(|id| Some(*id) != from) {
                        self.say(id, line.clone());
                    }
                }
                Say::ToHost(id, message) => {
                    if let Host::Loop { looped, via, .. } = &message {
                        log::warn!(
                            "the conference closed a link that loops: {looped} was already heard through {via}"
                        );
                    }
                    self.say(id, Bytes::from(message.encode()));
                }
                Say::Close(id) => {
                    self.reach.insert(id, Reach::LetGo);
                }
            }
        }
    }

    fn say(&mut self, id: Id, line: Bytes) {
        if let Some(Reach::Open(to)) = self.reach.get(&id)
            && to.push(line).is_err()
        {
            log::warn!("a conference link fell behind");
            self.reach.remove(&id);
        }
    }
}

async fn carry(
    id: Id,
    mut circuit: Circuit,
    mut outbound: backlog::Reader<Bytes>,
    cmd_tx: mpsc::Sender<Command>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) {
    let mut held = Vec::new();
    let stopped = async {
        match cancel {
            Some(cancel) => cancel.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(stopped);
    loop {
        tokio::select! {
            biased;
            () = &mut stopped => break,
            outgoing = outbound.recv() => match outgoing {
                Some(Ok(line)) => {
                    if circuit.send(line).await.is_err() {
                        break;
                    }
                }
                Some(Err(Overrun)) | None => break,
            },
            incoming = circuit.recv() => match incoming {
                Ok(Received::Data(data)) => {
                    held.extend_from_slice(&data);
                    for line in lines(&mut held, b"\r\n") {
                        if cmd_tx.send(Command::Arrival { id, line }).await.is_err() {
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
    if cancel.is_none() {
        let (ended, _) = oneshot::channel();
        let _ = cmd_tx.send(Command::Unlinked { link: id, ended }).await;
    }
}

/// Keep a link to another host up, opening it again when it is lost.
async fn run_link(
    link: Id,
    dst: station::Id,
    local: station::Id,
    cmd_tx: mpsc::Sender<Command>,
    packet: Option<Arc<urf::packet::Protocol>>,
    mut relink: Relink,
    cancel: tokio_util::sync::CancellationToken,
) {
    loop {
        match open(link, &dst, &local, &cmd_tx, packet.as_deref(), &mut relink, &cancel).await {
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
    packet: Option<&urf::packet::Protocol>,
    relink: &mut Relink,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), ProtocolError> {
    let packet = packet.ok_or(ProtocolError::NotConfigured)?;
    let established = packet.connect(Endpoint::Netrom { dst: *dst, user: *local }).await?;
    log::info!("the conference is linked to {dst}");
    relink.linked();
    let (to_host, outbound) = backlog::backlog(LINK);
    if cmd_tx.send(Command::Linked { link, to_host }).await.is_err() {
        established.circuit.disconnect();
        return Ok(());
    }
    carry(link, established.circuit, outbound, cmd_tx.clone(), Some(cancel)).await;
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

    const NOW: Timestamp = Timestamp::constant(1_760_000_000, 0);
    const WITHIN: Duration = Duration::from_secs(5);
    const ROOMY: Limits = Limits { limit: 1000, cap: 10_000, period: Duration::from_secs(3600) };

    fn id(text: &str) -> station::Id {
        station::Id::parse(text).unwrap()
    }

    async fn heard_line(circuit: &mut Circuit, held: &mut Vec<u8>) -> Vec<u8> {
        loop {
            if let Some(line) = lines(held, b"\r\n").into_iter().next() {
                return line;
            }
            match tokio::time::timeout(WITHIN, circuit.recv()).await {
                Ok(Ok(Received::Data(data))) => held.extend_from_slice(&data),
                other => panic!("the peer heard {other:?}"),
            }
        }
    }

    async fn until(circuit: &mut Circuit, held: &mut Vec<u8>, wanted: &[u8]) {
        let mut heard = Vec::new();
        loop {
            let line = heard_line(circuit, held).await;
            if line == wanted {
                return;
            }
            heard.push(String::from_utf8_lossy(&line).into_owned());
            assert!(heard.len() < 32, "no {:?} in {heard:?}", String::from_utf8_lossy(wanted));
        }
    }

    async fn said(receiver: &mut crate::bus::Receiver) -> Down {
        loop {
            let down =
                tokio::time::timeout(WITHIN, receiver.recv()).await.unwrap().unwrap().unwrap();
            if matches!(down.event, Event::Said { .. }) {
                return down;
            }
        }
    }

    async fn member(bus: &Bus, call: &str) -> (crate::bus::Speaker, crate::bus::Receiver) {
        let (speaker, mut receiver) = bus.attach(id(call)).await.unwrap();
        let attributes = urf::station::bus::Attributes::default();
        speaker.say(urf::station::bus::Up::Join { topic: Topic::Convers(Channel(0)), attributes });
        loop {
            let down =
                tokio::time::timeout(WITHIN, receiver.recv()).await.unwrap().unwrap().unwrap();
            if matches!(down.event, Event::Joined { .. }) {
                return (speaker, receiver);
            }
        }
    }

    #[tokio::test]
    async fn a_line_said_here_crosses_the_convers_link_and_a_line_from_the_peer_is_heard_by_all() {
        let bus = Bus::spawn(Clock::fixed(NOW), ROOMY);
        let config = ConversConfig {
            host: Some("kz2x".into()),
            links: vec![id("VK2DOT")],
            ..ConversConfig::default()
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let convers = spawn(&config, &id("KZ2X"), None, &bus, Clock::fixed(NOW), cancel.clone());
        let (kz2x, mut to_kz2x) = member(&bus, "KZ2X").await;
        let (_w1aw, mut to_w1aw) = member(&bus, "W1AW").await;

        let (near, mut far) = urf::circuit::pair(64);
        assert!(convers.answer(&id("VK2DOT"), near).await.is_ok());
        far.send(Bytes::from_static(b"/\xff\x80HOST vk2dot 1.0\r")).await.unwrap();
        let mut held = Vec::new();
        until(&mut far, &mut held, b"/\xff\x80HOST kz2x 1.0").await;
        until(&mut far, &mut held, b"/\xff\x80USER w1aw kz2x 1760000000 -1 0").await;
        far.send(Bytes::from_static(b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r")).await.unwrap();

        kz2x.say(urf::station::bus::Up::Say {
            topic: Topic::Convers(Channel(0)),
            kind: urf::station::bus::Kind::Line,
            text: "hello the link".into(),
            to: None,
        });
        until(&mut far, &mut held, b"/\xff\x80CMSG kz2x 0 hello the link").await;
        far.send(Bytes::from_static(b"/\xff\x80CMSG VK2DOT 0 hello from afar\r")).await.unwrap();

        for receiver in [&mut to_kz2x, &mut to_w1aw] {
            let Event::Said { text, .. } = said(receiver).await.event else { panic!("a line") };
            assert_eq!(text, "hello the link");
            let down = said(receiver).await;
            assert_eq!(down.origin, Where::Remote("vk2dot".into()));
            let Event::Said { from, text, .. } = down.event else { panic!("a line") };
            assert_eq!((from.callsign.as_str(), text.as_str()), ("VK2DOT", "hello from afar"));
        }
        cancel.cancel();
    }
}
