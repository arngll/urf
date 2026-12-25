// SPDX-License-Identifier: ISC

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use jiff::Timestamp;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use messagesd_client::message::{self as message_store, Requester};
use urf::circuit::{self, Circuit, Close, Received, Sender, Sent};
use urf::packetd::ProtocolError;
use urf::port::Ports;
use urf::session::{Established, Info, Ringing, Router};
use urf::station;
use urf::time::Clock;
use urf::transport::{Address, Called, CircuitId, Endpoint, Protocol};
use urf_config::services::{AbtpService, Address as ServiceAddress, ServicesConfig};
use urf_config::{AbtpPartner, AtCall, ForwardRemoteConfig, MailConfig, StationConfig};
use urf_mail::message;

const FAULTS_FOR: Duration = Duration::from_secs(30 * 60);
const POSTED_WITHIN: Duration = Duration::from_secs(20 * 60);
const SETTLED_BY: Duration = Duration::from_secs(4 * 60 * 60);
const FORWARD_EVERY: Duration = Duration::from_secs(5 * 60);
const PASSWORD: &str = "s3cret-and-long";
const CONNECTS: u64 = 1;
const POSTS: u64 = 2;
const LINKS: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Forwarding {
    Fbb,
    B1,
    B2,
    Abtp,
}

impl Forwarding {
    fn of(seed: u64) -> Self {
        [Self::Fbb, Self::B1, Self::B2, Self::Abtp][usize::try_from(seed % 4).unwrap_or(0)]
    }
}

fn draws(seed: u64, channel: u64, n: u64) -> StdRng {
    let mut hasher = DefaultHasher::new();
    (seed, channel, n).hash(&mut hasher);
    StdRng::seed_from_u64(hasher.finish())
}

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
}

#[derive(Default)]
struct Air {
    seed: u64,
    trace: Mutex<Vec<String>>,
    calls: Mutex<u64>,
    live: Mutex<i64>,
    started: OnceLock<tokio::time::Instant>,
}

impl Air {
    fn note(&self, what: &str) {
        let at = self.started.get().map_or(0, |started| started.elapsed().as_millis());
        self.trace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!("{at} {what}"));
    }

    fn faulty(&self) -> bool {
        self.started.get().is_some_and(|started| started.elapsed() < FAULTS_FOR)
    }

    fn call(&self) -> u64 {
        let mut calls = self.calls.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *calls += 1;
        *calls
    }

    fn live(&self, by: i64) {
        let mut live = self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *live += by;
    }

    fn still_live(&self) -> i64 {
        *self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

enum Fate {
    Heard(Duration),
    Reset,
    Lost,
    Failed,
}

fn fate(air: &Air, rng: &mut StdRng) -> Fate {
    let delay = Duration::from_millis(rng.random_range(20..=2_000));
    if !air.faulty() {
        return Fate::Heard(delay);
    }
    match rng.random_range(0..1000) {
        0..30 => Fate::Reset,
        30..50 => Fate::Lost,
        50..80 => Fate::Failed,
        _ => Fate::Heard(delay),
    }
}

struct Reading {
    events: mpsc::UnboundedReceiver<Received>,
    closed: CancellationToken,
}

#[async_trait::async_trait]
impl circuit::Reader for Reading {
    async fn recv(&mut self) -> Result<Received, circuit::Error> {
        tokio::select! {
            biased;
            event = self.events.recv() => {
                Ok(event.unwrap_or_else(|| Received::Closed(Close::normal())))
            }
            () = self.closed.cancelled() => Err(circuit::Error::Disconnected),
        }
    }
}

struct Direction {
    air: Arc<Air>,
    call: u64,
    name: &'static str,
    from: mpsc::Receiver<Sent>,
    to: mpsc::UnboundedSender<Received>,
    back: mpsc::UnboundedSender<Received>,
    closed: CancellationToken,
    failed: CancellationToken,
    rng: StdRng,
}

impl Direction {
    async fn carry(mut self) {
        while let Some(data) = self.next().await {
            if self.pass(data).await.is_break() {
                break;
            }
        }
        self.air.live(-1);
    }

    async fn next(&mut self) -> Option<Bytes> {
        loop {
            let data = tokio::select! {
                biased;
                () = self.failed.cancelled() => return None,
                data = self.from.recv() => data,
                () = self.closed.cancelled() => None,
            };
            match data {
                Some(Sent::Data(data)) => return Some(data),
                Some(Sent::Terminal(terminal)) => {
                    let _ = self.to.send(Received::Terminal(terminal));
                }
                Some(Sent::Flush(written)) => {
                    let _ = written.send(());
                }
                None => {
                    self.air.note(&format!("{} {} hung up", self.call, self.name));
                    let _ = self.to.send(Received::Closed(Close::normal()));
                    self.closed.cancel();
                    return None;
                }
            }
        }
    }

    async fn pass(&mut self, data: Bytes) -> ControlFlow<()> {
        let digest = {
            let mut hasher = DefaultHasher::new();
            data.hash(&mut hasher);
            hasher.finish()
        };
        let what = format!("{} {} {} {digest:016x}", self.call, self.name, data.len());
        match fate(&self.air, &mut self.rng) {
            Fate::Heard(delay) => {
                tokio::time::sleep(delay).await;
                if self.failed.is_cancelled() {
                    return ControlFlow::Break(());
                }
                self.air.note(&format!("{what} heard"));
                let _ = self.to.send(Received::Data(data));
            }
            Fate::Reset => self.reset(&what),
            Fate::Lost => {
                self.air.note(&format!("{what} lost"));
                let _ = self.to.send(Received::Lost(urf::circuit::Loss::Reassembly));
            }
            Fate::Failed => {
                self.fail(&what);
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }

    fn reset(&self, what: &str) {
        self.air.note(&format!("{what} reset"));
        let reset = || {
            Received::Reset(urf::circuit::Reset {
                reason: urf::circuit::ResetReason::Remote,
                detail: "SABM while up".to_owned(),
            })
        };
        let _ = self.to.send(reset());
        let _ = self.back.send(reset());
    }

    fn fail(&self, what: &str) {
        self.air.note(&format!("{what} failed the link"));
        let failure = || {
            Received::Closed(urf::circuit::Close {
                reason: urf::circuit::Reason::LinkFailure,
                detail: "retries exhausted".to_owned(),
            })
        };
        let _ = self.to.send(failure());
        let _ = self.back.send(failure());
        self.failed.cancel();
        self.closed.cancel();
    }
}

fn circuit_between(air: &Arc<Air>, call: u64) -> (Circuit, Circuit) {
    let closed = CancellationToken::new();
    let failed = CancellationToken::new();
    let (caller_tx, caller_rx) = mpsc::channel(4);
    let (answerer_tx, answerer_rx) = mpsc::channel(4);
    let (to_caller, caller_events) = mpsc::unbounded_channel();
    let (to_answerer, answerer_events) = mpsc::unbounded_channel();
    air.live(2);
    tokio::spawn(
        Direction {
            air: air.clone(),
            call,
            name: "called",
            from: caller_rx,
            to: to_answerer.clone(),
            back: to_caller.clone(),
            closed: closed.clone(),
            failed: failed.clone(),
            rng: draws(air.seed, LINKS, call * 2),
        }
        .carry(),
    );
    tokio::spawn(
        Direction {
            air: air.clone(),
            call,
            name: "answered",
            from: answerer_rx,
            to: to_caller,
            back: to_answerer,
            closed: closed.clone(),
            failed,
            rng: draws(air.seed, LINKS, call * 2 + 1),
        }
        .carry(),
    );
    let end = |tx, events| {
        Circuit::new(
            Sender::new(tx, closed.clone()),
            Box::new(Reading { events, closed: closed.clone() }),
        )
    };
    (end(caller_tx, caller_events), end(answerer_tx, answerer_events))
}

struct Line {
    air: Arc<Air>,
    me: station::Id,
    answers: Vec<station::Id>,
    far: OnceLock<Arc<dyn Router>>,
    rng: Mutex<StdRng>,
}

struct Call {
    info: Info,
    id: CircuitId,
    far_end: Circuit,
}

#[async_trait::async_trait]
impl Ringing for Call {
    fn info(&self) -> &Info {
        &self.info
    }

    async fn answer(self: Box<Self>) -> Result<Established, urf::packetd::NotConnected> {
        let Info { protocol, port, .. } = self.info;
        Ok(Established { id: self.id, protocol, port, circuit: self.far_end })
    }

    async fn hand(self: Box<Self>) -> Result<std::os::fd::OwnedFd, urf::packet::Error> {
        Err(urf::packet::Gone::Ended.into())
    }
}

impl Line {
    async fn dial(self: Arc<Self>, endpoint: Endpoint) -> Result<Established, ProtocolError> {
        let (dst, protocol) = match &endpoint.called {
            Called::Netrom { dst } => (*dst, Protocol::Netrom),
            Called::Ax25 { dst, .. } => (*dst, Protocol::Ax25),
            other => return Err(ProtocolError::Failed(format!("{other} is not on the air"))),
        };
        let Some(far) = self.far.get().filter(|_| self.answers.contains(&dst)) else {
            return Err(ProtocolError::Failed(format!("{dst} does not answer")));
        };
        let call = self.air.call();
        let refused = self.air.faulty()
            && self
                .rng
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .random_ratio(1, 8);
        if refused {
            self.air.note(&format!("{call} {} to {dst} refused", self.me));
            return Err(ProtocolError::Failed(format!("{dst} did not answer")));
        }
        self.air.note(&format!("{call} {} to {dst} answered", self.me));
        let (near, far_end) = circuit_between(&self.air, call);
        let info = Info {
            remote: Address::Station(self.me),
            local: Address::Station(dst),
            user: Some(self.me),
            authenticated: false,
            local_echo: false,
            protocol,
            port: None,
        };
        let id = CircuitId(call);
        let far = far.clone();
        tokio::spawn(async move { far.route(Box::new(Call { info, id, far_end })).await });
        Ok(Established { id, protocol, port: None, circuit: near })
    }

    fn protocol(self: &Arc<Self>) -> urf::packetd::Protocol {
        let line = Arc::clone(self);
        let (ui, _unheard) = tokio::sync::mpsc::unbounded_channel();
        urf::packetd::Protocol::double(urf::packetd::Scripted {
            dial: Some(Box::new(move |endpoint| Box::pin(Arc::clone(&line).dial(endpoint)))),
            ui: Some(ui),
            ..urf::packetd::Scripted::default()
        })
    }
}

struct Station {
    id: station::Id,
    messages: message_store::Handle,
    forward: messagesd_client::forward::Handle,
    line: Arc<Line>,
    router: Arc<dyn Router>,
}

fn abtp_id(of: &station::Id) -> station::Id {
    id(&format!("{}-5", of.operator()))
}

fn partner(peer: &station::Id, forwarding: Forwarding) -> ForwardRemoteConfig {
    ForwardRemoteConfig {
        at_calls: vec![AtCall::Named(
            message::At::new(peer.operator().as_str()).unwrap_or_else(|| panic!("{peer} is a BBS")),
        )],
        fwd_interval: Some(FORWARD_EVERY),
        send_new: true,
        forwarding: urf_config::Forwarding::Fbb {
            allow_b1: forwarding == Forwarding::B1,
            allow_b2: forwarding == Forwarding::B2,
        },
        abtp: (forwarding == Forwarding::Abtp).then(|| AbtpPartner {
            password: PASSWORD.to_owned().try_into().unwrap_or_else(|e| panic!("{e:?}")),
            id: Some(abtp_id(peer)),
        }),
        ..ForwardRemoteConfig::new(*peer)
    }
}

async fn station(
    air: &Arc<Air>,
    me: &str,
    peer: &str,
    forwarding: Forwarding,
    n: u64,
) -> (Station, CancellationToken) {
    let (me, peer) = (id(me), id(peer));
    let config = Arc::new(station_config(me, peer, forwarding));
    let messagesd::test_util::Served { client: messagesd, stores } =
        messagesd::test_util::served_at(&me);
    let users = users(air, peer, forwarding, n).await;
    let clock = Clock::fixed(Timestamp::constant(1_700_000_000, 0));
    let line = Arc::new(Line {
        air: air.clone(),
        me,
        answers: vec![peer, abtp_id(&peer)],
        far: OnceLock::new(),
        rng: Mutex::new(draws(air.seed, CONNECTS, n)),
    });
    let packet = Arc::new(line.protocol());
    let cancel = CancellationToken::new();
    let partners = vec![partner(&peer, forwarding)];
    let forward = messagesd::forward::spawn(messagesd::forward::Setup::of(
        messagesd::Station {
            id: me,
            mail: config.mail().cloned(),
            packet_logs: None,
            isp_gateway: config.isp.is_some(),
            users: users.clone(),
            clock: clock.clone(),
        },
        stores,
    ));
    let program = crate::forward::in_process::InProcess {
        station: me,
        partners: partners.clone(),
        packet: packet.clone(),
        messages: forward.clone(),
        clock: clock.clone(),
        rng: Mutex::new(draws(air.seed, CONNECTS, n + 100)),
    };
    crate::forward::calls::spawn(
        crate::forward::calls::Setup {
            forward: forward.clone(),
            partners: HashSet::from([peer]),
            program: Arc::new(program),
        },
        cancel.child_token(),
        cancel.child_token(),
    );
    crate::forward::schedule::spawn(
        crate::forward::schedule::Setup {
            forward: forward.clone(),
            hadr: messagesd.hadr.clone(),
            partners,
            maint_interval: None,
            packet,
            clock,
        },
        &cancel,
    );
    let router: Arc<dyn Router> =
        Arc::new(Answerer { me, abtp: abtp_id(&me), forward: forward.clone(), auth: users.auth });
    (Station { id: me, messages: messagesd.messages, forward, line, router }, cancel)
}

fn station_config(
    me: station::Id,
    peer: station::Id,
    forwarding: Forwarding,
) -> urf_config::Config {
    let mut config = urf_config::testing::config();
    config.station = StationConfig::new(me);
    config.services = Some(ServicesConfig {
        bbs: Some(MailConfig {
            address: vec![ServiceAddress::Ax25 { id: me, ports: Ports::Every }],
            abtp: Some(
                AbtpService::new(vec![ServiceAddress::Ax25 {
                    id: abtp_id(&me),
                    ports: Ports::Every,
                }])
                .unwrap(),
            ),
            forward_remotes: vec![partner(&peer, forwarding)],
            ..MailConfig::default()
        }),
        ..ServicesConfig::default()
    });
    config
}

async fn users(
    air: &Air,
    peer: station::Id,
    forwarding: Forwarding,
    n: u64,
) -> userd_client::Client {
    let users = userd::test_util::seeded(air.seed.wrapping_add(n));
    if forwarding == Forwarding::Abtp {
        users
            .auth
            .set_password(peer.operator(), PASSWORD)
            .await
            .unwrap_or_else(|e| panic!("{peer}'s password: {e}"));
    }
    users
}

const IDLE: Duration = Duration::from_secs(900);
const SID_WAIT: Duration = Duration::from_secs(120);

struct Answerer {
    me: station::Id,
    abtp: station::Id,
    forward: messagesd_client::forward::Handle,
    auth: userd_client::auth::AuthService,
}

impl Answerer {
    async fn bbs(&self, caller: station::Id, mut circuit: Circuit) {
        let Ok(Some(offer)) = self.forward.offer(&caller).await else {
            circuit.disconnect();
            return;
        };
        let greeting =
            format!("{}\rWelcome to the BBS, {caller}.\r{} BBS>\r", offer.sid.line(), self.me);
        if circuit.send(Bytes::from(greeting)).await.is_err() {
            return;
        }
        let Some(theirs) = their_sid(&mut circuit).await else {
            circuit.disconnect();
            return;
        };
        let answered = messagesd_client::forward::session::answer(
            &self.forward,
            &caller,
            &mut circuit,
            &offer.sid,
            &theirs,
            Some(IDLE),
        )
        .await;
        if let Err(e) = answered {
            log::info!("BBS {caller}: forwarding session failed: {e}");
        }
    }
}

async fn their_sid(circuit: &mut Circuit) -> Option<urf_forward::fbb::sid::SidFlags> {
    let mut heard = Vec::new();
    loop {
        while let Some(line) = urf_forward::fbb::take_line(&mut heard) {
            if let Some(sid) = urf_forward::fbb::sid::parse_sid(line.trim()) {
                return Some(sid);
            }
        }
        match tokio::time::timeout(SID_WAIT, circuit.recv()).await {
            Ok(Ok(Received::Data(data))) => heard.extend_from_slice(&data),
            Ok(Ok(Received::Terminal(_))) => {}
            _ => return None,
        }
    }
}

#[async_trait::async_trait]
impl Router for Answerer {
    async fn route(&self, call: Box<dyn Ringing>) {
        let Some(caller) = call.info().user else { return };
        let at_abtp = call.info().local == Address::Station(self.abtp);
        let mut circuit = call.answer().await.unwrap().circuit;
        if at_abtp {
            let answering = messagesd_client::abtp::Answering {
                forward: &self.forward,
                auth: &self.auth,
                remote: caller,
                idle: IDLE,
            };
            messagesd_client::abtp::answer(&answering, &mut circuit).await;
            circuit.disconnect();
        } else {
            self.bbs(caller, circuit).await;
        }
    }
}

struct Post {
    at: Duration,
    to: String,
    subject: String,
    body: String,
}

fn posts(seed: u64, n: u64, to: &str) -> Vec<Post> {
    let mut rng = draws(seed, POSTS, n);
    let count = rng.random_range(1..=4);
    let mut posts: Vec<Post> = (0..count)
        .map(|k| {
            let length = rng.random_range(1..=3_000);
            let body: String = (0..length)
                .map(
                    |i| if i % 64 == 63 { '\r' } else { char::from(rng.random_range(b' '..=b'~')) },
                )
                .collect();
            Post {
                at: Duration::from_millis(
                    rng.random_range(0..=u64::try_from(POSTED_WITHIN.as_millis()).unwrap_or(0)),
                ),
                to: to.to_owned(),
                subject: format!("Seed {seed} number {k}"),
                body,
            }
        })
        .collect();
    posts.sort_by_key(|post| post.at);
    posts
}

async fn post(station: &Station, peer: &station::Id, posts: Vec<Post>) -> Vec<message::Bid> {
    let started = tokio::time::Instant::now();
    let mut bids = Vec::new();
    for post in posts {
        tokio::time::sleep_until(started + post.at).await;
        let new = message::New {
            msg_type: message::Type::Personal,
            from: station.id.operator().as_str().into(),
            dst: urf_mail::message::testing::station(&post.to, peer.operator().as_str()),
            subject: post.subject,
            created: Timestamp::constant(1_700_000_000, 0),
            ..Default::default()
        };
        let msg_id = station
            .messages
            .create_message(new, &post.body)
            .await
            .unwrap_or_else(|e| panic!("posting at {}: {e}", station.id));
        let header = station
            .messages
            .get_header(msg_id, Requester::Station)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("#{msg_id} at {}", station.id));
        bids.push(header.bid);
        let _ = station.forward.route_pending().await;
    }
    bids
}

async fn delivered(at: &Station, from: &Station, bids: &[message::Bid]) -> Result<(), String> {
    nothing_pending(at, from).await?;
    one_copy_each(at, from, bids).await?;
    counted_forwarded(at, from, bids).await
}

async fn nothing_pending(at: &Station, from: &Station) -> Result<(), String> {
    let pending = from
        .messages
        .pending_for_remote(&at.id)
        .await
        .map_err(|e| format!("{}'s queue: {e}", from.id))?;
    if !pending.is_empty() {
        return Err(format!("{} still holds {pending:?} for {}", from.id, at.id));
    }
    Ok(())
}

async fn one_copy_each(at: &Station, from: &Station, bids: &[message::Bid]) -> Result<(), String> {
    let headers = at.messages.all_headers().await.map_err(|e| format!("{}'s store: {e}", at.id))?;
    for bid in bids {
        let copies = headers.iter().filter(|header| header.bid == *bid).count();
        if copies != 1 {
            return Err(format!(
                "{} holds {copies} copies of {bid}, which {} sent",
                at.id, from.id
            ));
        }
    }
    Ok(())
}

async fn counted_forwarded(
    at: &Station,
    from: &Station,
    bids: &[message::Bid],
) -> Result<(), String> {
    let from_headers =
        from.messages.all_headers().await.map_err(|e| format!("{}'s store: {e}", from.id))?;
    for bid in bids {
        let forwarded = from_headers
            .iter()
            .find(|header| header.bid == *bid)
            .is_some_and(|header| header.forwarded_at.is_some());
        if !forwarded {
            return Err(format!("{} has {bid} but {} does not count it forwarded", at.id, from.id));
        }
    }
    Ok(())
}

fn run(seed: u64) -> Result<Vec<String>, String> {
    let mut builder = tokio::runtime::Builder::new_current_thread();
    builder.enable_all().start_paused(true);
    #[cfg(tokio_unstable)]
    builder.rng_seed(tokio::runtime::RngSeed::from_bytes(&seed.to_le_bytes()));
    let runtime = builder.build().map_err(|e| format!("a runtime: {e}"))?;
    runtime.block_on(simulate(seed))
}

async fn simulate(seed: u64) -> Result<Vec<String>, String> {
    let forwarding = Forwarding::of(seed);
    let air = Arc::new(Air { seed, ..Air::default() });
    let (a, a_cancel) = station(&air, "N7LEM", "NJ7P", forwarding, 0).await;
    let (b, b_cancel) = station(&air, "NJ7P", "N7LEM", forwarding, 1).await;
    let _ = a.line.far.set(b.router.clone());
    let _ = b.line.far.set(a.router.clone());
    let started = tokio::time::Instant::now();
    let _ = air.started.set(started);
    air.note(&format!("seed {seed} forwarding {forwarding:?}"));

    let (a_bids, b_bids) = tokio::join!(
        post(&a, &b.id, posts(seed, 0, "K1ABC")),
        post(&b, &a.id, posts(seed, 1, "W1AW")),
    );
    tokio::time::sleep_until(started + SETTLED_BY).await;

    let held = match delivered(&b, &a, &a_bids).await {
        Ok(()) => delivered(&a, &b, &b_bids).await,
        failed => failed,
    };
    let live = air.still_live();
    a_cancel.cancel();
    b_cancel.cancel();
    held?;
    if live != 0 {
        return Err(format!("{live} circuit directions still carry at quiescence"));
    }
    let trace =
        std::mem::take(&mut *air.trace.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    Ok(trace)
}

mod tests;
