// SPDX-License-Identifier: ISC

//! The task that runs the CONVERS conference.
//!
//! Design: [convers](/docs/chatd/design/convers.md)
//!
//! One task per configured link keeps that link up.  It opens a circuit,
//! relays lines until the circuit ends, waits, and opens another.

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};

use super::conference::{Conference, Id, Say};
use super::protocol::Host;
use crate::backlog::{self, Limits, Overrun};
use crate::hub::{ClientId, Here, Hub, Published, Publisher, Request, Service, first_seat};
use chatd_client::conference::{Conference as Which, Down, Event, Topic};
use chatd_client::convers::Name;
use urf::circuit::{Circuit, Received, lines};
use urf::packetd::ProtocolError;
use urf::retry::Backoff;
use urf::station;
use urf::time::Clock;
use urf::transport::{Called, Endpoint};
use urf_config::ConversConfig;

/// Capacity for the conference command channel.
const CMD_CHANNEL_CAPACITY: usize = 64;

/// How long to wait before opening a link again.
const RELINK: std::time::Duration = std::time::Duration::from_secs(30);

const LOOPED_AT_MOST: std::time::Duration = std::time::Duration::from_secs(600);

const STAYED_UP: jiff::SignedDuration = jiff::SignedDuration::from_secs(600);

const HISTORY: usize = 1440;

const REQUESTS: usize = 64;

const LINK: Limits = Limits { limit: 64, cap: 1024, period: std::time::Duration::from_secs(60) };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    Lost,
    Looped,
}

struct Relink {
    clock: Clock,
    since: jiff::Timestamp,
    looped: Backoff,
}

impl Relink {
    fn new(clock: Clock) -> Self {
        let since = clock.now();
        Self { clock, since, looped: Backoff::doubling(2 * RELINK, LOOPED_AT_MOST) }
    }

    fn linked(&mut self) {
        self.since = self.clock.now();
    }

    fn ended(&mut self, how: Ended) -> std::time::Duration {
        if self.clock.now().duration_since(self.since) >= STAYED_UP {
            self.looped.reset();
        }
        match how {
            Ended::Lost => RELINK,
            Ended::Looped => self.looped.wait(),
        }
    }
}

enum Command {
    Arrival { id: Id, line: Vec<u8> },
    Linked { link: Id, to_host: backlog::Writer<Bytes> },
    Unlinked { link: Id, ended: oneshot::Sender<Ended> },
}

#[derive(Clone)]
pub struct Handle {
    answered: mpsc::Sender<Circuit>,
    config: Arc<ConversConfig>,
    service: Service,
}

impl Handle {
    pub fn service(&self) -> &Service {
        &self.service
    }
    pub fn answers(&self, caller: &station::Id) -> bool {
        self.config.links_to(caller)
    }

    pub async fn answer(&self, caller: &station::Id, circuit: Circuit) -> Result<(), Circuit> {
        if !self.answers(caller) {
            return Err(circuit);
        }
        self.answered.send(circuit).await.map_err(|mpsc::error::SendError(circuit)| circuit)
    }
}

pub fn spawn(
    config: &ConversConfig,
    local: &station::Id,
    packet: Option<&Arc<urf::packetd::Protocol>>,
    publisher: Publisher,
    clock: Clock,
    cancel: tokio_util::sync::CancellationToken,
) -> Handle {
    let (requests, asked) = mpsc::channel(REQUESTS);
    let host = Name::of_host(config.host.as_ref(), local);
    let conference = Conference::new(host, clock.clone());
    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);
    for (which, dst) in config.links.iter().enumerate() {
        let link = Id(which as u64 + 1);
        tokio::spawn(run_link(
            link,
            *dst,
            *local,
            cmd_tx.clone(),
            packet.cloned(),
            Relink::new(clock.clone()),
            cancel.clone(),
        ));
    }
    let task = Convers {
        conference,
        hub: Hub::new(Which::Convers, clock.clone(), HISTORY).numbered_from(first_seat()),
        publisher,
        clock,
        reach: BTreeMap::new(),
        next: Id(config.links.len() as u64 + 1),
        cmd_tx: cmd_tx.clone(),
    };
    let (answered, calls) = mpsc::channel(1);
    tokio::spawn(task.run(cmd_rx, calls, asked, cancel));
    Handle { answered, config: Arc::new(config.clone()), service: Service::new(requests) }
}

enum Reach {
    Open(backlog::Writer<Bytes>),
    LetGo,
}

struct Convers {
    conference: Conference,
    hub: Hub,
    publisher: Publisher,
    clock: Clock,
    reach: BTreeMap<Id, Reach>,
    next: Id,
    cmd_tx: mpsc::Sender<Command>,
}

impl Convers {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::Receiver<Command>,
        mut calls: mpsc::Receiver<Circuit>,
        mut asked: mpsc::Receiver<Request>,
        cancel: tokio_util::sync::CancellationToken,
    ) {
        loop {
            let said = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                Some(command) = cmd_rx.recv() => self.command(command),
                Some(circuit) = calls.recv() => self.answered(circuit),
                Some(request) = asked.recv() => self.serve(request),
                else => break,
            };
            self.deliver(said);
            for sent in self.hub.take_sent() {
                self.publisher.send(&sent);
            }
        }
        log::info!("the conference is closing");
    }

    fn answered(&mut self, circuit: Circuit) -> (Vec<Say>, Option<Id>) {
        let id = self.next;
        self.next = Id(self.next.0 + 1);
        let (to_host, outbound) = backlog::backlog(LINK);
        self.reach.insert(id, Reach::Open(to_host));
        self.conference.answered(id);
        let cmd_tx = self.cmd_tx.clone();
        tokio::spawn(async move {
            carry(id, circuit, outbound, &cmd_tx).await;
            let (ended, _) = oneshot::channel();
            let _ = cmd_tx.send(Command::Unlinked { link: id, ended }).await;
        });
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

    fn serve(&mut self, request: Request) -> (Vec<Say>, Option<Id>) {
        let mut said = Vec::new();
        for here in self.hub.serve(request) {
            said.extend(match here {
                Here::Down(client, down) => self.heard(client, &down),
                Here::Moved(client, arrived) => self.moved(client, &arrived),
                Here::Posted(_) => Vec::new(),
            });
        }
        (said, None)
    }

    fn moved(&mut self, client: ClientId, arrived: &Down) -> Vec<Say> {
        match &arrived.event {
            Event::Arrived { topic: Topic::Convers(to), .. } => self.conference.moved(client, *to),
            _ => Vec::new(),
        }
    }

    fn heard(&mut self, client: ClientId, down: &Down) -> Vec<Say> {
        match &down.event {
            Event::Arrived { topic: Topic::Convers(to), member } => {
                self.conference.joined(client, &member.attributes, *to)
            }
            Event::Departed { topic: Topic::Convers(from), .. } => {
                self.conference.left(client, *from)
            }
            Event::Changed { member, .. } => self.conference.changed(client, &member.attributes),
            Event::Said { kind, text, to, .. } => {
                self.conference.said(client, *kind, text.as_ref(), to.as_ref().map(AsRef::as_ref))
            }
            Event::Invited { topic: Topic::Convers(channel), to, .. } => {
                self.conference.invited(client, to.as_ref(), *channel)
            }
            _ => Vec::new(),
        }
    }

    fn deliver(&mut self, (said, from): (Vec<Say>, Option<Id>)) {
        for one in said {
            match one {
                Say::Bus(node, event) => {
                    let published =
                        Published { at: self.clock.now(), node: node.to_string(), event };
                    self.hub.heard(published);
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
                            "the conference closed a link that loops: {:?} was already heard through {:?}",
                            looped.as_bstr(),
                            via.as_bstr()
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
    cmd_tx: &mpsc::Sender<Command>,
) {
    let mut held = Vec::new();
    loop {
        tokio::select! {
            biased;
            outgoing = outbound.recv() => match outgoing {
                Some(Ok(line)) => {
                    if circuit.send(line).await.is_err() {
                        break;
                    }
                }
                Some(Err(Overrun)) | None => break,
            },
            incoming = circuit.recv() => match incoming {
                Received::Data(data) => {
                    held.extend_from_slice(&data);
                    for line in lines(&mut held, b"\r\n") {
                        if cmd_tx.send(Command::Arrival { id, line }).await.is_err() {
                            break;
                        }
                    }
                }
                Received::Terminal(_) => {}
                Received::Reset(_) | Received::Lost(_) | Received::Closed(_) => break,
            },
        }
    }
}

/// Keep a link to another host up, opening it again when it is lost.
async fn run_link(
    link: Id,
    dst: station::Id,
    local: station::Id,
    cmd_tx: mpsc::Sender<Command>,
    packet: Option<Arc<urf::packetd::Protocol>>,
    mut relink: Relink,
    cancel: tokio_util::sync::CancellationToken,
) {
    loop {
        match open(link, &dst, &local, &cmd_tx, packet.as_deref(), &mut relink).await {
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

/// Open one link and relay lines over it until it ends.
///
/// The conference greets the far end when the link comes up, which tells
/// it that we are a host and not a person.  This task only carries the
/// lines.
async fn open(
    link: Id,
    dst: &station::Id,
    local: &station::Id,
    cmd_tx: &mpsc::Sender<Command>,
    packet: Option<&urf::packetd::Protocol>,
    relink: &mut Relink,
) -> Result<(), ProtocolError> {
    let packet = packet.ok_or(ProtocolError::NotConfigured)?;
    let endpoint = Endpoint { called: Called::Netrom { dst: *dst }, src: *local };
    let established = packet.connect(endpoint).await?;
    log::info!("the conference is linked to {dst}");
    relink.linked();
    let (to_host, outbound) = backlog::backlog(LINK);
    if cmd_tx.send(Command::Linked { link, to_host }).await.is_ok() {
        carry(link, established.circuit, outbound, cmd_tx).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bstr::ByteSlice;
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

    use crate::hub::listening::{self, Listener};
    use chatd_client::conference::Node as Where;
    use chatd_client::convers::Channel;

    const NOW: Timestamp = Timestamp::constant(1_760_000_000, 0);

    fn id(text: &str) -> station::Id {
        text.parse().unwrap()
    }

    async fn heard_line(circuit: &mut Circuit, held: &mut Vec<u8>) -> Vec<u8> {
        loop {
            if let Some(line) = urf::circuit::line(held, b"\r\n") {
                return line;
            }
            match circuit.recv().await {
                Received::Data(data) => held.extend_from_slice(&data),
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

    async fn member(convers: &Handle, publisher: &Publisher, call: &str) -> Listener {
        let attributes = chatd_client::conference::Attributes {
            name: call.to_ascii_lowercase().into(),
            ..chatd_client::conference::Attributes::default()
        };
        let topic = Topic::Convers(Channel(0));
        listening::member(convers.service(), publisher, &topic, call, attributes).await
    }

    #[tokio::test]
    async fn a_configured_link_partner_is_answered_and_nobody_else() {
        let config = ConversConfig { links: vec![id("VK2DOT-1")], ..ConversConfig::default() };
        let cancel = tokio_util::sync::CancellationToken::new();
        let (_directory, publisher) = listening::publisher().await;
        let convers = spawn(&config, &id("KZ2X"), None, publisher, Clock::fixed(NOW), cancel);
        assert_eq!(
            ["VK2DOT-1", "VK2DOT", "W1AW"].map(|caller| convers.answers(&id(caller))),
            [true, false, false]
        );
    }

    #[tokio::test]
    async fn lines_queued_when_the_conference_stops_are_sent_on_a_link_we_opened_before_it_closes()
    {
        let (answered, mut calls) = mpsc::channel(1);
        let packet = Arc::new(urf::packetd::testing::Double::answering(answered).protocol());
        let (cmd_tx, mut cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);
        let cancel = tokio_util::sync::CancellationToken::new();
        let (relink, _) = relink();
        let link = Id(1);
        let (dst, local) = (id("VK2DOT"), id("KZ2X"));
        tokio::spawn(run_link(link, dst, local, cmd_tx, Some(packet), relink, cancel.clone()));
        let (_, mut far) = calls.recv().await.unwrap();
        let Some(Command::Linked { to_host, .. }) = cmd_rx.recv().await else { panic!("a link") };

        assert_eq!(to_host.push(Bytes::from_static(b"one\r")), Ok(()));
        assert_eq!(to_host.push(Bytes::from_static(b"two\r")), Ok(()));
        cancel.cancel();
        drop(to_host);

        assert_eq!(far.recv().await, Received::Data(Bytes::from_static(b"one\r")));
        assert_eq!(far.recv().await, Received::Data(Bytes::from_static(b"two\r")));
        assert_eq!(far.recv().await, Received::Closed(urf::circuit::Close::normal()));
    }

    #[tokio::test]
    async fn a_line_reaches_another_session_and_the_convers_link_octet_for_octet() {
        let (_directory, publisher) = listening::publisher().await;
        let config = ConversConfig { links: vec![id("VK2DOT")], ..ConversConfig::default() };
        let cancel = tokio_util::sync::CancellationToken::new();
        let convers =
            spawn(&config, &id("KZ2X"), None, publisher.clone(), Clock::fixed(NOW), cancel.clone());
        let kz2x = member(&convers, &publisher, "KZ2X").await;
        let mut w1aw = member(&convers, &publisher, "W1AW").await;
        let (near, mut far) = urf::circuit::pair(64);
        assert!(convers.answer(&id("VK2DOT"), near).await.is_ok());
        far.send(Bytes::from_static(b"/\xff\x80HOST vk2dot 1.0\r")).await.unwrap();
        let mut held = Vec::new();
        until(&mut far, &mut held, b"/\xff\x80USER w1aw kz2x 1760000000 -1 0").await;

        let typed = Request::Say {
            client: kz2x.client,
            topic: Topic::Convers(Channel(0)),
            kind: chatd_client::conference::Kind::Line,
            text: b"Tr\xE8s bien".into(),
            to: None,
        };
        convers.service().send(typed).await;
        until(&mut far, &mut held, b"/\xff\x80CMSG kz2x 0 Tr\xE8s bien").await;
        far.send(Bytes::from_static(b"/\xff\x80CMSG Andr\xE9 0 \xC0 bient\xF4t\r")).await.unwrap();

        for expected in [&b"Tr\xE8s bien"[..], b"\xC0 bient\xF4t"] {
            let Event::Said { text, .. } = w1aw.said().await.event else { panic!("a line") };
            assert_eq!(text, expected);
        }
        cancel.cancel();
    }

    #[tokio::test]
    async fn a_line_said_here_crosses_the_convers_link_and_a_line_from_the_peer_is_heard_by_all() {
        let (_directory, publisher) = listening::publisher().await;
        let config = ConversConfig {
            host: Some("kz2x".parse().unwrap()),
            links: vec![id("VK2DOT")],
            ..ConversConfig::default()
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let convers =
            spawn(&config, &id("KZ2X"), None, publisher.clone(), Clock::fixed(NOW), cancel.clone());
        let mut kz2x = member(&convers, &publisher, "KZ2X").await;
        let mut w1aw = member(&convers, &publisher, "W1AW").await;

        let (near, mut far) = urf::circuit::pair(64);
        assert!(convers.answer(&id("VK2DOT"), near).await.is_ok());
        far.send(Bytes::from_static(b"/\xff\x80HOST vk2dot 1.0\r")).await.unwrap();
        let mut held = Vec::new();
        until(&mut far, &mut held, b"/\xff\x80HOST kz2x 1.0").await;
        until(&mut far, &mut held, b"/\xff\x80USER w1aw kz2x 1760000000 -1 0").await;
        far.send(Bytes::from_static(b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r")).await.unwrap();

        convers
            .service()
            .send(Request::Say {
                client: kz2x.client,
                topic: Topic::Convers(Channel(0)),
                kind: chatd_client::conference::Kind::Line,
                text: "hello the link".into(),
                to: None,
            })
            .await;
        until(&mut far, &mut held, b"/\xff\x80CMSG kz2x 0 hello the link").await;
        far.send(Bytes::from_static(b"/\xff\x80CMSG VK2DOT 0 hello from afar\r")).await.unwrap();

        for listener in [&mut kz2x, &mut w1aw] {
            let Event::Said { text, .. } = listener.said().await.event else { panic!("a line") };
            assert_eq!(text, "hello the link");
            let down = listener.said().await;
            assert_eq!(down.origin, Where::Remote("vk2dot".into()));
            let Event::Said { from, text, .. } = down.event else { panic!("a line") };
            assert_eq!(
                (from.callsign.as_bstr(), text.as_bstr()),
                ("VK2DOT".into(), "hello from afar".into())
            );
        }
        cancel.cancel();
    }
}
