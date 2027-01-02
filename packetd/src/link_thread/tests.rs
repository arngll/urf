// SPDX-License-Identifier: ISC

//! The link thread's worked examples: a link driven by frames and commands through a test switch, and what reaches the session and the port.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;
use urf::ax25::codec::{Frame, Unnumbered};
use urf::ax25::wire::{ClientPid, Ended, OptionName, Setting};
use urf::packet::calls::{Ax25, Cause};
use urf::packet::wire::ResetRefused;

use crate::session::UP_CAPACITY;
use bytes::Bytes;
use proptest::prelude::*;
use protocol::ax25::Version;
use protocol::ax25::state::{DamaSlave, Mod8Window, NegotiatedParams, Timers};
use protocol::netrom::routing::Via;
use protocol::timers::TimerChange;
use urf_protocol::ax25::UnnumberedKind;
use urf_protocol::ax25::{ControlField, Final, Modulus, Poll, PollFinal, Seq, SupervisoryKind};

use super::*;
use crate::api::rings;
use crate::busy::Report;
use crate::neighbor::tests::{logged, logged_at};
use crate::pids::Carries;
use crate::port;
use crate::switch::{LinkParams, StartedOver};

mod remembered;
mod stream;

const SLAVE: DamaSlave = DamaSlave { master_silence: Duration::from_secs(180) };

impl LinkThread {
    /// How much the session has handed us that the transmit window has
    /// not taken yet.
    pub(crate) fn held_for_transmit(&self) -> usize {
        self.queued.unsent()
    }

    /// The port this link is associated with.
    pub(crate) fn port_name(&self) -> &crate::port::Name {
        &self.port_name
    }

    /// The (remote, local) key identifying this link.
    pub(crate) fn key(&self) -> &LinkKey {
        &self.key
    }

    /// What woke the link, if anything has, without waiting: the
    /// simulation's wait, where the run loop blocks.
    pub(crate) fn poll(&self) -> Option<Woke> {
        match self.wait(Duration::ZERO) {
            Woke::Timeout => None,
            woke => Some(woke),
        }
    }

    /// The link's modulus: 8, or 128 once it came up with SABME.
    pub(crate) fn modulus(&self) -> Modulus {
        self.ctx.modulus()
    }

    /// Process one event (non-blocking), at the time on the clock.
    /// Returns `false` if the frame channel is disconnected.  Intended
    /// for tests.
    fn process_one(&mut self) -> bool {
        self.reckon_from(Instant::now());
        match self.inbox.frames.try_recv() {
            Ok(frame) => {
                self.handle_frame(frame);
                self.drain_to_session();
                self.offer_held(When::AsItComes);
                self.disconnect_if_sent();
                true
            }
            Err(crossbeam_channel::TryRecvError::Empty) => true,
            Err(crossbeam_channel::TryRecvError::Disconnected) => false,
        }
    }

    /// Take everything the session has asked for.
    ///
    /// Test entry point for the `session_rx` arm of [`run`].
    ///
    /// [`run`]: LinkThread::run
    pub(crate) fn process_requests(&mut self) {
        loop {
            self.drain_to_session();
            self.offer_held(When::AsItComes);
            self.disconnect_if_sent();
            let Some(requests) = self.requests_of(Writer::Text) else {
                return;
            };
            let asked = match requests.try_recv() {
                Ok(asked) => Ok(asked.into()),
                Err(crossbeam_channel::TryRecvError::Empty) => return,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    Err(crossbeam_channel::RecvError)
                }
            };
            self.on_woke(Woke::Asked(Writer::Text, asked));
        }
    }
}

/// What the link does at a time the test chooses: the step's time set
/// to `now`, and the link's own method called at it.
impl LinkThread {
    fn runs_with_tap(&mut self, owner: Owner, tap: crossbeam_channel::Sender<switch::FromLink>) {
        self.switch.mac(self.key.port).expect("the link's port").also_runs(owner);
        self.taps.0.insert(owner, tap.into());
    }

    fn reap_if_idle_at(&mut self, now: Instant) {
        self.reckon_from(now);
        self.reap_if_idle();
    }

    fn process_effects_at(&mut self, effects: Effects, now: Instant) {
        self.reckon_from(now);
        self.process_effects(effects, When::AsItComes);
    }

    fn apply_timer_at(&mut self, id: TimerId, change: TimerChange, now: Instant) {
        self.reckon_from(now);
        self.apply_timer(id, change);
    }

    fn carrier(&self, detected: bool, at: Instant) {
        self.port_hears(Report::Carrier(detected), at);
    }

    fn port_hears(&self, report: Report, at: Instant) {
        self.switch.mac(self.key.port).unwrap().hears_of_channel(report, at);
    }

    fn fire_expired_timers_at(&mut self, now: Instant) {
        self.reckon_from(now);
        self.fire_expired_timers();
    }
}

fn test_link_params() -> LinkParams {
    LinkParams {
        mode: None,
        params: NegotiatedParams::v2_0_defaults(),
        paclen: NonZeroU16::new(256).unwrap().into(),
        baud_rate: NonZeroU32::new(1200).unwrap(),
        kill_timeout: Some(Duration::from_secs(600)),
        frame_lifetime: None,
        dama_slave: None,
        version: Version::Auto,
        remembered: None,
        call_tries: None,
        window: None,
        least_receive_limit: 256,
        segment_unnegotiated: false,
    }
}

fn segmenting_up() -> Received {
    up_with(session::Effective { segments: true, ..v20() })
}

fn segmenting_unnegotiated() -> LinkParams {
    LinkParams { segment_unnegotiated: true, ..test_link_params() }
}

/// The port's end of a link's frame channel, taking frames as
/// tests build them: the link thread reads what came off the wire.
struct FrameTx(crossbeam_channel::Sender<Addressed>);

impl FrameTx {
    fn send(&self, frame: &Frame) -> Result<(), crossbeam_channel::SendError<Addressed>> {
        self.0.send(Addressed::parse(&frame.encode()).expect("a frame encodes to a frame"))
    }
}

/// Build a LinkThread with a "vhf" port and return the frame_tx sender
/// plus the port's receive channel (where transmitted bytes appear).
fn test_link_thread() -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    crossbeam_channel::Receiver<switch::Command>,
) {
    test_link_thread_speaking(test_link_params())
}

/// A link thread whose link starts from `params`.
fn test_link_thread_speaking(
    params: LinkParams,
) -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    crossbeam_channel::Receiver<switch::Command>,
) {
    link_thread_of(called_by_n7lem(params), Instant::now())
}

fn called_by_n7lem(params: LinkParams) -> switch::Born {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let origin = switch::Origin {
        route: switch::Route::through(vec![]),
        opened: switch::Opened::Inbound(switch::Admitted::TextService),
    };
    born(key, params, origin, switch::Served::Nobody)
}

fn born(
    key: LinkKey,
    link_params: LinkParams,
    origin: switch::Origin,
    served: switch::Served,
) -> switch::Born {
    switch::Born {
        registered: Box::new(switch::Handle::with_no_ports().registered(key)),
        key,
        inbox: Box::new(switch::Inbox::silent()),
        link_params: Box::new(link_params),
        origin,
        served: Box::new(served),
    }
}

fn neighbor_with(params: &LinkParams) -> port::Neighbor {
    let mut options = Vec::new();
    if params.least_receive_limit == 260 {
        options.push(ax25::wire::Workaround::LongInfoFields);
    }
    if params.segment_unnegotiated {
        options.push(ax25::wire::Workaround::SegmentUnnegotiated);
    }
    neighbor_with_options(&options)
}

fn neighbor_with_options(link: &[ax25::wire::Workaround]) -> port::Neighbor {
    let link = link.iter().copied().collect();
    let options = urf::station::wire::NeighborOptions { link, ..Default::default() };
    port::Neighbor { via: ax25::wire::Path::DIRECT, mode: None, max_calls: None, options }
}

fn rose_calls_survive_resets_by_n7lem(lt: &LinkThread) {
    let options = urf::station::wire::NeighborOptions {
        calls_survive_link_reset: true,
        ..Default::default()
    };
    let n7lem = port::Neighbor { options, ..neighbor_with_options(&[]) };
    let mac = lt.switch.mac(port::num(1)).expect("port 1");
    mac.neighbors_are(BTreeMap::from([(id("N7LEM"), n7lem)]));
}

fn n7lem_is_given(lt: &LinkThread, options: &[ax25::wire::Workaround]) {
    let n7lem = neighbor_with_options(options);
    let mac = lt.switch.mac(port::num(1)).expect("port 1");
    mac.neighbors_are(BTreeMap::from([(id("N7LEM"), n7lem)]));
}

fn link_thread_of(
    born: switch::Born,
    at: Instant,
) -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    crossbeam_channel::Receiver<switch::Command>,
) {
    link_thread_on(born, at, |mac| mac)
}

fn link_thread_on(
    mut born: switch::Born,
    at: Instant,
    set: impl FnOnce(port::Mac) -> port::Mac,
) -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    crossbeam_channel::Receiver<switch::Command>,
) {
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mut ports = BTreeMap::new();
    let mac = set(port::Mac::station_for_tests("vhf", "NJ7P", port_tx));
    mac.neighbors_are(BTreeMap::from([(born.key.remote, neighbor_with(&born.link_params))]));
    ports.insert(port::num(1), Arc::new(mac));
    let (switch, mgmt_rx) = switch::Handle::new(Arc::new(ports), id("NJ7P"));
    let (frame_tx, frame_rx) = crossbeam_channel::unbounded();
    born.inbox.frames = frame_rx;
    born.registered = Box::new(switch.registered(born.key));
    let lt = LinkThread::build(born, switch, at);
    (lt, FrameTx(frame_tx), port_rx, mgmt_rx)
}

fn deliver(lt: &mut LinkThread, frame_tx: &FrameTx, frame: &Frame) {
    frame_tx.send(frame).unwrap();
    assert!(lt.process_one());
}

fn sent(port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>, expect: &str) -> Frame {
    let raw = port_rx.try_recv().expect(expect);
    Frame::parse(&raw).expect("valid AX.25 frame")
}

fn frame_of(from_link: switch::FromLink) -> switch::Tapped {
    match from_link {
        switch::FromLink::Frame(tapped) => tapped,
        other => panic!("a frame off a link, not {other:?}"),
    }
}

fn next_tapped(tap: &crossbeam_channel::Receiver<switch::FromLink>) -> switch::Tapped {
    frame_of(tap.try_recv().expect("tapped"))
}

/// Create a SABM command frame: N7LEM -> NJ7P.
fn sabm_frame() -> Frame {
    Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabm, Poll::Poll)
}

fn disc_frame() -> Frame {
    Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Disc, Poll::Poll)
}

/// A link stepped at a time of the caller's choosing times what it
/// does from then, not from the wall clock: the SABM's UA goes, and T3
/// runs from the SABM's arrival.
#[test]
fn a_step_at_a_given_time_runs_the_timers_from_that_time() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let then = Instant::now() + Duration::from_secs(3600);
    frame_tx.send(&sabm_frame()).unwrap();
    let woke = lt.poll().expect("the SABM wakes the link");
    assert!(lt.step(woke, then));
    port_rx.try_recv().expect("the UA");
    assert!(lt.poll().is_none(), "nothing more to do");
    assert_eq!(lt.deadline(), Some(then + Duration::from_secs(180)));
}

#[test]
fn link_thread_construction() {
    let (port_tx, _port_rx) = crossbeam_channel::unbounded();
    let mut ports = BTreeMap::new();
    ports.insert(port::num(1), Arc::new(port::Mac::station_for_tests("vhf", "NJ7P", port_tx)));
    let (switch, _mgmt_rx) = switch::Handle::new(Arc::new(ports), id("NJ7P"));
    let (_frame_tx, frame_rx) = crossbeam_channel::bounded(16);
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");

    let lt = LinkThread::build(
        switch::Born {
            registered: Box::new(switch.registered(key)),
            key,
            inbox: Box::new(switch::Inbox { frames: frame_rx, ..switch::Inbox::silent() }),
            link_params: Box::new(test_link_params()),
            origin: switch::Origin {
                route: switch::Route::through(vec![]),
                opened: switch::Opened::Inbound(switch::Admitted::TextService),
            },
            served: Box::new(switch::Served::Nobody),
        },
        switch,
        Instant::now(),
    );

    assert_eq!(lt.port_name(), "vhf", "the name the port was given");
    assert_eq!(*lt.key(), key);
}

#[test]
fn link_thread_processes_sabm() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

    // Send SABM (peer wants to connect).
    deliver(&mut lt, &frame_tx, &sabm_frame());

    // Link should have sent a UA response on the port channel.
    let response = sent(&port_rx, "expected UA on port channel");

    // UA is an unnumbered response.
    assert!(is_ua(response.control()), "expected UA response, got {:?}", response.control());

    // Link should now be Connected (not Disconnected).
    assert!(!matches!(lt.link, Link::Disconnected(_)), "link should be connected after SABM");
}

#[test]
fn link_thread_timer_fires() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

    // Establish connection via SABM.
    deliver(&mut lt, &frame_tx, &sabm_frame());

    // Drain the UA response.
    let _ = port_rx.try_recv();

    // T3 timer should be set after connection.  Find its deadline.
    assert!(!lt.timing.timers.is_empty(), "T3 timer should exist after connect");
    let has_t3 = lt.timing.timers.at(TimerId::T3).is_some();
    assert!(has_t3, "T3 timer should be started after SABM accept");

    // Fire T3 by advancing past its deadline.
    // T3 = 180s, matching from_config above.
    let t3_duration = Duration::from_secs(180);
    let now = Instant::now() + t3_duration + Duration::from_millis(1);
    lt.fire_expired_timers_at(now);

    // T3 expiry should produce an RR enquiry (P=1).
    let response = sent(&port_rx, "expected RR enquiry after T3 expiry");
    assert!(
        matches!(
            response.control(),
            urf_protocol::ax25::ControlField::S {
                kind: urf_protocol::ax25::SupervisoryKind::Rr,
                ..
            }
        ),
        "expected RR enquiry after T3, got {:?}",
        response.control()
    );
}

#[test]
fn link_thread_graceful_shutdown_sends_disc() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

    // Establish connection via SABM.
    deliver(&mut lt, &frame_tx, &sabm_frame());

    // Drain the UA response.
    let _ = port_rx.try_recv();

    // Graceful shutdown should send DISC.
    lt.graceful_shutdown();

    let response = sent(&port_rx, "expected DISC after graceful shutdown");
    assert!(
        matches!(
            response.control(),
            urf_protocol::ax25::ControlField::U { kind: UnnumberedKind::Disc, .. }
        ),
        "expected DISC frame, got {:?}",
        response.control()
    );
}

// -- timer management --

#[test]
fn no_deadline_with_no_timers() {
    let (lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
    assert_eq!(lt.deadline(), None);
}

#[test]
fn the_deadline_is_the_earliest_timer() {
    let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
    let now = Instant::now();

    lt.apply_timer_at(TimerId::T1, TimerChange::Start(Duration::from_millis(100)), now);
    lt.apply_timer_at(TimerId::T3, TimerChange::Start(Duration::from_millis(500)), now);

    assert_eq!(lt.deadline(), Some(now + Duration::from_millis(100)));
}

#[test]
fn apply_timer_start_and_stop() {
    let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
    let now = Instant::now();

    lt.apply_timer_at(TimerId::T1, TimerChange::Start(Duration::from_millis(100)), now);
    assert_eq!(lt.timing.timers.len(), 1);
    assert_eq!(lt.timing.timers.at(TimerId::T1), Some(now + Duration::from_millis(100)));

    lt.apply_timer_at(TimerId::T1, TimerChange::Stop, now);
    assert!(lt.timing.timers.is_empty());
    assert_eq!(lt.deadline(), None);
}

#[test]
fn a_timer_started_while_it_runs_has_one_deadline() {
    // Sending a DISC with frames outstanding starts T1 while T1
    // runs.  That sets its deadline; it must not leave the old one
    // to fire a spurious T1 first.
    let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
    let now = Instant::now();
    lt.apply_timer_at(TimerId::T1, TimerChange::Start(Duration::from_millis(100)), now);
    lt.apply_timer_at(TimerId::T1, TimerChange::Start(Duration::from_millis(300)), now);
    assert_eq!(lt.timing.timers.len(), 1, "one T1, not two");
    assert_eq!(lt.deadline(), Some(now + Duration::from_millis(300)));
}

#[test]
fn apply_timer_restart() {
    let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
    let now = Instant::now();

    lt.apply_timer_at(TimerId::T1, TimerChange::Start(Duration::from_millis(100)), now);

    let later = now + Duration::from_millis(50);
    lt.apply_timer_at(TimerId::T1, TimerChange::Start(Duration::from_millis(200)), later);

    // Should have exactly one timer entry after restart.
    assert_eq!(lt.timing.timers.len(), 1);

    // Deadline should reflect the restart: later + 200ms, not now + 100ms.
    assert_eq!(lt.timing.timers.at(TimerId::T1), Some(later + Duration::from_millis(200)));

    assert_eq!(lt.deadline(), Some(later + Duration::from_millis(200)));
}

#[test]
fn fire_expired_timers_only_fires_due() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let now = Instant::now();

    // Establish a connection so timer events are meaningful.
    deliver(&mut lt, &frame_tx, &sabm_frame());
    // Drain the UA response.
    let _ = port_rx.try_recv();

    // Clear state-machine-produced timers so we control the setup.
    lt.timing.timers.clear();

    // Insert two timers: T1 at 100ms, T3 at 500ms.
    lt.apply_timer_at(TimerId::T1, TimerChange::Start(Duration::from_millis(100)), now);
    lt.apply_timer_at(TimerId::T3, TimerChange::Start(Duration::from_millis(500)), now);
    assert_eq!(lt.timing.timers.len(), 2);

    // Fire at now+200ms — only T1 should fire.
    let fire_time = now + Duration::from_millis(200);
    lt.fire_expired_timers_at(fire_time);

    // T1 fired — the state machine processed T1Expired and may have
    // produced a frame (and possibly restarted T1 with a new deadline).
    // The key invariant: T3 at now+500ms was NOT fired.
    let t3_present = lt.timing.timers.at(TimerId::T3) == Some(now + Duration::from_millis(500));
    assert!(t3_present, "T3 at original deadline should still be pending");

    // The original T1 at now+100ms must have been consumed (any new T1
    // added by the state machine will have a deadline after fire_time).
    let stale_t1 = lt.timing.timers.at(TimerId::T1).is_some_and(|at| at <= fire_time);
    assert!(!stale_t1, "original T1 should have been consumed");

    // T1 firing should have dispatched T1Expired, producing a
    // supervisory frame (P=1 enquiry).
    let response = sent(&port_rx, "T1 expiry should produce a transmitted frame");
    assert!(
        matches!(response.control(), urf_protocol::ax25::ControlField::S { .. }),
        "expected supervisory frame from T1 expiry, got {:?}",
        response.control()
    );
}

// -- DCD timer pausing --

#[test]
fn dcd_active_suppresses_t1_firing() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let now = Instant::now();

    // Establish connection.
    deliver(&mut lt, &frame_tx, &sabm_frame());
    let _ = port_rx.try_recv(); // drain UA

    // Set up a T1 timer.
    lt.timing.timers.clear();
    lt.apply_timer_at(TimerId::T1, TimerChange::Start(Duration::from_millis(100)), now);

    // DCD goes active before T1 expires.
    lt.carrier(true, now + Duration::from_millis(50));

    // Fire at T1's original deadline — T1 should NOT fire.
    assert!(lt.step(Woke::Timeout, now + Duration::from_millis(200)));
    assert!(port_rx.try_recv().is_err(), "T1 should not fire while DCD is active");

    // T1 should still be in the timer store (not consumed).
    assert!(lt.timing.timers.at(TimerId::T1).is_some(), "T1 should still be pending");
    // Held, T1 is no deadline: the link waits for the carrier to
    // clear, not for a time that has passed.  The kill
    // timer is all it waits for.
    assert_eq!(lt.deadline(), lt.timing.last_data.map(|last| last + Duration::from_secs(600)));
}

fn connected_with_t1(
    after: Duration,
) -> (LinkThread, Instant, crossbeam_channel::Receiver<crate::port::Leaving>) {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    deliver(&mut lt, &frame_tx, &sabm_frame());
    sent(&port_rx, "the UA");
    lt.inbox.frames = crossbeam_channel::never();
    let now = Instant::now();
    lt.timing.timers.clear();
    lt.apply_timer_at(TimerId::T1, TimerChange::Start(after), now);
    (lt, now, port_rx)
}

#[test]
fn t1_gets_back_the_time_carrier_was_up_however_late_the_link_looks() {
    let ms = Duration::from_millis;
    let (mut lt, now, port_rx) = connected_with_t1(ms(100));

    lt.carrier(true, now + ms(90));
    assert!(lt.step(Woke::Timeout, now + ms(100)));
    lt.carrier(false, now + ms(2090));
    assert!(lt.step(Woke::Timeout, now + ms(2095)));

    assert!(port_rx.try_recv().is_err(), "T1 has 5 ms of clear channel left");
    assert_eq!(lt.timing.timers.at(TimerId::T1), Some(now + ms(2100)));
    assert!(lt.step(Woke::Timeout, now + ms(2100)));
    port_rx.try_recv().expect("T1's enquiry");
}

#[test]
fn a_link_held_by_carrier_is_woken_when_the_channel_clears_and_waits_for_t1_again() {
    let ms = Duration::from_millis;
    let (mut lt, now, _port_rx) = connected_with_t1(ms(100));
    let (clear, woken) = crossbeam_channel::bounded(1);
    lt.inbox.clear = woken;

    lt.carrier(true, now + ms(50));
    assert!(lt.step(Woke::Timeout, now + ms(100)));
    assert_ne!(lt.deadline(), lt.timing.timers.at(TimerId::T1), "T1 is held");

    lt.carrier(false, now + ms(1050));
    clear.send(()).unwrap();
    let woke = lt.poll().expect("the clear channel wakes the link");
    assert!(lt.step(woke, now + ms(1050)));
    assert_eq!(lt.deadline(), Some(now + ms(1100)));
}

#[test]
fn t1_gets_back_a_carrier_that_came_and_went_between_two_looks() {
    let ms = Duration::from_millis;
    let (mut lt, now, port_rx) = connected_with_t1(ms(100));

    lt.carrier(true, now + ms(10));
    lt.carrier(false, now + ms(40));
    lt.carrier(true, now + ms(50));
    lt.carrier(false, now + ms(70));
    assert!(lt.step(Woke::Timeout, now + ms(100)));

    assert!(port_rx.try_recv().is_err(), "T1 has 50 ms of clear channel left");
    assert_eq!(lt.timing.timers.at(TimerId::T1), Some(now + ms(150)));
}

#[test]
fn t1_started_while_carrier_is_up_gets_back_only_what_follows() {
    let ms = Duration::from_millis;
    let (mut lt, now, _port_rx) = connected_with_t1(ms(100));

    lt.carrier(true, now + ms(10));
    lt.apply_timer_at(TimerId::T1, TimerChange::Start(ms(100)), now + ms(60));
    lt.carrier(false, now + ms(80));
    assert!(lt.step(Woke::Timeout, now + ms(90)));

    assert_eq!(lt.timing.timers.at(TimerId::T1), Some(now + ms(180)));
}

#[test]
fn a_link_made_after_carrier_was_up_gets_none_of_that_time() {
    let ms = Duration::from_millis;
    let (lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
    let now = Instant::now();
    lt.carrier(true, now);
    lt.carrier(false, now + ms(5000));

    let origin = switch::Origin {
        route: switch::Route::through(vec![]),
        opened: switch::Opened::Inbound(switch::Admitted::TextService),
    };
    let born = born(lt.key, test_link_params(), origin, switch::Served::Nobody);
    let mut later = LinkThread::build(born, lt.switch.clone(), now + ms(6000));
    later.apply_timer_at(TimerId::T1, TimerChange::Start(ms(100)), now + ms(6000));
    later.reckon_from(now + ms(6050));

    assert_eq!(later.timing.timers.at(TimerId::T1), Some(now + ms(6100)));
}

#[test]
fn carrier_does_not_shift_t3() {
    let ms = Duration::from_millis;
    let (mut lt, now, _port_rx) = connected_with_t1(ms(100));
    lt.apply_timer_at(TimerId::T3, TimerChange::Start(ms(500)), now);

    lt.carrier(true, now + ms(50));
    lt.carrier(false, now + ms(350));
    assert!(lt.step(Woke::Timeout, now + ms(360)));

    assert_eq!(lt.timing.timers.at(TimerId::T1), Some(now + ms(400)));
    assert_eq!(lt.timing.timers.at(TimerId::T3), Some(now + ms(500)));
}

#[test]
fn t1_runs_in_full_after_a_window_that_takes_longer_than_t1_to_send() {
    let ms = Duration::from_millis;
    let (mut lt, _frame_tx, port_rx, session) = connected_with_session();
    for n in 0..4u8 {
        session.send(Pid::NoLayer3, Bytes::from(vec![b'0' + n; 256])).unwrap();
    }
    lt.process_requests();
    assert_eq!(i_frames(&port_rx, Modulus::Mod8).len(), 4);
    let (began, t1) = (lt.timing.now, lt.ctx.t1());
    assert!(t1 < ms(7400), "T1 is {t1:?}");

    lt.port_hears(Report::Sending(true), began);
    for at in [t1, ms(7399)] {
        assert!(lt.step(Woke::Timeout, began + at));
        assert!(port_rx.try_recv().is_err(), "the window is still being sent after {at:?}");
    }
    lt.port_hears(Report::Sending(false), began + ms(7400));
    assert!(lt.step(Woke::Timeout, began + ms(7400)));
    assert_eq!(lt.timing.timers.at(TimerId::T1), Some(began + ms(7400) + t1));

    assert!(lt.step(Woke::Timeout, began + ms(7399) + t1));
    assert!(port_rx.try_recv().is_err(), "T1 has a millisecond left");
    assert!(lt.step(Woke::Timeout, began + ms(7400) + t1));
    port_rx.try_recv().expect("T1's enquiry");
}

#[test]
fn a_round_trip_is_the_clear_channel_time_it_took() {
    let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
    let t0 = Instant::now();
    let begin = Effects { round_trip: RoundTrip::Begin, ..Effects::EMPTY };
    let end =
        Effects { round_trip: RoundTrip::End { allowance: Duration::ZERO }, ..Effects::EMPTY };

    lt.process_effects_at(begin, t0);
    lt.carrier(true, t0 + Duration::from_secs(1));
    lt.carrier(false, t0 + Duration::from_secs(3));
    lt.process_effects_at(end, t0 + Duration::from_secs(4));

    assert_eq!(lt.ctx.t1(), Duration::from_secs(6), "a first sample of 2 s, and 4 times its half");
}

// -- effects processing --

#[test]
fn process_effects_empty() {
    let (mut lt, _frame_tx, port_rx, _mgmt_rx) = test_link_thread();

    lt.process_effects(Effects::EMPTY, When::AsItComes);

    // No frame transmitted, no timers started.
    assert!(port_rx.try_recv().is_err(), "no bytes on port channel");
    assert!(lt.timing.timers.is_empty());
}

#[test]
fn process_effects_transmit() {
    let (mut lt, _frame_tx, port_rx, _mgmt_rx) = test_link_thread();

    let frame = Frame::command_u(id("N7LEM"), id("NJ7P"), Unnumbered::Ua, Poll::NoPoll);
    let expected_bytes = frame.encode();

    let effects = Effects {
        transmit: vec![frame],
        timers: Timers::NONE,
        indications: Vec::new(),
        round_trip: RoundTrip::None,
        lesson: None,
    };
    lt.process_effects(effects, When::AsItComes);

    let transmitted = port_rx.try_recv().expect("expected bytes on port channel");
    assert_eq!(&transmitted[..], &expected_bytes[..]);
}

/// T1 is what the channel has been measured to need, once the
/// link's round trips are stamped.
#[test]
fn the_link_waits_longer_for_a_channel_that_answers_slower() {
    let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
    let least = Duration::from_millis(3680);
    assert_eq!(lt.ctx.t1(), least, "276 octets each way at 1200 baud");
    let t0 = Instant::now();

    let begin = Effects { round_trip: RoundTrip::Begin, ..Effects::EMPTY };
    let end = |allowance| Effects { round_trip: RoundTrip::End { allowance }, ..Effects::EMPTY };
    // Four seconds on the air and a second's allowance: a five
    // second round trip, and four times the least is as long as
    // T1 goes.
    lt.process_effects_at(begin.clone(), t0);
    lt.process_effects_at(end(Duration::from_secs(1)), t0 + Duration::from_secs(4));
    assert_eq!(lt.ctx.t1(), Duration::from_millis(14_720));

    // A round trip discarded, then ended, is no sample.
    lt.process_effects_at(begin, t0);
    lt.process_effects_at(Effects { round_trip: RoundTrip::Discard, ..Effects::EMPTY }, t0);
    lt.process_effects_at(end(Duration::ZERO), t0 + Duration::from_secs(60));
    assert_eq!(lt.ctx.t1(), Duration::from_millis(14_720));
}

// -- link lifecycle --

#[test]
fn link_lifecycle_connect_disconnect() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

    // 1. SABM from peer -> UA response, link becomes Connected.
    deliver(&mut lt, &frame_tx, &sabm_frame());

    assert!(!matches!(lt.link, Link::Disconnected(_)), "link should be connected after SABM");

    let ua = sent(&port_rx, "expected UA response");
    assert!(is_ua(ua.control()), "expected UA, got {:?}", ua.control());

    // 2. DISC from peer -> UA response, link returns to Disconnected.
    let disc = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Disc, Poll::Poll);
    deliver(&mut lt, &frame_tx, &disc);

    let disc_ua = sent(&port_rx, "expected UA for DISC");
    assert!(is_ua(disc_ua.control()), "expected UA for DISC, got {:?}", disc_ua.control());

    assert!(matches!(lt.link, Link::Disconnected(_)), "link should be Disconnected after DISC");

    // Timers should be cleared after disconnect.
    assert!(lt.timing.timers.is_empty(), "timers should be cleared after disconnect");
}
// -----------------------------------------------------------------
// A link and its session
//
// These say what a link owes the session using it: deliver what
// arrives, deliver what it is given, and tell the peer to wait when
// the session stops reading rather than buffering without bound.
// -----------------------------------------------------------------

use crate::session::{self, Ax25Call, Call, Closed, Received, Reset};
use urf::station::testing::id;
use urf_protocol::ax25::Pid;

/// A link with a session attached, not yet connected.
fn test_link_thread_with_session()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let (attachment, session) = session::attach();
    lt.attach(attachment, None);
    (lt, frame_tx, port_rx, session)
}

/// A link with a session attached, connected and its UA drained.
fn connected_with_session()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    connected_with_session_speaking(test_link_params())
}

fn connected_with_session_speaking(
    params: LinkParams,
) -> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let (attachment, session) = session::attach();
    lt.attach(attachment, None);
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    (lt, frame_tx, port_rx, session)
}

/// An I-frame from N7LEM with `info` as sequence `ns`.
fn i_frame(ns: u8, info: &[u8]) -> Frame {
    Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::zero(Modulus::Mod8),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::copy_from_slice(info),
    )
}

/// The control field of every frame waiting on the wire, in order.
fn controls(port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>) -> Vec<ControlField> {
    let mut fields = Vec::new();
    while let Ok(raw) = port_rx.try_recv() {
        let frame = Frame::parse(&raw).expect("valid AX.25 frame");
        fields.push(frame.control());
    }
    fields
}

/// The receive window `test_link_params` gives a link.
const WINDOW: usize = 4;

fn rnr(nr: u8) -> ControlField {
    ControlField::S {
        kind: SupervisoryKind::Rnr,
        nr: Seq::new(nr, Modulus::Mod8).unwrap(),
        poll_final: PollFinal::Final(Final::NotFinal),
    }
}

fn rr(nr: u8) -> ControlField {
    ControlField::S {
        kind: SupervisoryKind::Rr,
        nr: Seq::new(nr, Modulus::Mod8).unwrap(),
        poll_final: PollFinal::Final(Final::NotFinal),
    }
}

fn is_ua(control: ControlField) -> bool {
    matches!(control, ControlField::U { kind: UnnumberedKind::Ua, .. })
}

fn peer_says(kind: SupervisoryKind, nr: u8) -> Frame {
    Frame::response_s(
        id("NJ7P"),
        id("N7LEM"),
        kind,
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Final::NotFinal,
    )
}

fn v20() -> session::Effective {
    session::Effective {
        modulus: Modulus::Mod8,
        window: 4,
        n1: 256,
        paclen: 256,
        compression: false,
        largest_packet: 256,
        segments: false,
    }
}

fn up_with(effective: session::Effective) -> Received {
    Received::Connected(session::Established::Ax25(effective))
}

fn up() -> Received {
    up_with(v20())
}

fn data_x() -> Received {
    Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"x") }
}

#[test]
fn a_dama_poll_of_another_link_wakes_this_one_to_send_the_disc_it_holds() {
    let params = LinkParams { dama_slave: Some(SLAVE), ..test_link_params() };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let from_master = from_master(&lt);
    let (master_polls, polled) = crossbeam_channel::bounded(1);
    lt.inbox.polled = polled;
    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert!(is_ua(sent(&port_rx, "the UA").control()));
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0).as_dama_master());

    assert!(lt.step(Woke::Control(Ok(switch::Control::Disconnect)), Instant::now()));
    assert!(matches!(from_master.try_recv(), Ok(dama::Report::MasterSpeaks)));
    assert!(from_master.is_empty(), "the DISC waits for the station's turn");

    master_polls.send(()).unwrap();
    let woke = lt.poll().expect("the poll wakes the link");
    assert!(lt.step(woke, Instant::now()));
    let disc = Frame::command_u(id("N7LEM"), id("NJ7P"), Unnumbered::Disc, Poll::Poll);
    assert_eq!(turn(&from_master), (vec![disc], vec![]));
    assert!(port_rx.is_empty());
}

#[test]
fn a_masters_call_given_to_a_link_once_it_has_been_accepted_is_answered_at_the_next_poll() {
    let params = LinkParams { dama_slave: Some(SLAVE), ..test_link_params() };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let from_master = from_master(&lt);
    let (attachment, _session) = session::attach();
    let sabm = sabm_frame().as_dama_master();
    let call = Addressed::parse(&sabm.encode()).unwrap();
    lt.serve(switch::Served::Called(attachment, Box::new(call), Default::default()));
    assert!(matches!(from_master.try_recv(), Ok(dama::Report::MasterSpeaks)));
    assert!(from_master.is_empty() && port_rx.is_empty(), "the UA waits for a poll");

    deliver(&mut lt, &frame_tx, &sabm);
    let ua = Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Ua, Final::Final);
    assert_eq!(turn(&from_master), (vec![ua], vec![]));
    assert!(from_master.is_empty() && port_rx.is_empty());
}

#[test]
fn a_link_that_answers_a_masters_disc_does_so_in_the_turn_and_is_then_under_no_master() {
    let params = LinkParams { dama_slave: Some(SLAVE), ..test_link_params() };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let from_master = from_master(&lt);
    deliver(&mut lt, &frame_tx, &sabm_frame().as_dama_master());
    let ua = Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Ua, Final::Final);
    assert!(matches!(from_master.try_recv(), Ok(dama::Report::MasterSpeaks)));
    assert_eq!(turn(&from_master), (vec![ua.clone()], vec![]));

    deliver(&mut lt, &frame_tx, &disc_frame().as_dama_master());
    assert_eq!(turn(&from_master), (vec![ua], vec![]));
    assert!(matches!(from_master.try_recv(), Ok(dama::Report::MasterGone)));
    assert!(from_master.is_empty() && port_rx.is_empty());
}

#[test]
fn a_link_that_is_down_answers_a_masters_poll_with_a_dm_in_the_turn_the_poll_gives() {
    let params = LinkParams { dama_slave: Some(SLAVE), ..test_link_params() };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let from_master = from_master(&lt);
    let dm = Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::Final);

    deliver(&mut lt, &frame_tx, &masters_poll(0));
    assert_eq!(turn(&from_master), (vec![dm.clone()], vec![]));
    assert!(from_master.is_empty() && port_rx.is_empty());

    let nr = Seq::zero(Modulus::Mod8);
    let unmarked = Frame::command_s(id("NJ7P"), id("N7LEM"), SupervisoryKind::Rr, nr, Poll::Poll);
    deliver(&mut lt, &frame_tx, &unmarked);
    assert_eq!(sent(&port_rx, "the DM"), dm);
    assert!(from_master.is_empty());
}

#[test]
fn a_link_that_is_down_on_a_port_that_is_no_dama_slave_gives_the_port_no_turn() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    deliver(&mut lt, &frame_tx, &masters_poll(0));
    let dm = Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::Final);
    assert_eq!(sent(&port_rx, "the DM"), dm);
    assert!(from_master(&lt).is_empty());
}

#[test]
fn a_link_whose_thread_ends_leaves_its_port_under_no_master() {
    let params = LinkParams { dama_slave: Some(SLAVE), ..test_link_params() };
    let (mut lt, frame_tx, _port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let from_master = from_master(&lt);
    deliver(&mut lt, &frame_tx, &sabm_frame().as_dama_master());
    drop(lt);
    let last = from_master.try_iter().last();
    assert!(matches!(last, Some(dama::Report::MasterGone)), "{last:?}");
}

fn from_master(lt: &LinkThread) -> crossbeam_channel::Receiver<dama::Report> {
    lt.switch.mac(lt.key.port).expect("the link's port").dama_reports()
}

fn turn(from_master: &crossbeam_channel::Receiver<dama::Report>) -> (Vec<Frame>, Vec<Frame>) {
    let Ok(dama::Report::Turn(dama::Turn { answer, data })) = from_master.try_recv() else {
        panic!("no turn");
    };
    let read = |frames: Vec<port::Leaving>| {
        frames.iter().map(|leaving| Frame::parse(leaving).unwrap()).collect()
    };
    (read(answer), read(data))
}

fn masters_poll(nr: u8) -> Frame {
    let nr = Seq::new(nr, Modulus::Mod8).unwrap();
    Frame::command_s(id("NJ7P"), id("N7LEM"), SupervisoryKind::Rr, nr, Poll::Poll).as_dama_master()
}

#[test]
fn text_a_full_window_left_waiting_goes_in_the_turn_of_the_poll_that_makes_room_for_it() {
    let params = LinkParams { dama_slave: Some(SLAVE), ..test_link_params() };
    let (mut lt, frame_tx, port_rx, session) = connected_with_session_speaking(params);
    let from_master = from_master(&lt);
    deliver(&mut lt, &frame_tx, &masters_poll(0));
    assert!(matches!(from_master.try_recv(), Ok(dama::Report::MasterSpeaks)));
    let answer = || {
        let nr = Seq::zero(Modulus::Mod8);
        vec![Frame::response_s(id("N7LEM"), id("NJ7P"), SupervisoryKind::Rr, nr, Final::Final)]
    };
    assert_eq!(turn(&from_master), (answer(), vec![]));

    let lines = [&b"1"[..], b"2", b"3", b"4", b"5"].map(|line| (Pid::NoLayer3, line.into()));
    for (pid, line) in lines.clone() {
        session.send(pid, line).unwrap();
    }
    lt.process_requests();
    assert!(from_master.is_empty());

    let ours = |ns: u8, (pid, line): &(Pid, Bytes)| {
        let (ns, nr) = (Seq::new(ns, Modulus::Mod8).unwrap(), Seq::zero(Modulus::Mod8));
        Frame::command_i(id("N7LEM"), id("NJ7P"), ns, nr, Poll::NoPoll, *pid, line.clone())
    };
    let sent: Vec<Frame> = (0..).zip(&lines).map(|(ns, line)| ours(ns, line)).collect();
    deliver(&mut lt, &frame_tx, &masters_poll(0));
    assert_eq!(turn(&from_master), (answer(), sent[..WINDOW].to_vec()));
    deliver(&mut lt, &frame_tx, &masters_poll(4));
    assert_eq!(turn(&from_master), (answer(), sent[WINDOW..].to_vec()));
    assert!(from_master.is_empty() && port_rx.is_empty());
}

#[test]
fn a_link_that_comes_up_tells_its_session() {
    let (_lt, _frame_tx, _port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
}

#[test]
fn a_user_with_no_room_is_told_the_link_is_up_when_it_has_some_and_only_once() {
    let (attachment, mut session) = session::attach();
    let mut user = User::new(Number(1), attachment, None);
    for _ in 0..UP_CAPACITY {
        user.end.room().unwrap().unwrap().send(data_x());
    }
    let established = session::Established::Ax25(v20());
    assert_eq!(user.tell_up(established), Ok(false));

    assert_eq!(session.try_recv(), Some(data_x()));
    assert_eq!(user.tell_up(established), Ok(true));
    for _ in 1..UP_CAPACITY {
        assert_eq!(session.try_recv(), Some(data_x()));
    }
    assert_eq!(session.try_recv(), Some(up()));

    assert_eq!(user.tell_up(established), Ok(true));
    assert_eq!(session.try_recv(), None);
}

#[test]
fn a_user_that_has_gone_is_not_told_the_link_is_up() {
    let (attachment, session) = session::attach();
    let mut user = User::new(Number(1), attachment, None);
    drop(session);
    assert_eq!(user.tell_up(session::Established::Ax25(v20())), Err(session::Gone));
    assert!(!user.told_up);
}

#[test]
fn data_off_the_wire_reaches_the_session() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));

    deliver(&mut lt, &frame_tx, &i_frame(0, b"HELLO"));

    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"HELLO") })
    );
}

#[test]
fn a_session_that_stops_reading_tells_the_peer_to_wait() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));

    // The session reads nothing from here on.  Its channel takes
    // UP_CAPACITY frames and the receive window WINDOW more.  Each
    // is acknowledged as it arrives, and T2 is what says so, so
    // nothing goes out while there is still room.
    let fills = UP_CAPACITY + WINDOW - 1;
    for n in 0..fills {
        deliver(&mut lt, &frame_tx, &i_frame((n % 8) as u8, b"x"));
        assert_eq!(controls(&port_rx), vec![], "frame {n} is taken without a word");
    }

    // The one that fills the window says so.  N(R) counts everything
    // received, read or not: what the peer must not do is send more.
    for n in fills..(fills + 3) {
        deliver(&mut lt, &frame_tx, &i_frame((n % 8) as u8, b"x"));
        assert_eq!(controls(&port_rx), vec![], "frame {n} draws nothing at once");
    }
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(1));
    assert_eq!(controls(&port_rx), vec![rnr(((fills + 1) % 8) as u8)]);
    assert_eq!(session.try_recv(), Some(data_x()), "and the session still has its channel to read");
}

/// A session that makes room does not wake its link, so a link holding
/// what its session had no room for looks again soon.
#[test]
fn a_link_holding_what_its_session_had_no_room_for_looks_again_soon() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    for n in 0..=UP_CAPACITY {
        deliver(&mut lt, &frame_tx, &i_frame((n % 8) as u8, b"x"));
    }
    assert_eq!(lt.deadline(), Some(lt.timing.now + Duration::from_millis(20)));
}

#[test]
fn a_session_that_starts_reading_again_lets_the_peer_continue() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let fills = UP_CAPACITY + WINDOW - 1;
    for n in 0..=fills {
        deliver(&mut lt, &frame_tx, &i_frame((n % 8) as u8, b"x"));
    }
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(1));
    assert_eq!(controls(&port_rx), vec![rnr(((fills + 1) % 8) as u8)]);

    // The session reads what its channel holds: UP_CAPACITY
    // frames, no more.
    for _ in 0..UP_CAPACITY {
        assert_eq!(session.try_recv(), Some(data_x()));
    }
    assert_eq!(session.try_recv(), None);

    // The link drains the window into the room that made.  The
    // first frame out withdraws the RNR, at the N(R) the RNR
    // named: what changed is that there is room, not what we have.
    lt.drain_to_session();
    assert_eq!(controls(&port_rx), vec![rr(((fills + 1) % 8) as u8)]);
    for _ in 0..WINDOW {
        assert_eq!(session.try_recv(), Some(data_x()));
    }
    assert_eq!(session.try_recv(), None);
}

#[test]
fn what_arrives_is_acknowledged_when_t2_expires() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));

    // Two frames arrive and reach the session.  Nothing goes back
    // at once: T2 is the wait that lets the acknowledgment ride
    // with whatever we send next.
    for n in 0..2u8 {
        deliver(&mut lt, &frame_tx, &i_frame(n, b"x"));
    }
    assert_eq!(controls(&port_rx), vec![]);
    assert_eq!(session.try_recv(), Some(data_x()));
    assert_eq!(session.try_recv(), Some(data_x()));

    // Nothing was sent, so T2 says it alone, and once.
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(1));
    assert_eq!(controls(&port_rx), vec![rr(2)]);
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(2));
    assert_eq!(controls(&port_rx), vec![]);
}

#[test]
fn a_session_attached_to_a_link_already_up_is_told_at_once() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");

    let (attachment, mut session) = session::attach();
    lt.attach(attachment, None);
    assert_eq!(session.try_recv(), Some(up()));
    assert_eq!(session.try_recv(), None);
}

#[test]
fn a_link_that_ends_leaves_the_link_table_before_anyone_is_told() {
    let (mut lt, frame_tx, _port_rx, mgmt_rx) = test_link_thread();
    let key = *lt.key();
    let (frames, _frames) = crossbeam_channel::unbounded();
    lt.switch.insert_link(key, switch::LinkEntry::fed_by(frames));
    let (attachment, mut session) = session::attach();
    lt.attach(attachment, None);
    let (router, mut routing) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Netrom, router));
    for frame in [sabm_frame(), disc_frame()] {
        assert!(lt.switch.lookup_link(&key).is_some());
        frame_tx.send(&frame).unwrap();
        let woke = lt.poll().expect("the frame wakes the link");
        let goes_on = lt.step(woke, Instant::now());
        assert_eq!(goes_on, frame == sabm_frame());
    }
    let closed = session::Received::Closed(session::Closed::Normal);
    assert_eq!(std::iter::from_fn(|| session.try_recv()).last(), Some(closed.clone()));
    assert_eq!(std::iter::from_fn(|| routing.try_recv()).last(), Some(closed));
    assert!(lt.switch.lookup_link(&key).is_none());

    let (frames, _frames) = crossbeam_channel::unbounded();
    lt.switch.insert_link(key, switch::LinkEntry::fed_by(frames));
    let switch = lt.switch.clone();
    drop(lt);
    assert!(switch.lookup_link(&key).is_some(), "the new link's entry is its own");
    let down: Vec<LinkKey> = mgmt_rx
        .try_iter()
        .map(|command| match command {
            switch::Command::LinkDown { key } => key,
            other => panic!("{other:?} is not a link going down"),
        })
        .collect();
    assert_eq!(down, vec![key]);
}

#[test]
fn dropping_the_session_takes_the_link_down() {
    let (mut lt, frame_tx, port_rx, session) = connected_with_session();
    drop(session);
    lt.process_requests();
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::Poll),
        }]
    );
    assert!(!lt.finished(), "the link waits for the peer to answer the DISC");

    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final),
    );
    assert!(lt.finished(), "and then has nothing left to do");
}

#[test]
fn a_link_taken_down_at_shutdown_tells_its_session_why() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));

    // The switch clears the link table at shutdown: the frame
    // channel closes, the link sends DISC and ends, and the
    // session is told packetd is shutting down.
    drop(frame_tx);
    lt.run();
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::Poll),
        }]
    );
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::DaemonShutdown)));
    assert_eq!(session.try_recv(), None);
}

#[test]
fn a_disconnect_waits_for_what_the_session_wrote_to_be_acknowledged() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));

    // The session writes a greeting and is done with the link.
    session.send(Pid::NoLayer3, Bytes::from_static(b"greeting")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"greeting");
    session.disconnect().unwrap();
    lt.process_requests();
    assert_eq!(
        controls(&port_rx),
        vec![],
        "DISC waits for the greeting the peer has not acknowledged"
    );
    assert!(matches!(lt.link, Link::Connected(_)));

    // The peer acknowledges it: the link may come down now.
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::Poll),
        }]
    );
}

#[test]
fn a_disconnect_waits_for_what_the_peer_would_not_take_yet() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));

    // The peer says it is busy, so the write stays held: the
    // transmit window will not take it.
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    session.send(Pid::NoLayer3, Bytes::from_static(b"greeting")).unwrap();
    session.disconnect().unwrap();
    lt.process_requests();
    assert_eq!(i_frames_of(&port_rx), vec![], "the peer is busy");
    assert_eq!(controls(&port_rx), vec![], "DISC waits for a greeting that has not gone at all");

    // The peer is ready again: the greeting goes.  The goodbye
    // behind it is read only now, since a link holding a piece the
    // window refused does not read its session's channel.
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    assert_eq!(i_frame_info(&port_rx), b"greeting");
    lt.process_requests();
    assert_eq!(controls(&port_rx), vec![], "DISC waits for the greeting to be acknowledged");

    // The peer acknowledges it: the DISC follows.
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::Poll),
        }]
    );
}

#[test]
fn a_link_whose_session_only_writes_is_not_reaped() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let kill = test_link_params().kill_timeout.expect("the test links reap");

    // The connection is long past: nothing has arrived since.
    lt.timing.last_data = Some(Instant::now() - kill);

    // The session writes, and the peer takes it.  That is
    // activity: the link is in use.
    session.send(Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"x");
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    let written_at = Instant::now();

    lt.reap_if_idle_at(written_at + Duration::from_secs(1));
    assert_eq!(controls(&port_rx), vec![], "a link in use is not reaped");

    // Past the kill timeout from the write: the link is reaped.
    let reaped_at = written_at + kill + Duration::from_secs(1);
    lt.reap_if_idle_at(reaped_at);
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::Poll),
        }],
        "an idle link is reaped"
    );
    // Coming down, it waits for the DISC's answer, not for a kill
    // timer that has already done its work.
    assert_eq!(lt.deadline(), lt.timing.timers.at(TimerId::T1));
    assert!(lt.deadline() > Some(reaped_at));
}

/// A peer's XID answered with no SABM(E) after it is reaped by the kill
/// timer, and nothing is sent: there is no link to take down.
#[test]
fn an_answered_xid_whose_sabm_never_comes_is_reaped() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let kill = test_link_params().kill_timeout.expect("the test links reap");
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Xid, Poll::Poll),
    );
    let answered_at = lt.timing.now;
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::U {
            kind: UnnumberedKind::Xid,
            poll_final: PollFinal::Final(Final::Final),
        }]
    );
    assert!(matches!(lt.link, Link::XidAnswered(_)));
    assert_eq!(lt.deadline(), Some(answered_at + kill));

    lt.reap_if_idle_at(answered_at + kill);
    assert_eq!(controls(&port_rx), vec![], "nothing to take down");
    assert!(lt.finished());
}

#[test]
fn data_that_arrives_during_recovery_reaches_the_session() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));

    // T3 expires: the link polls and is in timer recovery.
    let t3 = Duration::from_secs(180);
    lt.fire_expired_timers_at(Instant::now() + t3 + Duration::from_millis(1));
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::zero(Modulus::Mod8),
            poll_final: PollFinal::Poll(Poll::Poll),
        }]
    );
    assert!(matches!(lt.link, Link::TimerRecovery(_)));

    // The peer sends data before it answers the poll.  It is the
    // session's now, not after recovery.
    deliver(&mut lt, &frame_tx, &i_frame(0, b"x"));
    assert_eq!(session.try_recv(), Some(data_x()));
    assert!(matches!(lt.link, Link::TimerRecovery(_)));
}

#[test]
fn a_write_during_recovery_goes_out_while_the_window_is_open() {
    let (mut lt, _frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(181));
    let _ = controls(&port_rx);
    assert!(matches!(lt.link, Link::TimerRecovery(_)));

    session.send(Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"x");
    assert!(lt.queued.is_empty());
}

// --- Segmentation and compression, above the window ---

fn params_compressing(compression: bool) -> LinkParams {
    let mut params = test_link_params();
    params.params = NegotiatedParams::from(protocol::ax25::state::Configured {
        window_size: Mod8Window::new(4).unwrap(),
        ..Default::default()
    })
    .with_compression(compression);
    params
}

fn v22_xid(compression: bool) -> Vec<u8> {
    let mut offered = vec![
        0x02, 0x02, 0x21, 0x00, 0x03, 0x03, 0x82, 0xA8, 0x02, 0x06, 0x02, 0x08, 0x00, 0x08, 0x01,
        0x04,
    ];
    if compression {
        offered.extend_from_slice(&[0x10, 0x00]);
    }
    offered
}

/// A link at `modulus` with a session, connected by the peer's
/// SABM, or its XID and SABME, and its answers drained.
fn connected_at(
    modulus: Modulus,
    compression: bool,
) -> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) =
        test_link_thread_speaking(params_compressing(compression));
    let (attachment, mut session) = session::attach();
    lt.attach(attachment, None);
    let kind = match modulus {
        Modulus::Mod8 => Unnumbered::Sabm,
        Modulus::Mod128 => {
            deliver(&mut lt, &frame_tx, &xid_offering(&v22_xid(compression)));
            port_rx.try_recv().expect("the XID answered");
            Unnumbered::Sabme
        }
    };
    deliver(&mut lt, &frame_tx, &Frame::command_u(id("NJ7P"), id("N7LEM"), kind, Poll::Poll));
    port_rx.try_recv().expect("UA");
    let (largest_packet, segments) = match modulus {
        Modulus::Mod8 => (256, false),
        Modulus::Mod128 => (32_639, true),
    };
    let effective = session::Effective { modulus, compression, largest_packet, segments, ..v20() };
    assert_eq!(session.try_recv(), Some(up_with(effective)));
    (lt, frame_tx, port_rx, session)
}

#[test]
fn text_on_a_link_made_with_sabme_and_no_xid_goes_out_in_plain_i_frames() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) =
        test_link_thread_speaking(params_compressing(false));
    let (attachment, mut session) = session::attach();
    lt.attach(attachment, None);
    let sabme = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabme, Poll::Poll);
    deliver(&mut lt, &frame_tx, &sabme);
    port_rx.try_recv().expect("UA");
    let effective = session::Effective { modulus: Modulus::Mod128, ..v20() };
    assert_eq!(session.try_recv(), Some(up_with(effective)));
    let data = counted_lines(600);
    session.send(Pid::NoLayer3, data.clone()).unwrap();
    lt.process_requests();
    assert_eq!(
        i_frames(&port_rx, Modulus::Mod128),
        vec![
            (Pid::NoLayer3, data.slice(..256)),
            (Pid::NoLayer3, data.slice(256..512)),
            (Pid::NoLayer3, data.slice(512..)),
        ]
    );
}

/// Every I-frame waiting on the wire as (PID, info), in order.
fn i_frames(
    port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>,
    modulus: Modulus,
) -> Vec<(Pid, Bytes)> {
    let mut out = Vec::new();
    while let Ok(raw) = port_rx.try_recv() {
        let frame = Frame::parse_with_modulus(&raw, modulus).expect("valid AX.25 frame");
        if matches!(frame.control(), ControlField::I { .. }) {
            out.push((frame.pid().expect("an I-frame has a PID"), frame.info().clone()));
        }
    }
    out
}

/// The peer's I-frames, numbered from `first`, one per piece.
fn peer_i_frames(pieces: &[(Pid, Bytes)], first: usize, modulus: Modulus) -> Vec<Frame> {
    peer_i_frames_taking(Seq::zero(modulus), pieces, first, modulus)
}

fn peer_i_frames_taking(
    nr: Seq,
    pieces: &[(Pid, Bytes)],
    first: usize,
    modulus: Modulus,
) -> Vec<Frame> {
    pieces
        .iter()
        .enumerate()
        .map(|(n, (pid, data))| {
            Frame::command_i(
                id("NJ7P"),
                id("N7LEM"),
                Seq::new(((first + n) % usize::from(modulus.value())) as u8, modulus).unwrap(),
                nr,
                Poll::NoPoll,
                *pid,
                data.clone(),
            )
        })
        .collect()
}

#[test]
fn a_write_above_the_i_field_goes_out_in_segments_on_a_v22_link() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod128, false);
    let data = Bytes::from(vec![b'x'; 257]);
    session.send(Pid::NoLayer3, data.clone()).unwrap();
    lt.process_requests();
    let expected = protocol::ax25::segment::SegmentSession::new()
        .segment_outbound(Pid::NoLayer3, &data, 256)
        .unwrap();
    assert_eq!(expected.len(), 2, "257 bytes are two segments at 256");
    assert_eq!(i_frames(&port_rx, Modulus::Mod128), expected);
}

#[test]
fn a_write_above_the_i_field_is_split_plainly_on_a_v20_link() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod8, false);
    let data = vec![b'y'; 300];
    session.send(Pid::NoLayer3, Bytes::from(data.clone())).unwrap();
    lt.process_requests();
    assert_eq!(
        i_frames(&port_rx, Modulus::Mod8),
        vec![
            (Pid::NoLayer3, Bytes::copy_from_slice(&data[..256])),
            (Pid::NoLayer3, Bytes::copy_from_slice(&data[256..])),
        ],
        "v2.0 has no segmenter: the write goes out in I-fields of max_info_len"
    );
}

#[test]
fn segments_off_the_wire_reach_the_session_whole() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_at(Modulus::Mod128, false);
    let data = Bytes::from(vec![b'z'; 257]);
    let pieces = protocol::ax25::segment::SegmentSession::new()
        .segment_outbound(Pid::NoLayer3, &data, 256)
        .unwrap();
    for frame in peer_i_frames(&pieces, 0, Modulus::Mod128) {
        deliver(&mut lt, &frame_tx, &frame);
    }
    assert_eq!(session.try_recv(), Some(Received::Data { pid: Pid::NoLayer3, data }));
    assert_eq!(session.try_recv(), None, "the segments themselves are not delivered");
}

#[test]
fn a_write_on_a_compressing_link_goes_out_compressed() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod128, true);
    let data = Bytes::from(vec![b'a'; 300]);
    session.send(Pid::NoLayer3, data.clone()).unwrap();
    lt.process_requests();
    let expected = protocol::ax25::compress::CompressSession::new()
        .compress_outbound(Pid::NoLayer3, &[&data], 256, 4)
        .expect("300 of one byte compress")
        .frames;
    assert_eq!(expected.len(), 1);
    assert_eq!(i_frames(&port_rx, Modulus::Mod128), expected);
}

#[test]
fn a_write_longer_than_an_i_field_when_compressed_goes_out_as_one_batch_in_several_frames() {
    for modulus in [Modulus::Mod8, Modulus::Mod128] {
        let (mut lt, _frame_tx, port_rx, session) = connected_at(modulus, true);
        let data = counted_lines(1500);
        session.send(Pid::NoLayer3, data.clone()).unwrap();
        lt.process_requests();
        let batch = compressed_batch(&data);
        assert_eq!(batch.len(), 3);
        assert_eq!(i_frames(&port_rx, modulus), batch);
    }
}

#[test]
fn a_write_whose_batch_would_be_longer_than_the_window_goes_out_uncompressed() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod8, true);
    let data = counted_lines(3000);
    session.send(Pid::NoLayer3, data.clone()).unwrap();
    lt.process_requests();
    let expected: Vec<_> =
        [0..256, 256..512, 512..768, 768..1024].map(|at| (Pid::NoLayer3, data.slice(at))).to_vec();
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), expected);
}

fn writes(data: &Bytes, len: usize) -> Vec<Bytes> {
    data.chunks(len).map(|write| data.slice_ref(write)).collect()
}

#[test]
fn text_waiting_when_a_write_is_cut_goes_out_with_it_in_one_batch() {
    for modulus in [Modulus::Mod8, Modulus::Mod128] {
        let (mut lt, _frame_tx, port_rx, session) = connected_at(modulus, true);
        let data = counted_lines(600);
        for write in writes(&data, 200) {
            session.send(Pid::NoLayer3, write).unwrap();
        }
        lt.process_requests();
        let batch = compressed_batch(&data);
        assert_eq!(batch.len(), 2);
        assert_eq!(i_frames(&port_rx, modulus), batch);
    }
}

#[test]
fn text_waiting_on_a_link_that_agreed_no_compression_goes_out_a_write_at_a_time() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod8, false);
    let data = counted_lines(600);
    for write in writes(&data, 200) {
        session.send(Pid::NoLayer3, write).unwrap();
    }
    lt.process_requests();
    let expected: Vec<_> =
        [0..200, 200..400, 400..600].map(|at| (Pid::NoLayer3, data.slice(at))).to_vec();
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), expected);
}

#[test]
fn a_write_the_window_has_no_room_for_waits_for_the_next_batch() {
    let (mut lt, frame_tx, port_rx, session) = connected_at(Modulus::Mod8, true);
    let data = counted_lines(3000);
    for write in writes(&data, 1000) {
        session.send(Pid::NoLayer3, write).unwrap();
    }
    lt.process_requests();
    let first = compressed_batch(&data[..2000]);
    assert_eq!(first.len(), 4);
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), first);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 4));
    lt.process_requests();
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), compressed_batch(&data[2000..]));
}

#[test]
fn a_paclen_set_between_two_writes_ends_the_batch() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod8, true);
    let data = counted_lines(400);
    session.send(Pid::NoLayer3, data.slice(..200)).unwrap();
    let paclen = Setting::Paclen(Bounded::new(200).unwrap());
    let mut set = std::pin::pin!(session.tune(Ask::Set(paclen.clone())));
    assert_eq!(futures_util::FutureExt::now_or_never(&mut set), None);
    session.send(Pid::NoLayer3, data.slice(200..)).unwrap();
    lt.process_requests();
    assert_eq!(
        i_frames(&port_rx, Modulus::Mod8),
        [compressed_batch(&data[..200]), compressed_batch(&data[200..])].concat()
    );
    assert_eq!(futures_util::FutureExt::now_or_never(&mut set), Some(Some(paclen)));
}

#[test]
fn a_write_under_another_pid_ends_the_batch_and_goes_out_in_its_turn() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod8, true);
    let data = counted_lines(600);
    session.send(Pid::NoLayer3, data.slice(..200)).unwrap();
    session.send(Pid::NetRom, data.slice(200..400)).unwrap();
    session.send(Pid::NoLayer3, data.slice(400..)).unwrap();
    lt.process_requests();
    let expected = [
        compressed_batch(&data[..200]),
        vec![(Pid::NetRom, data.slice(200..400))],
        compressed_batch(&data[400..]),
    ];
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), expected.concat());
}

#[test]
fn a_disconnect_behind_writes_ends_the_batch_and_waits_for_it() {
    let (mut lt, frame_tx, port_rx, session) = connected_at(Modulus::Mod8, true);
    let data = counted_lines(400);
    for write in writes(&data, 200) {
        session.send(Pid::NoLayer3, write).unwrap();
    }
    session.disconnect().unwrap();
    lt.process_requests();
    let batch = compressed_batch(&data);
    assert_eq!(batch.len(), 1);
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), batch);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::Poll)
        }]
    );
}

#[test]
fn text_waiting_with_another_circuits_write_behind_it_still_goes_out_in_one_batch() {
    let (mut lt, frame_tx, port_rx, text) = connected_at(Modulus::Mod8, true);
    let [ip, arp] = [0xCC, 0xCD].map(|pid| {
        let (attachment, circuit) = session::attach();
        let listed = ClientPid::try_from(pid).unwrap();
        lt.serve(switch::Served::Circuit(listed, attachment, None));
        circuit
    });
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    ip.send(Pid::from(0xCC), Bytes::from_static(b"ip")).unwrap();
    step_now(&mut lt);
    let data = counted_lines(400);
    for write in writes(&data, 200) {
        text.send(Pid::NoLayer3, write).unwrap();
    }
    step_now(&mut lt);
    arp.send(Pid::from(0xCD), Bytes::from_static(b"arp")).unwrap();
    step_now(&mut lt);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    let sent = [
        vec![(Pid::from(0xCC), Bytes::from_static(b"ip"))],
        compressed_batch(&data),
        vec![(Pid::from(0xCD), Bytes::from_static(b"arp"))],
    ];
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), sent.concat());
}

#[test]
fn a_batch_is_acknowledged_once_the_peer_has_all_its_frames() {
    let (mut lt, frame_tx, _port_rx, session) = connected_at(Modulus::Mod8, true);
    for write in writes(&counted_lines(600), 200) {
        session.send(Pid::NoLayer3, write).unwrap();
    }
    lt.process_requests();
    let unacknowledged = |lt: &LinkThread| -> Vec<(usize, usize)> {
        lt.queued.sent.iter().map(|sent| (sent.batch.writes(), sent.pieces)).collect()
    };
    assert_eq!(unacknowledged(&lt), [(3, 2)]);
    for (nr, left) in [(1, vec![(3, 1)]), (2, vec![])] {
        deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, nr));
        lt.forget_acknowledged();
        assert_eq!(unacknowledged(&lt), left);
    }
}

#[test]
fn a_batch_held_across_a_reset_is_queued_again_whole_and_in_order() {
    let data = counted_lines(600);
    let (lt, sent) = held_across_a_reset(
        protocol::ax25::state::Configured { compression: true, ..Default::default() },
        &[0x03, 0x03, 0x82, 0xA4, 0x02, 0x10, 0x00],
        session::Effective { compression: true, segments: true, ..v20() },
        &writes(&data, 200),
    );
    assert!(!lt.ctx.compression());
    let expected: Vec<_> =
        [0..200, 200..400, 400..600].map(|at| (Pid::NoLayer3, data.slice(at))).to_vec();
    assert_eq!(sent, expected);
}

#[test]
fn a_batch_queued_again_is_gathered_again_where_the_new_link_compresses() {
    let (mut lt, frame_tx, port_rx, session) = connected_at(Modulus::Mod8, true);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    let data = counted_lines(600);
    for write in writes(&data, 200) {
        session.send(Pid::NoLayer3, write).unwrap();
    }
    lt.process_requests();
    lt.queued.for_a_new_link(&[]);
    assert_eq!(lt.held_for_transmit(), 3);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), compressed_batch(&data));
}

#[test]
fn a_batch_the_old_link_took_the_start_of_is_gone_with_it_whole() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_at(Modulus::Mod8, true);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    session.send(Pid::NoLayer3, Bytes::from_static(b"first")).unwrap();
    lt.process_requests();
    let data = counted_lines(2000);
    for write in writes(&data, 1000) {
        session.send(Pid::NoLayer3, write).unwrap();
    }
    lt.process_requests();
    let first = vec![(Pid::NoLayer3, Bytes::from_static(b"first"))];
    let batch = compressed_batch(&data);
    assert_eq!(batch.len(), 4);
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), [first, batch[..3].to_vec()].concat());

    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), vec![]);
    assert_eq!(lt.held_for_transmit(), 0);
}

#[test]
fn a_session_is_told_of_each_write_of_a_batch() {
    let (mut lt, frame_tx, _port_rx, session) = connected_at(Modulus::Mod8, true);
    let now = Instant::now();
    frame_tx.send(&peer_says(SupervisoryKind::Rnr, 0)).unwrap();
    stepped(&mut lt, now);
    for write in writes(&counted_lines(600), 200) {
        session.send(Pid::NoLayer3, write).unwrap();
    }
    stepped(&mut lt, now);
    let told = |session: &session::Session| {
        let figures = session.figures();
        (figures.taken, figures.sending.unsent, figures.sending.unacknowledged)
    };
    assert_eq!(told(&session), (3, 3, 0));
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 0)).unwrap();
    stepped(&mut lt, now);
    assert_eq!(told(&session), (3, 0, 2));
}

#[test]
fn a_session_may_write_no_more_ahead_of_a_batch_than_ahead_of_a_write() {
    use futures_util::FutureExt;

    let write = || Bytes::from(vec![b'a'; 100]);
    let waits = |writer: &session::Writer| {
        let Some(room) = writer.room().now_or_never() else { return false };
        room.unwrap().ask(session::Request::Data { pid: Pid::NoLayer3, data: write() }).is_ok()
    };
    let at_once = |writer: &session::Writer| writer.try_send(Pid::NoLayer3, write()).is_ok();
    let ways: [&dyn Fn(&session::Writer) -> bool; 2] = [&waits, &at_once];
    for (compression, accepts) in [false, true].into_iter().flat_map(|c| ways.map(|w| (c, w))) {
        let (mut lt, frame_tx, _port_rx, session) = connected_at(Modulus::Mod8, compression);
        let (_reader, writer) = session.split();
        let accepted = || (0..20).take_while(|_| accepts(&writer)).count();
        let now = Instant::now();
        frame_tx.send(&peer_says(SupervisoryKind::Rnr, 0)).unwrap();
        stepped(&mut lt, now);
        assert_eq!(accepted(), 8);
        stepped(&mut lt, now);
        assert_eq!(accepted(), 1);
        stepped(&mut lt, now);
        assert_eq!(accepted(), 0);
    }
}

#[test]
fn a_batch_the_window_has_taken_leaves_its_slots_to_the_session() {
    let (mut lt, frame_tx, _port_rx, session) = connected_at(Modulus::Mod8, true);
    let (_reader, writer) = session.split();
    let write = || Bytes::from(vec![b'a'; 100]);
    let accepted =
        || (0..20).take_while(|_| writer.try_send(Pid::NoLayer3, write()).is_ok()).count();
    let now = Instant::now();
    frame_tx.send(&peer_says(SupervisoryKind::Rnr, 0)).unwrap();
    stepped(&mut lt, now);
    assert_eq!(accepted(), 8);
    stepped(&mut lt, now);
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 0)).unwrap();
    stepped(&mut lt, now);
    assert_eq!(accepted(), 8);
}

#[test]
fn a_link_compresses_what_is_written_once_an_xid_on_it_agrees_to_and_not_where_data_has_crossed() {
    let written = Bytes::from(vec![b'a'; 200]);
    let plain = vec![(Pid::NoLayer3, written.clone())];
    for data_first in [false, true] {
        let mut offering = params_compressing(false);
        offering.params = offering.params.offering_compression(true);
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(offering);
        let (attachment, mut session) = session::attach();
        lt.attach(attachment, None);
        let sabme = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabme, Poll::Poll);
        deliver(&mut lt, &frame_tx, &sabme);
        port_rx.try_recv().expect("UA");
        let effective = session::Effective { modulus: Modulus::Mod128, ..v20() };
        assert_eq!(session.try_recv(), Some(up_with(effective)));
        if data_first {
            session.send(Pid::NoLayer3, written.clone()).unwrap();
            lt.process_requests();
            assert_eq!(i_frames(&port_rx, Modulus::Mod128), plain);
        }

        deliver(&mut lt, &frame_tx, &xid_offering(&v22_xid(true)));
        port_rx.try_recv().expect("the XID answered");
        session.send(Pid::NoLayer3, written.clone()).unwrap();
        lt.process_requests();
        let sent = i_frames(&port_rx, Modulus::Mod128);
        let compressed = protocol::ax25::compress::CompressSession::new()
            .compress_outbound(Pid::NoLayer3, &[&written], 256, 4)
            .expect("200 of one byte compress")
            .frames;
        assert_eq!(compressed.len(), 1);
        assert_eq!(sent, if data_first { plain.clone() } else { compressed });
    }
}

#[test]
fn compressed_frames_off_the_wire_reach_the_session_decompressed() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_at(Modulus::Mod128, true);
    let data = Bytes::from(vec![b'b'; 300]);
    let pieces = protocol::ax25::compress::CompressSession::new()
        .compress_outbound(Pid::NoLayer3, &[&data], 256, 4)
        .expect("300 of one byte compress")
        .frames;
    for frame in peer_i_frames(&pieces, 0, Modulus::Mod128) {
        deliver(&mut lt, &frame_tx, &frame);
    }
    assert_eq!(session.try_recv(), Some(Received::Data { pid: Pid::NoLayer3, data }));
    assert_eq!(session.try_recv(), None);
}

/// `len` bytes of the decimal numbers from 0, one to a line.
fn counted_lines(len: usize) -> Bytes {
    (0..).flat_map(|n: u32| format!("{n}\r").into_bytes()).take(len).collect()
}

/// `data` as a peer sends one compressed batch: its PID and `data`
/// deflated, in I-fields of 256 with PID 0xF2 on all but the last.
fn compressed_batch(data: &[u8]) -> Vec<(Pid, Bytes)> {
    compressed_batch_under(Pid::NoLayer3, data)
}

fn compressed_batch_under(pid: Pid, data: &[u8]) -> Vec<(Pid, Bytes)> {
    compressed_batch_in(256, pid, data)
}

fn compressed_batch_in(size: usize, pid: Pid, data: &[u8]) -> Vec<(Pid, Bytes)> {
    let mut plaintext = vec![u8::from(pid)];
    plaintext.extend_from_slice(data);
    let deflated = protocol::ax25::compress::compress(&plaintext).expect("counted lines compress");
    let last = deflated.len().div_ceil(size) - 1;
    deflated
        .chunks(size)
        .enumerate()
        .map(|(n, piece)| {
            let pid = if n == last { Pid::CompressedFinal } else { Pid::CompressedMore };
            (pid, Bytes::copy_from_slice(piece))
        })
        .collect()
}

/// A peer on a v2.2 link, sending I-frames numbered on from the last.
struct Peer {
    lt: LinkThread,
    frame_tx: FrameTx,
    port_rx: crossbeam_channel::Receiver<crate::port::Leaving>,
    session: session::Session,
    ns: usize,
}

impl Peer {
    fn connected(compression: bool) -> Self {
        let (lt, frame_tx, port_rx, session) = connected_at(Modulus::Mod128, compression);
        Self { lt, frame_tx, port_rx, session, ns: 0 }
    }

    /// What the session reads after the peer sends `pieces`.
    fn sends(&mut self, pieces: &[(Pid, Bytes)]) -> Vec<Received> {
        for frame in peer_i_frames(pieces, self.ns, Modulus::Mod128) {
            self.frame_tx.send(&frame).unwrap();
            assert!(self.lt.process_one());
        }
        self.ns += pieces.len();
        std::iter::from_fn(|| self.session.try_recv()).collect()
    }
}

/// What the session reads after the peer sends `data` as one
/// compressed batch of `frames` I-frames.
fn read_after_batch(data: &Bytes, frames: usize) -> Vec<Received> {
    let pieces = compressed_batch(data);
    assert_eq!(pieces.len(), frames);
    Peer::connected(true).sends(&pieces)
}

#[test]
fn a_batch_over_several_frames_inflating_past_4096_reaches_the_session() {
    let data = counted_lines(20_000);
    assert_eq!(read_after_batch(&data, 37), vec![Received::Data { pid: Pid::NoLayer3, data }]);
}

#[test]
fn a_batch_inflating_to_the_decompression_bound_reaches_the_session() {
    let data = counted_lines(65_535);
    assert_eq!(read_after_batch(&data, 115), vec![Received::Data { pid: Pid::NoLayer3, data }]);
}

#[test]
fn a_batch_inflating_past_the_decompression_bound_is_lost_and_the_link_stays_up() {
    let mut peer = Peer::connected(true);
    let pieces = compressed_batch(&counted_lines(65_536));
    assert_eq!(pieces.len(), 115);
    assert_eq!(peer.sends(&pieces), vec![Received::Lost(session::Loss::BoundExceeded)]);
    assert_eq!(controls(&peer.port_rx), vec![]);
    assert!(matches!(peer.lt.link, Link::Connected(_)));

    let data = counted_lines(20_000);
    assert_eq!(
        peer.sends(&compressed_batch(&data)),
        vec![Received::Data { pid: Pid::NoLayer3, data }]
    );
}

#[test]
fn a_frame_outside_a_batch_is_read_after_the_lost_batch() {
    let mut peer = Peer::connected(true);
    let pieces = [
        (Pid::CompressedMore, Bytes::from_static(b"frag")),
        (Pid::NoLayer3, Bytes::from_static(b"text")),
    ];
    assert_eq!(
        peer.sends(&pieces),
        vec![
            Received::Lost(session::Loss::Interleaved),
            Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"text") },
        ]
    );
    assert!(matches!(peer.lt.link, Link::Connected(_)));
}

#[test]
fn a_batch_or_a_unit_cut_off_by_a_reset_or_a_close_is_lost_before_it() {
    let sabme = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabme, Poll::Poll);
    let batch = || (Pid::CompressedMore, Bytes::from_static(b"frag"));
    let first_of_three = || (Pid::SegmentationFragment, Bytes::from_static(&[0x82, 0xF0, b'a']));
    for (cut, loss) in
        [(batch(), session::Loss::Interleaved), (first_of_three(), session::Loss::Reassembly)]
    {
        let mut peer = Peer::connected(true);
        assert_eq!(peer.sends(std::slice::from_ref(&cut)), vec![]);
        deliver(&mut peer.lt, &peer.frame_tx, &sabme);
        let told: Vec<_> = std::iter::from_fn(|| peer.session.try_recv()).collect();
        assert_eq!(told, vec![Received::Lost(loss), Received::Reset(Reset::Remote)]);

        let mut peer = Peer::connected(true);
        assert_eq!(peer.sends(&[cut]), vec![]);
        deliver(&mut peer.lt, &peer.frame_tx, &disc_frame());
        let told: Vec<_> = std::iter::from_fn(|| peer.session.try_recv()).collect();
        assert_eq!(told, vec![Received::Lost(loss), Received::Closed(Closed::Normal)]);
    }
}

#[test]
fn a_link_reaped_for_idleness_says_so() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let kill = test_link_params().kill_timeout.expect("the test links reap");
    lt.reap_if_idle_at(Instant::now() + kill + Duration::from_secs(1));
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Idle)));
}

const KILL_TIMEOUT: Duration = Duration::from_secs(600);

fn link_rose_and_text_use() -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    session::Session,
    session::Session,
) {
    let (mut lt, frame_tx, port_rx, mut text) = connected_with_session();
    assert_eq!(text.try_recv(), Some(up()));
    let (attachment, mut rose) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Rose, attachment));
    assert_eq!(rose.try_recv(), Some(up()));
    (lt, frame_tx, port_rx, text, rose)
}

#[test]
fn a_link_a_network_layer_uses_is_not_reaped_however_quiet_it_is() {
    let (mut lt, _frame_tx, port_rx, text, mut rose) = link_rose_and_text_use();
    drop(text);
    stepped(&mut lt, Instant::now());

    lt.reap_if_idle_at(Instant::now() + KILL_TIMEOUT * 12);
    assert_eq!(controls(&port_rx), vec![]);
    assert!(matches!(lt.link, Link::Connected(_)));
    assert_eq!(rose.try_recv(), None);
    assert_eq!(lt.deadline(), lt.timing.timers.at(TimerId::T3));
}

#[test]
fn a_quiet_link_its_network_layer_has_finished_with_is_reaped() {
    let (mut lt, frame_tx, port_rx, mut text, mut rose) = link_rose_and_text_use();
    let up_at = lt.timing.last_data.expect("the link came up");
    rose.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(rest(&mut rose), vec![Received::Closed(Closed::Local)]);

    lt.reap_if_idle_at(up_at + KILL_TIMEOUT - Duration::from_secs(1));
    assert_eq!(controls(&port_rx), vec![]);
    lt.reap_if_idle_at(up_at + KILL_TIMEOUT);
    assert_eq!(controls(&port_rx), vec![disc()]);
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(text.try_recv(), Some(Received::Closed(Closed::Idle)));
}

#[test]
fn a_quiet_link_accepted_for_layer3_is_reaped_unless_layer3_has_begun_to_use_it() {
    let (mut lt, _frame_tx, port_rx, _netrom_rx) = layer3_link();
    let up_at = lt.timing.last_data.expect("the link came up");
    lt.reap_if_idle_at(up_at + KILL_TIMEOUT - Duration::from_secs(1));
    assert_eq!(controls(&port_rx), vec![]);
    lt.reap_if_idle_at(up_at + KILL_TIMEOUT);
    assert_eq!(controls(&port_rx), vec![disc()]);

    let (mut lt, frame_tx, port_rx, netrom_rx) = layer3_link();
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    let _router = next_tapped(&netrom_rx).session.expect("the router's end");
    lt.reap_if_idle_at(Instant::now() + KILL_TIMEOUT);
    assert_eq!(controls(&port_rx), vec![]);
}

#[test]
fn a_quiet_text_session_on_a_link_a_network_layer_uses_ends_as_idle_and_the_link_stays_up() {
    let (mut lt, _frame_tx, port_rx, mut text, mut rose) = link_rose_and_text_use();
    let up_at = lt.timing.last_data.expect("the link came up");
    lt.reap_if_idle_at(up_at + KILL_TIMEOUT - Duration::from_secs(1));
    assert_eq!(text.try_recv(), None);

    lt.reap_if_idle_at(up_at + KILL_TIMEOUT);
    assert_eq!(text.try_recv(), Some(Received::Closed(Closed::Idle)));
    assert_eq!(rose.try_recv(), None);
    assert_eq!(controls(&port_rx), vec![]);
    assert!(matches!(lt.link, Link::Connected(_)));
    assert_eq!(lt.deadline(), lt.timing.timers.at(TimerId::T3));
}

#[test]
fn a_session_attached_to_a_link_long_quiet_is_told_it_is_up_and_has_the_whole_idle_time() {
    let (mut lt, _frame_tx, port_rx, text, _rose) = link_rose_and_text_use();
    drop(text);
    stepped(&mut lt, Instant::now());
    let attached_at = Instant::now() + KILL_TIMEOUT * 12;
    lt.reap_if_idle_at(attached_at);

    let (attachment, mut later) = session::attach();
    lt.attach(attachment, None);
    assert_eq!(later.try_recv(), Some(up()));
    lt.reap_if_idle_at(attached_at + KILL_TIMEOUT - Duration::from_secs(1));
    assert_eq!(later.try_recv(), None);
    lt.reap_if_idle_at(attached_at + KILL_TIMEOUT);
    assert_eq!(later.try_recv(), Some(Received::Closed(Closed::Idle)));
    assert_eq!(controls(&port_rx), vec![]);
}

#[test]
fn a_session_text_rings_for_on_a_link_long_quiet_has_the_whole_idle_time() {
    let (mut lt, frame_tx, _port_rx, netrom_rx) = layer3_link();
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    let _router = next_tapped(&netrom_rx).session.expect("the router's end");
    let calls = listening_at_nj7p(&lt);
    let rang_at = Instant::now() + KILL_TIMEOUT * 12;
    hear_at(&mut lt, &frame_tx, &i_frame(1, b"hello"), rang_at);
    let mut session = riding(&calls);
    let hello = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"hello") };
    assert_eq!(rest(&mut session), vec![up(), hello]);

    lt.reap_if_idle_at(rang_at + KILL_TIMEOUT - Duration::from_secs(1));
    assert_eq!(session.try_recv(), None);
    lt.reap_if_idle_at(rang_at + KILL_TIMEOUT);
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Idle)));
}

#[test]
fn a_quiet_pid_circuit_on_a_link_a_network_layer_uses_ends_as_idle_and_the_link_stays_up() {
    let (mut lt, _frame_tx, port_rx, mut circuit) = link_with_a_pid_circuit();
    let (attachment, mut rose) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Rose, attachment));
    assert_eq!(rose.try_recv(), Some(up()));

    let quiet = Instant::now() + KILL_TIMEOUT;
    lt.reap_if_idle_at(quiet);
    assert_eq!(circuit.try_recv(), Some(Received::Closed(Closed::Idle)));
    assert_eq!(rose.try_recv(), None);
    assert_eq!(controls(&port_rx), vec![]);
    assert!(matches!(lt.link, Link::Connected(_)));

    let (attachment, mut later) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), attachment, None));
    lt.reap_if_idle_at(quiet + KILL_TIMEOUT - Duration::from_secs(1));
    assert_eq!(rest(&mut later), vec![up()]);
    lt.reap_if_idle_at(quiet + KILL_TIMEOUT);
    assert_eq!(rest(&mut later), vec![Received::Closed(Closed::Idle)]);
}

#[test]
fn what_an_idle_pid_circuit_had_queued_is_dropped_and_the_next_under_its_pid_starts_with_nothing() {
    let (mut lt, frame_tx, port_rx, mut circuit) = link_with_a_pid_circuit();
    let (attachment, _rose) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Rose, attachment));
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    circuit.send(Pid::from(ip()), Bytes::from_static(b"old")).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(circuit.figures().sending.unsent, 1);

    lt.reap_if_idle_at(Instant::now() + KILL_TIMEOUT);
    assert_eq!(rest(&mut circuit), vec![Received::Closed(Closed::Idle)]);

    let (attachment, later) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), attachment, None));
    later.send(Pid::from(ip()), Bytes::from_static(b"new")).unwrap();
    stepped(&mut lt, Instant::now());
    let figures = later.figures();
    assert_eq!((figures.taken, figures.sending.unsent), (1, 1));

    let _ = controls(&port_rx);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    assert_eq!(i_frames_of(&port_rx), [(ip().into(), Bytes::from_static(b"new"))]);
}

#[test]
fn a_link_started_over_after_a_frmr_says_so() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    session.send(Pid::NoLayer3, Bytes::from_static(b"taken")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"taken");
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    let frmr = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Frmr, Final::Final);
    deliver(&mut lt, &frame_tx, &frmr);
    let attempt = Received::Progress(session::Progress::Attempt { number: 1, of: 10 });
    assert_eq!(session.try_recv(), Some(attempt));
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(session.try_recv(), Some(Received::Reset(Reset::FrameReject)));
}

fn reset_request() -> session::Request {
    let cause = urf::rose::codec::packet::ResetCause::DteOriginated;
    session::Request::reset(cause, 0)
}

#[test]
fn a_session_that_asks_for_a_reset_starts_the_link_over_and_is_told_of_none() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    session.send(Pid::NoLayer3, Bytes::from_static(b"taken")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"taken");
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 1));
    session.send(Pid::NoLayer3, Bytes::from_static(b"before")).unwrap();
    session.try_ask(reset_request()).unwrap();
    session.send(Pid::NoLayer3, Bytes::from_static(b"after")).unwrap();
    lt.process_requests();
    assert_eq!(controls(&port_rx), [], "the reset waits behind what was written before it");

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(i_frame_info(&port_rx), b"before");
    lt.process_requests();
    let sabm =
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) };
    assert_eq!(controls(&port_rx), [sabm]);

    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(i_frame_info(&port_rx), b"after");
    let attempt = Received::Progress(session::Progress::Attempt { number: 1, of: 10 });
    assert_eq!(rest(&mut session), [attempt]);
    assert_eq!(session.figures().resets, 1);

    deliver(&mut lt, &frame_tx, &i_frame(0, b"theirs"));
    deliver(&mut lt, &frame_tx, &sabm_frame());
    let data = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"theirs") };
    assert_eq!(rest(&mut session), [data, Received::Reset(Reset::Remote)]);
}

fn connected_to_a_peer_that_has_taken_text()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    session.send(Pid::NoLayer3, Bytes::from_static(b"taken")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"taken");
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    (lt, frame_tx, port_rx, session)
}

fn asks_for_a_reset(lt: &mut LinkThread) -> Result<(), ResetRefused> {
    let cause = urf::rose::codec::packet::ResetCause::DteOriginated;
    let (resetting, mut answer) = session::Resetting::new(cause, 0);
    lt.handle_request(session::Request::Reset(resetting), Writer::Text);
    answer.try_recv().expect("answered at once")
}

#[test]
fn a_reset_asked_for_while_the_link_starts_over_is_part_of_it_and_the_session_is_told_of_none() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_to_a_peer_that_has_taken_text();
    let frmr = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Frmr, Final::Final);
    deliver(&mut lt, &frame_tx, &frmr);
    let sabm =
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) };
    assert_eq!(controls(&port_rx), [sabm]);

    assert_eq!(asks_for_a_reset(&mut lt), Ok(()));
    assert_eq!(controls(&port_rx), []);
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    let attempt = Received::Progress(session::Progress::Attempt { number: 1, of: 10 });
    assert_eq!(rest(&mut session), [attempt]);
    assert_eq!(session.figures().resets, 1);
}

#[test]
fn a_reset_of_a_link_whose_peer_has_taken_nothing_calls_it_again_and_leaves_the_session_up() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    assert_eq!(asks_for_a_reset(&mut lt), Ok(()));
    assert_eq!(controls(&port_rx), [disc()]);
    session.send(Pid::NoLayer3, Bytes::from_static(b"after")).unwrap();
    lt.process_requests();
    assert_eq!(rest(&mut session), []);

    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    let sabm =
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) };
    assert_eq!(controls(&port_rx), [sabm]);
    let attempt = Received::Progress(session::Progress::Attempt { number: 1, of: 10 });
    assert_eq!(rest(&mut session), [attempt]);

    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(i_frame_info(&port_rx), b"after");
    assert_eq!(rest(&mut session), []);
    assert_eq!(session.figures().resets, 1);
}

#[test]
fn a_reset_is_answered_when_the_link_is_up_and_refused_before_that_and_once_it_is_being_ended() {
    let (mut lt, frame_tx, _port_rx, _session) = test_link_thread_with_session();
    assert_eq!(asks_for_a_reset(&mut lt), Err(ResetRefused::NotReady));
    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert_eq!(asks_for_a_reset(&mut lt), Ok(()));

    let (mut lt, _frame_tx, _port_rx, _session) = connected_with_session();
    assert!(lt.step(Woke::Control(Ok(switch::Control::Disconnect)), Instant::now()));
    assert_eq!(asks_for_a_reset(&mut lt), Err(ResetRefused::NotReady));
}

#[test]
fn a_session_that_joins_while_the_link_starts_over_for_the_last_one_is_told_of_the_next_reset() {
    let (mut lt, frame_tx, _port_rx, _session) = connected_to_a_peer_that_has_taken_text();
    assert_eq!(asks_for_a_reset(&mut lt), Ok(()));
    let (attachment, mut later) = session::attach();
    lt.attach(attachment, None);
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(rest(&mut later), [up()]);
    deliver(&mut lt, &frame_tx, &i_frame(0, b"theirs"));
    deliver(&mut lt, &frame_tx, &sabm_frame());
    let data = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"theirs") };
    assert_eq!(rest(&mut later), [data, Received::Reset(Reset::Remote)]);
}

#[test]
fn a_unit_half_put_together_when_the_session_asks_for_a_reset_goes_with_the_reset() {
    let mut peer = Peer::connected(true);
    let _ = peer.sends(&[(Pid::CompressedMore, Bytes::from_static(b"frag"))]);
    assert!(peer.lt.compression.is_accumulating());
    peer.lt.handle_request(reset_request(), Writer::Text);
    assert!(!peer.lt.compression.is_accumulating());
}

#[test]
fn what_netrom_wrote_goes_again_on_a_link_its_session_asks_to_reset() {
    let mut link = Layer3::beside_text();
    link.writes(Owner::Netrom, &Bytes::from_static(b"one"));
    assert_eq!(link.sent().len(), 1);
    deliver(&mut link.lt, &link.frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    link.writes(Owner::Netrom, &Bytes::from_static(b"two"));
    let two = link.sent();
    link.lt.handle_request(reset_request(), Writer::Text);
    link.hears_response(Unnumbered::Ua);
    assert_eq!(link.sent(), two);
}

/// TLA+ Trace 4: Disconnect clears compress session state.
///
/// The session state must be cleared — no stale data.
#[test]
fn tla_trace4_disconnect_clears_compress_session() {
    let mut peer = Peer::connected(true);
    let _ = peer.sends(&[(Pid::CompressedMore, Bytes::from_static(b"frag"))]);
    assert!(peer.lt.compression.is_accumulating());
    deliver(&mut peer.lt, &peer.frame_tx, &disc_frame());
    assert!(!peer.lt.compression.is_accumulating());
}

fn xid_offering(parameters: &[u8]) -> Frame {
    let mut xid =
        Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Xid, Poll::Poll).encode().to_vec();
    xid.extend_from_slice(&[0x82, 0x80, 0x00, u8::try_from(parameters.len()).unwrap()]);
    xid.extend_from_slice(parameters);
    Frame::parse(&xid).expect("an XID")
}

const AT_MODULO_8: [u8; 9] = [0x03, 0x03, 0x82, 0xA4, 0x02, 0x06, 0x02, 0x08, 0x00];

fn held_across_a_reset(
    configured: protocol::ax25::state::Configured,
    xid: &[u8],
    first: session::Effective,
    writes: &[Bytes],
) -> (LinkThread, Vec<(Pid, Bytes)>) {
    let mut params = test_link_params();
    params.params = NegotiatedParams::from(configured);
    params.paclen = configured.max_info_len.into();
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let (attachment, mut session) = session::attach();
    lt.attach(attachment, None);
    deliver(&mut lt, &frame_tx, &xid_offering(xid));
    deliver(&mut lt, &frame_tx, &sabm_frame());
    let _ = controls(&port_rx);
    assert_eq!(session.try_recv(), Some(up_with(first)));

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    for write in writes {
        session.send(Pid::NoLayer3, write.clone()).unwrap();
    }
    lt.process_requests();
    assert_eq!(lt.queued.held.as_ref().map(|held| held.batch.writes()), Some(writes.len()));
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), vec![]);

    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
    let sent = i_frames(&port_rx, Modulus::Mod8);
    (lt, sent)
}

fn read_by_the_far_end(pieces: &[(Pid, Bytes)]) -> Bytes {
    pieces
        .iter()
        .inspect(|(pid, _)| assert_eq!(*pid, Pid::NoLayer3))
        .flat_map(|(_, data)| data.iter().copied())
        .collect()
}

#[test]
fn a_write_held_across_a_reset_goes_out_uncompressed_on_a_new_link_that_agreed_no_compression() {
    let data = Bytes::from(vec![b'a'; 300]);
    let (lt, sent) = held_across_a_reset(
        protocol::ax25::state::Configured { compression: true, ..Default::default() },
        &[0x03, 0x03, 0x82, 0xA4, 0x02, 0x10, 0x00],
        session::Effective { compression: true, segments: true, ..v20() },
        std::slice::from_ref(&data),
    );
    assert!(!lt.ctx.compression());
    assert_eq!(sent, vec![(Pid::NoLayer3, data.slice(..256)), (Pid::NoLayer3, data.slice(256..)),]);
    assert_eq!(read_by_the_far_end(&sent), data);
}

#[test]
fn a_write_held_across_a_reset_is_cut_at_the_new_links_n1() {
    let data = counted_lines(600);
    let (lt, sent) = held_across_a_reset(
        protocol::ax25::state::Configured {
            max_info_len: std::num::NonZeroU16::new(512).unwrap(),
            ..Default::default()
        },
        &AT_MODULO_8,
        session::Effective { segments: true, ..v20() },
        std::slice::from_ref(&data),
    );
    assert_eq!(lt.ctx.max_info_len().get(), 512);
    assert_eq!(sent, vec![(Pid::NoLayer3, data.slice(..512)), (Pid::NoLayer3, data.slice(512..)),]);
    assert_eq!(read_by_the_far_end(&sent), data);
}

#[test]
fn the_rest_of_a_write_the_old_link_took_the_start_of_is_gone_with_it() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    let data = counted_lines(6 * 256);
    session.send(Pid::NoLayer3, data.clone()).unwrap();
    lt.process_requests();
    assert_eq!(
        i_frames(&port_rx, Modulus::Mod8),
        (0..WINDOW)
            .map(|n| (Pid::NoLayer3, data.slice(n * 256..(n + 1) * 256)))
            .collect::<Vec<_>>()
    );

    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), vec![]);
    assert_eq!(lt.held_for_transmit(), 0);

    session.send(Pid::NoLayer3, Bytes::from_static(b"after")).unwrap();
    lt.process_requests();
    assert_eq!(
        i_frames(&port_rx, Modulus::Mod8),
        vec![(Pid::NoLayer3, Bytes::from_static(b"after"))]
    );
}
#[test]
fn a_netrom_write_on_a_compressing_link_goes_out_uncompressed_under_its_pid() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod8, true);
    let data = Bytes::from(vec![b'a'; 200]);
    session.send(Pid::NetRom, data.clone()).unwrap();
    lt.process_requests();
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), vec![(Pid::NetRom, data)]);
}

#[test]
fn a_compressed_batch_carrying_netrom_reaches_the_netrom_tap() {
    let mut peer = Peer::connected(true);
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    peer.lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    let data = counted_lines(600);
    assert_eq!(peer.sends(&compressed_batch_under(Pid::NetRom, &data)), vec![]);
    assert_eq!(next_tapped(&netrom_rx).data, data);
}

/// 257 bytes of `byte` as the peer's two segments at 256.
fn segments_of(byte: u8) -> (Bytes, Vec<(Pid, Bytes)>) {
    let data = Bytes::from(vec![byte; 257]);
    let pieces = protocol::ax25::segment::SegmentSession::new()
        .segment_outbound(Pid::NoLayer3, &data, 256)
        .unwrap();
    assert_eq!(pieces.len(), 2);
    (data, pieces)
}

#[test]
fn a_continuation_without_its_first_segment_is_lost_and_the_link_stays_up() {
    let mut peer = Peer::connected(false);
    let (data, pieces) = segments_of(b'z');
    assert_eq!(peer.sends(&pieces[1..]), vec![Received::Lost(session::Loss::Reassembly)]);
    assert_eq!(controls(&peer.port_rx), vec![]);
    assert!(matches!(peer.lt.link, Link::Connected(_)));

    assert_eq!(peer.sends(&pieces), vec![Received::Data { pid: Pid::NoLayer3, data }]);
}

#[test]
fn a_first_segment_while_reassembling_is_read_after_the_lost_unit() {
    let mut peer = Peer::connected(false);
    let (_, cut_off) = segments_of(b'y');
    let (data, pieces) = segments_of(b'x');
    assert_eq!(peer.sends(&cut_off[..1]), vec![]);
    assert_eq!(
        peer.sends(&pieces),
        vec![
            Received::Lost(session::Loss::Reassembly),
            Received::Data { pid: Pid::NoLayer3, data },
        ]
    );
    assert!(matches!(peer.lt.link, Link::Connected(_)));
}

fn peer_of_a_rose_user(carries: Carries) -> Peer {
    let mut peer = Peer::connected(false);
    let user = peer.lt.users.remove(&Writer::Text).expect("the text circuit");
    let end = user.end.carrying(carries);
    peer.lt.users.insert(Writer::Text, User { end, ..user });

    peer.session.send(Pid::NoLayer3, Bytes::from_static(b"taken")).unwrap();
    peer.lt.process_requests();
    let taken =
        Frame::response_s(id("NJ7P"), id("N7LEM"), SupervisoryKind::Rr, one(), Final::NotFinal);
    deliver(&mut peer.lt, &peer.frame_tx, &taken);
    while peer.port_rx.try_recv().is_ok() {}
    peer
}

fn one() -> Seq {
    Seq::new(1, Modulus::Mod128).unwrap()
}

fn held_in_the_window(peer: &mut Peer, pieces: &[(Pid, Bytes)]) {
    for frame in peer_i_frames_taking(one(), pieces, peer.ns, Modulus::Mod128) {
        peer.lt.handle_frame(Addressed::parse(&frame.encode()).unwrap());
    }
    peer.ns += pieces.len();
}

fn cut_off_by_text() -> [(Pid, Bytes); 3] {
    let (_, cut_off) = segments_of(b'y');
    let text = |data| (Pid::NoLayer3, Bytes::from_static(data));
    [cut_off[0].clone(), text(b"after"), text(b"more")]
}

fn told_but_progress(session: &mut session::Session) -> Vec<Received> {
    let mut told = rest(session);
    told.retain(|received| !matches!(received, Received::Progress(_)));
    told
}

fn sabme() -> ControlField {
    ControlField::U { kind: UnnumberedKind::Sabme, poll_final: PollFinal::Poll(Poll::Poll) }
}

#[test]
fn a_rose_users_link_that_loses_a_unit_starts_over_and_says_so_once() {
    let mut peer = peer_of_a_rose_user(Carries::RoseUser { link_resets: true });
    held_in_the_window(&mut peer, &cut_off_by_text());
    peer.lt.drain_to_session();
    assert_eq!(controls(&peer.port_rx), vec![sabme()]);
    assert_eq!(told_but_progress(&mut peer.session), vec![], "nothing from after the gap");

    answers(&mut peer.lt, &peer.frame_tx, Unnumbered::Ua);
    let reset = vec![Received::Reset(Reset::FrameReject)];
    assert_eq!(told_but_progress(&mut peer.session), reset);
    assert_eq!(controls(&peer.port_rx), vec![]);

    peer.ns = 0;
    let (pid, data) = (Pid::NoLayer3, Bytes::from_static(b"again"));
    assert_eq!(peer.sends(&[(pid, data.clone())]), vec![Received::Data { pid, data }]);
}

#[test]
fn a_unit_a_rose_user_lost_on_a_link_that_ends_is_told_before_the_end() {
    let mut peer = peer_of_a_rose_user(Carries::RoseUser { link_resets: true });
    held_in_the_window(&mut peer, &cut_off_by_text());
    deliver(&mut peer.lt, &peer.frame_tx, &disc_frame());
    let text = |data| Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(data) };
    let told = [
        Received::Lost(session::Loss::Reassembly),
        text(b"after"),
        text(b"more"),
        Received::Closed(Closed::Normal),
    ];
    assert_eq!(rest(&mut peer.session), told);
}

#[test]
fn a_rose_users_link_is_left_alone_at_a_loss_with_user_link_resets_off() {
    let mut peer = peer_of_a_rose_user(Carries::RoseUser { link_resets: false });
    held_in_the_window(&mut peer, &cut_off_by_text()[..2]);
    peer.lt.drain_to_session();
    assert_eq!(controls(&peer.port_rx), vec![]);
    let after = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"after") };
    let told = vec![Received::Lost(session::Loss::Reassembly), after];
    assert_eq!(rest(&mut peer.session), told);
}

#[test]
fn a_rose_users_link_that_is_being_let_go_does_not_start_over_at_a_loss() {
    let mut peer = peer_of_a_rose_user(Carries::RoseUser { link_resets: true });
    peer.session.send(Pid::NoLayer3, Bytes::from_static(b"goodbye")).unwrap();
    peer.session.disconnect().unwrap();
    peer.lt.process_requests();
    while peer.port_rx.try_recv().is_ok() {}
    held_in_the_window(&mut peer, &cut_off_by_text()[..2]);
    peer.lt.drain_to_session();
    assert_eq!(controls(&peer.port_rx), vec![]);
    let after = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"after") };
    let told = vec![Received::Lost(session::Loss::Reassembly), after];
    assert_eq!(rest(&mut peer.session), told);
}

fn first_of_two_under(pid: Pid) -> (Pid, Bytes) {
    (Pid::SegmentationFragment, Bytes::copy_from_slice(&[0x81, pid.into(), b'a']))
}

fn joined_under_a_pid(peer: &mut Peer) -> session::Session {
    let (attachment, mut circuit) = session::attach();
    peer.lt.serve(switch::Served::Circuit(ip(), attachment, None));
    assert!(matches!(rest(&mut circuit)[..], [Received::Connected(_)]));
    circuit
}

#[test]
fn a_unit_cut_off_is_lost_to_the_circuit_under_its_pid_and_not_to_the_text_circuit() {
    let mut peer = Peer::connected(false);
    let mut circuit = joined_under_a_pid(&mut peer);
    let after = (Pid::NoLayer3, Bytes::from_static(b"after"));
    let read = peer.sends(&[first_of_two_under(ip().into()), after.clone()]);
    assert_eq!(read, vec![Received::Data { pid: after.0, data: after.1 }]);
    assert_eq!(rest(&mut circuit), vec![Received::Lost(session::Loss::Reassembly)]);
}

#[test]
fn a_unit_under_a_pid_cut_off_by_the_end_of_the_link_is_lost_to_its_circuit_alone() {
    let mut peer = Peer::connected(false);
    let mut circuit = joined_under_a_pid(&mut peer);
    assert_eq!(peer.sends(&[first_of_two_under(ip().into())]), vec![]);
    deliver(&mut peer.lt, &peer.frame_tx, &disc_frame());
    let closed = Received::Closed(Closed::Normal);
    assert_eq!(rest(&mut peer.session), vec![closed.clone()]);
    let lost = Received::Lost(session::Loss::Reassembly);
    assert_eq!(rest(&mut circuit), vec![lost, closed]);
}

#[test]
fn a_circuit_that_leaves_part_way_through_a_unit_under_its_pid_is_told_it_is_lost() {
    let mut peer = Peer::connected(false);
    let mut circuit = joined_under_a_pid(&mut peer);
    assert_eq!(peer.sends(&[first_of_two_under(ip().into())]), vec![]);
    circuit.disconnect().unwrap();
    stepped(&mut peer.lt, Instant::now());
    let told = [Received::Lost(session::Loss::Reassembly), Received::Closed(Closed::Local)];
    assert_eq!(rest(&mut circuit), told);

    let last = (Pid::SegmentationFragment, Bytes::from_static(&[0x00, b'b']));
    assert_eq!(peer.sends(&[last]), vec![], "the text circuit lost nothing");
}

#[test]
fn a_reset_the_text_circuit_asks_for_tells_a_circuit_under_a_pid_of_the_unit_it_cuts_off() {
    let mut peer = Peer::connected(false);
    let mut circuit = joined_under_a_pid(&mut peer);
    assert_eq!(peer.sends(&[first_of_two_under(ip().into())]), vec![]);
    peer.lt.handle_request(reset_request(), Writer::Text);
    peer.lt.drain_to_session();
    assert_eq!(rest(&mut circuit), vec![Received::Lost(session::Loss::Reassembly)]);
    assert_eq!(told_but_progress(&mut peer.session), vec![]);
}

#[test]
fn a_text_circuit_that_asks_for_a_reset_is_not_told_of_its_own_unit_the_reset_cuts_off() {
    let mut peer = Peer::connected(false);
    assert_eq!(peer.sends(&[first_of_two_under(Pid::NoLayer3)]), vec![]);
    peer.lt.handle_request(reset_request(), Writer::Text);
    peer.lt.drain_to_session();
    assert_eq!(told_but_progress(&mut peer.session), vec![]);
}

#[test]
fn a_rose_users_link_does_not_start_over_for_a_unit_of_another_circuit() {
    let mut peer = peer_of_a_rose_user(Carries::RoseUser { link_resets: true });
    let mut circuit = joined_under_a_pid(&mut peer);
    let after = (Pid::NoLayer3, Bytes::from_static(b"after"));
    held_in_the_window(&mut peer, &[first_of_two_under(ip().into()), after.clone()]);
    peer.lt.drain_to_session();
    assert_eq!(controls(&peer.port_rx), vec![]);
    let read = Received::Data { pid: after.0, data: after.1 };
    assert_eq!(rest(&mut peer.session), vec![read]);
    assert_eq!(rest(&mut circuit), vec![Received::Lost(session::Loss::Reassembly)]);
}

#[test]
fn what_a_link_held_for_another_circuit_is_read_when_a_rose_users_gap_starts_it_over() {
    let text = (Pid::NoLayer3, Bytes::from_static(b"after"));
    let packet = (Pid::from(ip()), Bytes::from_static(b"ip"));
    for behind in [&[packet.clone()][..], &[text.clone(), packet.clone()], &[packet, text]] {
        let mut peer = peer_of_a_rose_user(Carries::RoseUser { link_resets: true });
        let mut circuit = joined_under_a_pid(&mut peer);
        held_in_the_window(&mut peer, &[&[first_of_two_under(Pid::NoLayer3)], behind].concat());
        peer.lt.drain_to_session();
        assert_eq!(controls(&peer.port_rx), vec![sabme()]);
        assert_eq!(told_but_progress(&mut peer.session), vec![]);
        assert_eq!(rest(&mut circuit), vec![ip_data(b"ip")]);

        answers(&mut peer.lt, &peer.frame_tx, Unnumbered::Ua);
        let reset = vec![Received::Reset(Reset::FrameReject)];
        assert_eq!(told_but_progress(&mut peer.session), reset);
        assert_eq!(rest(&mut circuit), vec![]);
    }
}

#[test]
fn an_i_frame_with_no_pid_is_dropped_and_the_unit_being_reassembled_completes() {
    let mut peer = Peer::connected(false);
    let (data, pieces) = segments_of(b'w');
    assert_eq!(peer.sends(&pieces[..1]), vec![]);
    let whole =
        peer_i_frames(&[(Pid::NoLayer3, Bytes::new())], peer.ns, Modulus::Mod128)[0].encode();
    let bare = Addressed::parse(&whole[..whole.len() - 1]).unwrap();
    peer.frame_tx.0.send(bare).unwrap();
    assert!(peer.lt.process_one());
    assert_eq!(peer.session.try_recv(), None);
    assert_eq!(controls(&peer.port_rx), vec![]);
    assert_eq!(peer.sends(&pieces[1..]), vec![Received::Data { pid: Pid::NoLayer3, data }]);
}

/// An I-frame from N7LEM with `pid` and `info` as sequence `ns`.
fn i_frame_with(ns: u8, pid: Pid, info: &[u8]) -> Frame {
    Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::zero(Modulus::Mod8),
        Poll::NoPoll,
        pid,
        Bytes::copy_from_slice(info),
    )
}

#[test]
fn a_netrom_frame_on_a_port_with_netrom_off_is_dropped_and_the_text_after_it_read() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    let address_alone = port::Answers { address: Some(id("NJ7P")), ..port::Answers::default() };
    assert!(lt.switch.answer_on(port::num(1), address_alone));

    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    deliver(&mut lt, &frame_tx, &i_frame(1, b"x"));

    assert!(netrom_rx.try_recv().is_err());
    assert_eq!(session.try_recv(), Some(data_x()));
}

#[test]
fn a_netrom_frame_reaches_its_tap_while_text_waits_for_the_session() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());

    // The session stops reading with its channel full of text.
    for n in 0..UP_CAPACITY {
        deliver(&mut lt, &frame_tx, &i_frame((n % 8) as u8, b"x"));
    }
    assert_eq!(session.try_recv(), Some(data_x()));
    assert_eq!(session.try_recv(), Some(data_x()));
    // Read two, so the channel has room for two more text frames.

    // A NET/ROM frame arrives.  It is not the session's: it goes
    // to its tap at once, and nothing about the session stops it.
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    let tapped = next_tapped(&netrom_rx);
    assert_eq!(
        (tapped.key, &tapped.data[..]),
        (LinkKey::between(port::num(1), "N7LEM", "NJ7P"), &b"nodes"[..])
    );
    assert!(
        tapped.session.is_some(),
        "the first NET/ROM frame brings the router its end of the link"
    );

    // Text follows: what the session's channel has room for goes
    // to it, the rest fills the window, and the one that fills it
    // draws RNR.  N(R) counts every frame received, the NET/ROM one
    // at sequence zero included.
    for n in 1..=(3 + WINDOW) as u8 {
        deliver(&mut lt, &frame_tx, &i_frame(n, b"x"));
    }
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(1));
    assert_eq!(controls(&port_rx), vec![rnr((4 + WINDOW as u8 - 1) % 8)]);
    assert!(netrom_rx.try_recv().is_err(), "text is not the tap's");
    for _ in 0..UP_CAPACITY {
        assert_eq!(session.try_recv(), Some(data_x()));
    }
    assert_eq!(session.try_recv(), None);
}

/// A tap with room for one frame: the first ROSE frame goes to it,
/// the next wait in the receive window rather than being lost,
/// the window filling draws RNR, and each goes as the ROSE thread
/// makes room.
#[test]
fn a_full_tap_holds_rose_frames_in_the_window_and_the_peer_is_told_rnr() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let (rose_tx, rose_rx) = crossbeam_channel::bounded(1);
    lt.runs_with_tap(Owner::Rose, rose_tx);
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");

    // One fills the tap, WINDOW fill the window, and one more is
    // refused.
    for n in 0..=(WINDOW + 1) as u8 {
        let info = format!("rose {n}");
        deliver(&mut lt, &frame_tx, &i_frame_with(n, Pid::X25Plp, info.as_bytes()));
    }
    let refused = (WINDOW + 1) as u8;
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(1));
    assert_eq!(controls(&port_rx), vec![rnr(refused)]);
    let first = next_tapped(&rose_rx);
    assert_eq!(&first.data[..], b"rose 0");
    assert!(rose_rx.try_recv().is_err(), "the rest wait in the window");

    // The ROSE thread reads; each read lets the next frame go, in
    // order, none lost.
    for n in 1..=WINDOW as u8 {
        lt.drain_to_session();
        let next = next_tapped(&rose_rx);
        assert_eq!(next.data, Bytes::from(format!("rose {n}")));
        assert!(rose_rx.try_recv().is_err());
    }
}

#[test]
fn the_pid_of_a_layer_the_port_does_not_run_is_nobodys_whatever_tap_there_is() {
    let a_clients = Writer::Client(ClientPid::try_from(0xCE).unwrap());
    for (owner, place) in [(Owner::Rose, None), (Owner::Flexnet, Some(a_clients))] {
        let (mut lt, _frame_tx, _port_rx, _session) = connected_with_session();
        let (tap, tapped) = crossbeam_channel::unbounded();
        lt.taps.0.insert(owner, tap.clone().into());
        let pid = owner.pid();
        assert_eq!(lt.taker(pid), place);
        let log = logged_at(tracing::Level::DEBUG, || {
            assert!(lt.deliver(pid, Bytes::from_static(b"plp")));
        });
        let line = format!(
            "DEBUG no consumer for this PID port=vhf remote=N7LEM local=NJ7P pid={pid:?} len=3\n"
        );
        assert_eq!(log, line);
        assert!(tapped.try_recv().is_err());

        lt.runs_with_tap(owner, tap);
        assert_eq!(lt.taker(pid), Some(Writer::Layer3(owner)));
    }
}

#[test]
fn rose_frames_on_a_port_that_runs_no_rose_do_not_hold_up_the_text_behind_them() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let (rose_tx, rose_rx) = crossbeam_channel::bounded(1);
    lt.taps.0.insert(Owner::Rose, rose_tx.into());

    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, b"one"));
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::X25Plp, b"two"));
    deliver(&mut lt, &frame_tx, &i_frame_with(2, Pid::X25Plp, b"three"));
    deliver(&mut lt, &frame_tx, &i_frame(3, b"x"));

    assert_eq!(session.try_recv(), Some(data_x()));
    assert!(rose_rx.try_recv().is_err());
}

#[test]
fn what_waits_for_the_tap_of_a_layer_the_port_has_stopped_running_does_not_hold_up_the_link() {
    let (rose_tx, _rose_rx) = crossbeam_channel::bounded(1);
    rose_tx.send(switch::FromLink::ChannelClear(port::num(1))).unwrap();
    let (mut lt, frame_tx, _router) = calling_n7lem_for_the_router(rose_tx);
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    lt.switch.neighbors_are(Owner::Rose, [n7lem()].into());
    n7lem_answers(&mut lt, &frame_tx);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    assert!(netrom_rx.try_recv().is_err(), "the word that the link is up waits for ROSE's tap");

    lt.switch.mac(port::num(1)).expect("port 1").stops_running(Owner::Rose);
    lt.drain_to_session();
    assert_eq!(&next_tapped(&netrom_rx).data[..], b"nodes");
}

#[test]
fn the_first_netrom_frame_brings_the_router_an_end_that_writes_down_the_link() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");

    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"first"));
    let first = next_tapped(&netrom_rx);
    let mut router = first.session.expect("the router's end");
    assert_eq!(router.try_recv(), Some(up()));
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::NetRom, b"second"));
    let second = next_tapped(&netrom_rx);
    assert!(second.session.is_none(), "made once per link");
    assert_eq!(&second.data[..], b"second");

    // The router writes down the link under PID 0xCF, and text is
    // still nobody's: no session was offered for it.
    router.send(Pid::NetRom, Bytes::from_static(b"reply")).unwrap();
    lt.process_requests();
    let _ = controls(&port_rx);
    let sent = i_frames_of(&port_rx);
    assert!(sent.is_empty(), "frames were read above");
    // process_requests reads the router's channel only through the
    // session's; drive the router's requests the way run() does.
    lt.handle_request(
        session::Request::Data { pid: Pid::NetRom, data: Bytes::from_static(b"reply") },
        Writer::Layer3(Owner::Netrom),
    );
    lt.offer_held(When::AsItComes);
    assert_eq!(i_frames_of(&port_rx), vec![(Pid::NetRom, Bytes::from_static(b"reply"))]);

    // The router lets go: with no session, the link comes down.
    drop(router);
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frames_of(&port_rx), vec![(Pid::NetRom, Bytes::from_static(b"reply"))]);
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![], "one reply is not acknowledged");
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 2)).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

fn i_frames_of(port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>) -> Vec<(Pid, Bytes)> {
    i_frames(port_rx, Modulus::Mod8)
}

struct Layer3 {
    lt: LinkThread,
    frame_tx: FrameTx,
    port_rx: crossbeam_channel::Receiver<crate::port::Leaving>,
    text: session::Session,
    netrom: session::Session,
    rose: session::Session,
    rose_rx: crossbeam_channel::Receiver<switch::FromLink>,
}

impl Layer3 {
    fn beside_text() -> Self {
        Self::beside_text_speaking(test_link_params())
    }

    fn beside_text_speaking(params: LinkParams) -> Self {
        let segments = params.segment_unnegotiated;
        let largest_packet = if segments { 32_639 } else { 256 };
        let up = session::Effective { segments, paclen: params.paclen.ceiling().get(), ..v20() };
        let (mut lt, frame_tx, port_rx, mut text) = connected_with_session_speaking(params);
        assert_eq!(text.try_recv(), Some(up_with(up)));
        let mut owned = |owner: Owner| {
            let (attachment, mut end) = session::attach();
            lt.serve(switch::Served::Layer3(owner, attachment));
            assert_eq!(end.try_recv(), Some(up_with(session::Effective { largest_packet, ..up })));
            end
        };
        let (netrom, rose) = (owned(Owner::Netrom), owned(Owner::Rose));
        let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
        lt.runs_with_tap(Owner::Rose, rose_tx);
        Self { lt, frame_tx, port_rx, text, netrom, rose, rose_rx }
    }

    fn writes(&mut self, owner: Owner, data: &Bytes) {
        let pid = match owner {
            Owner::Netrom => Pid::NetRom,
            Owner::Rose => Pid::X25Plp,
            Owner::Flexnet => Pid::FlexNet,
        };
        let request = session::Request::Data { pid, data: data.clone() };
        assert!(self.lt.step(Woke::Asked(Writer::Layer3(owner), Ok(request)), Instant::now()));
    }

    fn types(&mut self, data: &Bytes) {
        self.text.send(Pid::NoLayer3, data.clone()).unwrap();
        self.lt.process_requests();
    }

    fn hears(&mut self, frame: &Frame) {
        deliver(&mut self.lt, &self.frame_tx, frame);
    }

    fn hears_response(&mut self, kind: Unnumbered) {
        self.hears(&Frame::response_u(id("NJ7P"), id("N7LEM"), kind, Final::Final));
    }

    fn sent(&self) -> Vec<(Pid, Bytes)> {
        i_frames_of(&self.port_rx)
    }
}

#[test]
fn what_layer_3_wrote_and_the_peer_had_not_acknowledged_goes_again_where_calls_survive_a_reset() {
    let [taken, typed, nodes, plp] =
        [&b"taken"[..], b"typed", b"nodes", b"plp"].map(Bytes::from_static);
    let again = vec![(Pid::NetRom, nodes.clone()), (Pid::X25Plp, plp.clone())];
    let written = || {
        let mut link = Layer3::beside_text();
        rose_calls_survive_resets_by_n7lem(&link.lt);
        link.writes(Owner::Netrom, &taken);
        link.types(&typed);
        link.writes(Owner::Netrom, &nodes);
        link.writes(Owner::Rose, &plp);
        assert_eq!(link.sent().len(), 4);
        link.hears(&peer_says(SupervisoryKind::Rr, 1));
        link
    };

    let mut link = written();
    link.hears(&sabm_frame());
    assert_eq!(link.sent(), again);
    assert_eq!(link.text.try_recv(), Some(Received::Reset(Reset::Remote)));
    assert_eq!((link.netrom.try_recv(), link.rose.try_recv()), (None, None));
    link.hears(&peer_says(SupervisoryKind::Rr, 2));
    link.hears(&sabm_frame());
    assert_eq!(link.sent(), vec![], "acknowledged on the new link");

    let mut link = written();
    link.hears_response(Unnumbered::Frmr);
    assert_eq!(link.sent(), vec![]);
    link.hears_response(Unnumbered::Ua);
    assert_eq!(link.sent(), again);
    assert_eq!((link.netrom.try_recv(), link.rose.try_recv()), (None, None));
    assert!(link.rose_rx.is_empty(), "ROSE keeps its end");
}

fn rose_begins_again(rose_rx: &crossbeam_channel::Receiver<switch::FromLink>) -> StartedOver {
    match rose_rx.try_recv() {
        Ok(switch::FromLink::StartedOver(started_over)) => started_over,
        other => panic!("a link that started over, not {other:?}"),
    }
}

const RESTART_REQUEST: Bytes = Bytes::from_static(&[0x10, 0x00, 0xFB, 0x00, 0x00]);

#[test]
fn nothing_rose_wrote_on_a_link_goes_on_it_once_it_has_started_over() {
    let sabm = |link: &mut Layer3| link.hears(&sabm_frame());
    let frmr = |link: &mut Layer3| {
        link.hears_response(Unnumbered::Frmr);
        link.hears_response(Unnumbered::Ua);
    };
    for starts_over in [sabm, frmr] {
        let mut link = Layer3::beside_text();
        link.writes(Owner::Netrom, &Bytes::from_static(b"taken"));
        for write in [&b"1"[..], b"2", b"3", b"4", b"5"] {
            link.writes(Owner::Rose, &Bytes::from_static(write));
        }
        assert_eq!(link.sent().len(), WINDOW, "the last two wait for the window");
        link.hears(&peer_says(SupervisoryKind::Rnr, 1));
        link.rose.send(Pid::X25Plp, Bytes::from_static(b"unread")).unwrap();

        starts_over(&mut link);
        assert!(link.lt.is_up());
        assert_eq!(link.sent(), vec![]);
        let StartedOver { key, ended, mut session } = rose_begins_again(&link.rose_rx);
        assert_eq!(key, link.lt.key);
        assert_eq!(rest(&mut session), [up()]);
        link.rose.send(Pid::X25Plp, Bytes::from_static(b"late")).unwrap();
        session.send(Pid::X25Plp, RESTART_REQUEST).unwrap();
        stepped(&mut link.lt, Instant::now());
        assert_eq!(link.sent(), [(Pid::X25Plp, RESTART_REQUEST)]);

        assert_eq!(rest(&mut link.rose), []);
        drop(ended);
        assert!(link.rose.send(Pid::X25Plp, Bytes::from_static(b"gone")).is_err());
        assert!(link.rose_rx.is_empty(), "told once");
    }
}

#[test]
fn rose_reads_that_a_link_started_over_between_the_packets_before_and_after() {
    let mut link = Layer3::beside_text();
    link.hears(&i_frame_with(0, Pid::X25Plp, b"before"));
    link.hears(&sabm_frame());
    link.hears(&i_frame_with(0, Pid::X25Plp, b"after"));

    assert_eq!(&next_tapped(&link.rose_rx).data[..], b"before");
    let _started_over = rose_begins_again(&link.rose_rx);
    let after = next_tapped(&link.rose_rx);
    assert_eq!((&after.data[..], after.session.is_none()), (&b"after"[..], true));
    assert!(link.rose_rx.is_empty());
}

#[test]
fn what_rose_wrote_before_it_let_a_link_go_does_not_go_on_it_once_it_has_started_over() {
    let mut link = Layer3::beside_text();
    link.writes(Owner::Rose, &Bytes::from_static(b"plp"));
    assert_eq!(link.sent().len(), 1);
    link.rose.disconnect().unwrap();
    stepped(&mut link.lt, Instant::now());
    link.hears(&peer_says(SupervisoryKind::Rnr, 0));

    link.hears(&i_frame_with(0, Pid::NetRom, b"nodes"));
    link.hears(&sabm_frame());
    assert_eq!(link.sent(), vec![]);
    assert!(link.rose_rx.is_empty(), "ROSE has no use for the link");
    assert_eq!(rest(&mut link.rose), [Received::Closed(Closed::Local)]);
}

fn segment(header: &[u8], data: &[u8]) -> (Pid, Bytes) {
    (Pid::SegmentationFragment, [header, data].concat().into())
}

#[test]
fn a_layer_3_write_the_peer_had_part_of_goes_again_whole() {
    let mut link = Layer3::beside_text_speaking(segmenting_unnegotiated());
    let data = counted_lines(600);
    link.writes(Owner::Netrom, &data);
    let pieces = [
        segment(&[0x82, 0xCF], &data[..254]),
        segment(&[0x01], &data[254..509]),
        segment(&[0x00], &data[509..]),
    ];
    assert_eq!(link.sent(), pieces);
    link.hears(&peer_says(SupervisoryKind::Rr, 1));
    link.hears(&sabm_frame());
    assert_eq!(link.sent(), pieces);
}

#[test]
fn a_rose_packet_above_the_i_field_goes_down_a_segmenting_v20_link_in_segments_and_comes_up_whole()
{
    let mut link = Layer3::beside_text_speaking(segmenting_unnegotiated());
    let packet = counted_lines(703);
    link.writes(Owner::Rose, &packet);
    let segments = vec![
        segment(&[0x82, 0x01], &packet[..254]),
        segment(&[0x01], &packet[254..509]),
        segment(&[0x00], &packet[509..]),
    ];
    assert_eq!(link.sent(), segments);

    let (mut lt, frame_tx, port_rx, _mgmt_rx) =
        test_link_thread_speaking(segmenting_unnegotiated());
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Rose, rose_tx);
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    for frame in peer_i_frames(&segments, 0, Modulus::Mod8) {
        deliver(&mut lt, &frame_tx, &frame);
    }
    let tapped = next_tapped(&rose_rx);
    assert_eq!(tapped.data, packet);
    assert!(rose_rx.try_recv().is_err(), "the segments themselves are not tapped");
}

#[test]
fn a_call_given_up_in_the_wake_its_frame_lifetime_runs_out_still_waits_two_lifetimes_more() {
    let lifetime = Duration::from_secs(3600);
    let params = LinkParams {
        version: Version::V20,
        frame_lifetime: Some(lifetime),
        params: NegotiatedParams::v2_0_defaults()
            .with_max_retries(std::num::NonZeroU8::new(2).unwrap()),
        ..test_link_params()
    };
    let (mut lt, frame_tx, port_rx, _session) = connected_with_session_speaking(params);
    let lifetime_over = lt.timing.timers.at(TimerId::Lifetime).expect("the lifetime runs");
    let sabm =
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) };
    for (answer, sent) in [(Unnumbered::Frmr, disc()), (Unnumbered::Ua, sabm)] {
        let answer = Frame::response_u(id("NJ7P"), id("N7LEM"), answer, Final::Final);
        deliver(&mut lt, &frame_tx, &answer);
        assert_eq!(controls(&port_rx), vec![sent]);
    }
    let first_try_over = lt.timing.timers.at(TimerId::T1).expect("T1 runs");
    lt.fire_expired_timers_at(first_try_over);
    assert_eq!(controls(&port_rx), vec![sabm]);
    let last_try_over = lt.timing.timers.at(TimerId::T1).expect("T1 runs");
    assert!(last_try_over < lifetime_over);

    lt.fire_expired_timers_at(lifetime_over);
    assert_eq!(controls(&port_rx), vec![]);
    assert!(matches!(lt.link, Link::Settling(_)));
    assert_eq!(lt.timing.timers.at(TimerId::Lifetime), Some(lifetime_over + lifetime * 2));
}

#[test]
fn a_link_let_go_after_a_frmr_and_asked_for_again_is_a_reset_to_netrom_and_a_new_link_to_rose() {
    for calls_survive in [false, true] {
        let mut link = Layer3::beside_text();
        if calls_survive {
            rose_calls_survive_resets_by_n7lem(&link.lt);
        }
        link.writes(Owner::Rose, &Bytes::from_static(b"plp"));
        assert_eq!(link.sent().len(), 1);
        link.hears_response(Unnumbered::Frmr);
        link.hears_response(Unnumbered::Ua);
        link.hears_response(Unnumbered::Ua);
        assert!(link.lt.is_up());
        assert_eq!(link.sent(), vec![]);
        assert_eq!(rest(&mut link.netrom), [Received::Reset(Reset::FrameReject)]);
        let StartedOver { mut session, .. } = rose_begins_again(&link.rose_rx);
        assert_eq!(rest(&mut session), [up()]);
    }
}

#[test]
fn a_link_let_go_after_a_frmr_and_asked_for_again_is_a_reset_to_a_pid_circuit() {
    let (mut lt, frame_tx, port_rx, mut circuit) = link_with_a_pid_circuit();
    circuit.send(Pid::from(ip()), Bytes::from_static(b"lost")).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frames_of(&port_rx), [(ip().into(), Bytes::from_static(b"lost"))]);

    let sabm =
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) };
    let response = |kind| Frame::response_u(id("NJ7P"), id("N7LEM"), kind, Final::Final);
    for (answer, sent) in [(Unnumbered::Frmr, disc()), (Unnumbered::Ua, sabm)] {
        frame_tx.send(&response(answer)).unwrap();
        stepped(&mut lt, Instant::now());
        assert_eq!(controls(&port_rx), [sent]);
        assert_eq!(rest(&mut circuit), []);
        let figures = circuit.figures();
        assert_eq!((figures.sending.unacknowledged, figures.resets), (1, 0));
    }
    frame_tx.send(&response(Unnumbered::Ua)).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), []);
    assert_eq!(rest(&mut circuit), [Received::Reset(Reset::FrameReject)]);
    let figures = circuit.figures();
    assert_eq!((figures.sending.unacknowledged, figures.resets), (0, 1));

    circuit.send(Pid::from(ip()), Bytes::from_static(b"next")).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frames_of(&port_rx), [(ip().into(), Bytes::from_static(b"next"))]);
}

#[test]
fn a_pid_circuit_with_no_room_is_told_of_a_reset_before_the_next_frame_or_the_close() {
    let next = i_frame_with(0, Pid::from(0xCC), b"next");
    let endings =
        [(next, ip_data(b"next")), (disc_frame(), Received::Closed(session::Closed::Normal))];
    for (frame, last) in endings {
        let (mut lt, frame_tx, _port_rx, mut circuit) = link_with_a_pid_circuit();
        for n in 1..=UP_CAPACITY + 2 {
            deliver(&mut lt, &frame_tx, &i_frame_with((n % 8) as u8, Pid::from(0xCC), b"ip"));
        }
        for answer in [Unnumbered::Frmr, Unnumbered::Ua, Unnumbered::Ua] {
            answers(&mut lt, &frame_tx, answer);
        }
        assert!(lt.is_up());
        assert_eq!(rest(&mut circuit), vec![ip_data(b"ip"); UP_CAPACITY]);

        deliver(&mut lt, &frame_tx, &frame);
        let told = [Received::Dropped { count: 2 }, Received::Reset(Reset::FrameReject), last];
        assert_eq!(rest(&mut circuit), told);
    }
}

fn reset_with_two_frames_dropped() -> (LinkThread, FrameTx, session::Session) {
    let (mut lt, frame_tx, _port_rx, circuit) = link_with_a_pid_circuit();
    for n in 1..=UP_CAPACITY + 2 {
        deliver(&mut lt, &frame_tx, &i_frame_with((n % 8) as u8, Pid::from(0xCC), b"ip"));
    }
    for answer in [Unnumbered::Frmr, Unnumbered::Ua, Unnumbered::Ua] {
        answers(&mut lt, &frame_tx, answer);
    }
    (lt, frame_tx, circuit)
}

#[test]
fn a_pid_circuit_is_told_of_what_was_dropped_before_and_after_a_reset_in_that_order() {
    let (mut lt, frame_tx, mut circuit) = reset_with_two_frames_dropped();
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    assert_eq!(rest(&mut circuit), vec![ip_data(b"ip"); UP_CAPACITY]);

    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::from(0xCC), b"next"));
    let told = [
        Received::Dropped { count: 2 },
        Received::Reset(Reset::FrameReject),
        Received::Dropped { count: 1 },
        ip_data(b"next"),
    ];
    assert_eq!(rest(&mut circuit), told);
}

#[test]
fn a_pid_circuit_that_reads_again_is_told_of_a_reset_though_the_peer_sends_nothing_more() {
    let (mut lt, _frame_tx, mut circuit) = reset_with_two_frames_dropped();
    assert_eq!(rest(&mut circuit), vec![ip_data(b"ip"); UP_CAPACITY]);
    let now = Instant::now();
    assert_eq!(lt.deadline(), Some(lt.timing.now + ROOM_RETRY));
    assert!(lt.step(Woke::Timeout, now));
    let told = [Received::Dropped { count: 2 }, Received::Reset(Reset::FrameReject)];
    assert_eq!(rest(&mut circuit), told);
}

#[test]
fn what_a_pid_circuit_wrote_goes_again_when_the_link_starts_over_and_it_is_told_of_no_reset() {
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    let frmr = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Frmr, Final::Final);
    for starts_over in [vec![sabm_frame()], vec![frmr, ua]] {
        let (mut lt, frame_tx, port_rx, mut circuit) = link_with_a_pid_circuit();
        for write in [&b"taken"[..], b"again"] {
            circuit.send(Pid::from(ip()), Bytes::from_static(write)).unwrap();
        }
        stepped(&mut lt, Instant::now());
        assert_eq!(i_frames_of(&port_rx).len(), 2);
        deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));

        for frame in &starts_over {
            frame_tx.send(frame).unwrap();
            stepped(&mut lt, Instant::now());
        }
        assert_eq!(i_frames_of(&port_rx), [(ip().into(), Bytes::from_static(b"again"))]);
        assert_eq!(rest(&mut circuit), []);
        assert_eq!(circuit.figures().resets, 0);
    }
}

#[test]
fn a_layer_3_write_waiting_for_the_window_outlasts_the_text_circuit() {
    let mut link = Layer3::beside_text();
    link.hears(&peer_says(SupervisoryKind::Rnr, 0));
    let nodes = Bytes::from_static(b"nodes");
    link.writes(Owner::Netrom, &nodes);
    assert_eq!(link.sent(), vec![]);
    assert!(link.lt.step(Woke::Aborted(Writer::Text), Instant::now()));
    link.hears(&peer_says(SupervisoryKind::Rr, 0));
    assert_eq!(link.sent(), vec![(Pid::NetRom, nodes)]);
}

#[test]
fn a_session_served_on_a_running_link_is_told_it_is_up_and_a_second_is_told_busy() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA");

    let (first, mut first_session) = session::attach();
    lt.serve(switch::Served::Session(first, None));
    assert_eq!(first_session.try_recv(), Some(up()));
    let (second, mut second_session) = session::attach();
    lt.serve(switch::Served::Session(second, None));
    assert_eq!(second_session.try_recv(), Some(Received::Closed(session::Closed::AlreadyLinked)));
    // The router's end is its own slot.
    let (router, mut router_session) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Netrom, router));
    assert_eq!(router_session.try_recv(), Some(up()));
    let (again, mut again_session) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Netrom, again));
    assert_eq!(again_session.try_recv(), Some(Received::Closed(session::Closed::AlreadyLinked)));
    assert_eq!(first_session.try_recv(), None, "the first is still served");
}

#[test]
fn a_session_is_refused_a_link_with_netrom_or_rose_on_it() {
    refuses_a_session_beside(Owner::Netrom);
    refuses_a_session_beside(Owner::Rose);
}

/// A link up with `owner` on it: a session served on it is told
/// the link is an internode link, and nothing goes out.
fn refuses_a_session_beside(owner: Owner) {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA");
    let (end, mut owner_session) = session::attach();
    lt.serve(switch::Served::Layer3(owner, end));
    assert_eq!(owner_session.try_recv(), Some(up()));

    let (session, mut refused) = session::attach();
    lt.serve(switch::Served::Session(session, None));
    assert_eq!(refused.try_recv(), Some(Received::Closed(session::Closed::InternodeLink)));
    assert!(port_rx.is_empty(), "nothing goes out");
}

#[test]
fn text_nobody_serves_on_a_link_the_router_uses_is_dropped_and_the_link_stays() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA");
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    let _router = next_tapped(&netrom_rx).session;

    // Text with no listener: dropped, and what follows it still
    // reaches the router; no DISC.
    deliver(&mut lt, &frame_tx, &i_frame(1, b"hello?"));
    deliver(&mut lt, &frame_tx, &i_frame_with(2, Pid::NetRom, b"more"));
    assert_eq!(&next_tapped(&netrom_rx).data[..], b"more");
    assert!(
        !controls(&port_rx)
            .iter()
            .any(|c| matches!(c, ControlField::U { kind: UnnumberedKind::Disc, .. }))
    );
    assert!(matches!(lt.link, Link::Connected(_)));
}

#[test]
fn text_on_a_link_the_router_placed_reaches_no_listener_and_the_link_stays() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let (router, mut router_session) = session::attach();
    let link_params = LinkParams { version: Version::V20, ..test_link_params() };
    let origin = switch::Origin {
        route: switch::Route::through(std::vec![]),
        opened: switch::Opened::Outbound,
    };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(key, link_params, origin, switch::Served::Layer3(Owner::Netrom, router)),
        Instant::now(),
    );
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    let (_listener, calls) = lt.switch.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );
    sent(&port_rx, "the SABM");
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final),
    );
    assert_eq!(router_session.try_recv(), Some(up()));
    assert!(calls.try_take().is_none());

    deliver(&mut lt, &frame_tx, &i_frame(0, b"N7LEM node\r"));
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::NetRom, b"nodes"));

    assert!(calls.try_take().is_none());
    assert_eq!(&next_tapped(&netrom_rx).data[..], b"nodes");
    assert!(
        !controls(&port_rx)
            .iter()
            .any(|c| matches!(c, ControlField::U { kind: UnnumberedKind::Disc, .. }))
    );
    assert!(matches!(lt.link, Link::Connected(_)));
}

fn n7lem() -> Via<port::Num> {
    Via { id: id("N7LEM"), port: port::num(1) }
}

fn calling_n7lem_for_the_router(
    rose: crossbeam_channel::Sender<switch::FromLink>,
) -> (LinkThread, FrameTx, session::Session) {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let (router, router_session) = session::attach();
    let link_params = LinkParams { version: Version::V20, ..test_link_params() };
    let origin =
        switch::Origin { route: switch::Route::through(vec![]), opened: switch::Opened::Outbound };
    let (mut lt, frame_tx, _port_rx, _mgmt_rx) = link_thread_of(
        born(key, link_params, origin, switch::Served::Layer3(Owner::Netrom, router)),
        Instant::now(),
    );
    lt.runs_with_tap(Owner::Rose, rose);
    (lt, frame_tx, router_session)
}

fn n7lem_answers(lt: &mut LinkThread, frame_tx: &FrameTx) {
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(lt, frame_tx, &ua);
}

fn next_link_up(rose_rx: &crossbeam_channel::Receiver<switch::FromLink>) -> Option<Via<port::Num>> {
    match rose_rx.try_recv().ok()? {
        switch::FromLink::Up(key, _) => Some(key.far_end()),
        other => panic!("a link up, not {other:?}"),
    }
}

#[test]
fn rose_is_told_once_that_a_link_the_router_placed_to_a_rose_neighbor_is_up() {
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    let (mut lt, frame_tx, _router) = calling_n7lem_for_the_router(rose_tx);
    lt.switch.neighbors_are(Owner::Rose, [n7lem()].into());
    assert_eq!(next_link_up(&rose_rx), None, "N7LEM has not answered");

    n7lem_answers(&mut lt, &frame_tx);
    assert_eq!(next_link_up(&rose_rx), Some(n7lem()));
    assert!(lt.step(Woke::Timeout, Instant::now()));
    assert_eq!(next_link_up(&rose_rx), None);
}

#[test]
fn rose_is_not_told_of_a_link_to_a_station_that_is_no_rose_neighbor() {
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    let (mut lt, frame_tx, _router) = calling_n7lem_for_the_router(rose_tx);
    lt.switch.neighbors_are(Owner::Rose, [Via { id: id("KZ2X"), port: port::num(1) }].into());
    n7lem_answers(&mut lt, &frame_tx);
    assert!(lt.is_up());
    assert_eq!(next_link_up(&rose_rx), None);
}

fn peer_starts_the_link_over(lt: &mut LinkThread, frame_tx: &FrameTx) {
    deliver(lt, frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    deliver(lt, frame_tx, &sabm_frame());
}

fn check_the_router_is_told_that_the_link_started_over(starts_over: fn(&mut Layer3)) {
    let mut link = Layer3::beside_text();
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    link.lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    link.lt.switch.neighbors_are(Owner::Netrom, [n7lem()].into());
    starts_over(&mut link);
    assert!(link.lt.is_up());
    assert_eq!(next_link_up(&netrom_rx), Some(n7lem()));
    assert_eq!(next_link_up(&netrom_rx), None);
}

#[test]
fn the_router_is_told_that_a_neighbor_started_the_link_over() {
    check_the_router_is_told_that_the_link_started_over(|link| {
        peer_starts_the_link_over(&mut link.lt, &link.frame_tx);
    });
}

#[test]
fn the_router_is_told_that_a_link_a_neighbor_had_taken_something_on_started_over_after_a_frmr() {
    check_the_router_is_told_that_the_link_started_over(|link| {
        link.writes(Owner::Netrom, &Bytes::from_static(b"taken"));
        link.hears(&peer_says(SupervisoryKind::Rr, 1));
        link.hears_response(Unnumbered::Frmr);
        link.hears_response(Unnumbered::Ua);
    });
}

#[test]
fn the_router_is_told_that_a_link_a_neighbor_had_taken_nothing_on_started_over_after_a_frmr() {
    check_the_router_is_told_that_the_link_started_over(|link| {
        link.hears_response(Unnumbered::Frmr);
        link.hears_response(Unnumbered::Ua);
        link.hears_response(Unnumbered::Ua);
    });
}

#[test]
fn the_router_is_told_that_a_link_started_over_between_the_frames_before_and_after() {
    let (mut lt, frame_tx, _port_rx, _netrom_rx) = layer3_link();
    let (netrom_tx, netrom_rx) = crossbeam_channel::bounded(1);
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    lt.switch.neighbors_are(Owner::Netrom, [n7lem()].into());
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"fills the tap"));
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::NetRom, b"before"));
    deliver(&mut lt, &frame_tx, &sabm_frame());
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"after"));

    assert_eq!(&next_tapped(&netrom_rx).data[..], b"fills the tap");
    lt.drain_to_session();
    assert_eq!(&next_tapped(&netrom_rx).data[..], b"before");
    lt.drain_to_session();
    assert_eq!(next_link_up(&netrom_rx), Some(n7lem()));
    lt.drain_to_session();
    assert_eq!(&next_tapped(&netrom_rx).data[..], b"after");
}

#[test]
fn rose_is_told_a_link_is_up_once_its_full_tap_has_room() {
    let (rose_tx, rose_rx) = crossbeam_channel::bounded(1);
    let kz2x = Via { id: id("KZ2X"), port: port::num(1) };
    let kz2x_key = LinkKey::between(port::num(1), "KZ2X", "NJ7P");
    rose_tx.send(switch::FromLink::Up(kz2x_key, CameUp::Called)).unwrap();
    let (mut lt, frame_tx, _router) = calling_n7lem_for_the_router(rose_tx);
    lt.switch.neighbors_are(Owner::Rose, [n7lem()].into());
    n7lem_answers(&mut lt, &frame_tx);

    let now = Instant::now();
    assert!(lt.step(Woke::Timeout, now));
    assert_eq!(lt.deadline(), Some(now + ROOM_RETRY));
    assert_eq!(next_link_up(&rose_rx), Some(kz2x));
    assert!(lt.step(Woke::Timeout, now + ROOM_RETRY));
    assert_eq!(next_link_up(&rose_rx), Some(n7lem()));
}

#[test]
fn a_link_placed_for_netrom_tells_the_router_it_is_up_and_that_it_is_gone() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let (router, mut session) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Netrom, router));
    assert_eq!(session.try_recv(), None, "not up yet");
    // The far end opens the link; the router hears it come up.
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA");
    assert_eq!(session.try_recv(), Some(up()));
    // The far end takes it down; the router hears that too.
    deliver(&mut lt, &frame_tx, &disc_frame());
    assert_eq!(session.try_recv(), Some(Received::Closed(session::Closed::Normal)));
}

#[test]
fn a_link_a_peer_opened_offers_the_connection_when_it_comes_up() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let (_listener, calls) = lt.switch.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );

    // The peer's SABM is answered, and the connection is offered
    // to whoever listens for the address it dialled.  A caller
    // that says nothing until it is greeted is every TNC user.
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    let call = calls.try_take().expect("the link offers the connection");
    let crate::listener::Incoming::Link { key, mut session, via, modulus, .. } = call else {
        panic!("a link, not a circuit");
    };
    assert_eq!((via, modulus), (vec![], Modulus::Mod8));
    assert_eq!(key, LinkKey::between(port::num(1), "N7LEM", "NJ7P"));
    assert_eq!(session.try_recv(), Some(up()));
    assert_eq!(session.try_recv(), None);

    // What the peer says afterwards reaches it, and nothing else
    // is offered: one connection, offered once.
    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"hello") })
    );
    assert!(calls.try_take().is_none(), "offered once");
}

#[test]
fn a_link_nobody_listens_for_waits_for_its_first_frame_to_say_what_it_is() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());

    // Nobody is listening for the address the peer dialled, and
    // the link stays: a NET/ROM neighbor's link is claimed by its
    // first frame, not by a listener.
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    assert_eq!(controls(&port_rx), vec![], "the link stays up");

    // Its first frame says NET/ROM, and the router takes it.
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    assert!(netrom_rx.try_recv().is_ok(), "the router's frame");
    assert_eq!(controls(&port_rx), vec![], "and the link stays up");
}

#[test]
fn text_nobody_will_take_a_session_for_ends_the_link() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");

    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::Poll),
        }],
        "nobody listening for the text is the link ending"
    );
}

#[test]
fn a_peer_that_never_answers_ends_the_link_as_a_timeout() {
    let (mut lt, _frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    session.send(Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"x");

    // T1 expires and the link polls; nobody answers.  N2 (10)
    // polls go unanswered, and the expiry after the last is the
    // end: the link gives up, says so with DM, F clear (6.3.5, SDL
    // C4.5c), and the session hears a timeout.
    let poll = ControlField::S {
        kind: SupervisoryKind::Rr,
        nr: Seq::zero(Modulus::Mod8),
        poll_final: PollFinal::Poll(Poll::Poll),
    };
    for retry in 1..=10 {
        let now = lt.deadline().expect("T1 runs") + Duration::from_millis(1);
        lt.fire_expired_timers_at(now);
        assert_eq!(controls(&port_rx), vec![poll], "poll {retry}");
        assert_eq!(session.try_recv(), None, "still trying after {retry} expiries");
    }
    let now = lt.deadline().expect("T1 runs") + Duration::from_millis(1);
    lt.fire_expired_timers_at(now);
    let dm =
        ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Final(Final::NotFinal) };
    assert_eq!(controls(&port_rx), vec![dm], "the give-up's DM");
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Timeout)));
    assert!(lt.timing.timers.is_empty(), "and no timer is left running");
}

fn enquiry() -> ControlField {
    ControlField::S {
        kind: SupervisoryKind::Rr,
        nr: Seq::zero(Modulus::Mod8),
        poll_final: PollFinal::Poll(Poll::Poll),
    }
}

fn t1_runs_out(lt: &mut LinkThread) -> Instant {
    let due = lt.timing.timers.at(TimerId::T1).expect("T1 runs");
    assert!(lt.step(Woke::Timeout, due));
    due
}

fn answered_still_busy(lt: &mut LinkThread, frame_tx: &FrameTx, now: Instant) {
    let seq = Seq::zero(Modulus::Mod8);
    let busy = Frame::response_s(id("NJ7P"), id("N7LEM"), SupervisoryKind::Rnr, seq, Final::Final);
    frame_tx.send(&busy).unwrap();
    stepped(lt, now);
}

fn polled_and_still_busy(
    lt: &mut LinkThread,
    frame_tx: &FrameTx,
    port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>,
) {
    let now = t1_runs_out(lt);
    assert_eq!(controls(port_rx), vec![enquiry()]);
    answered_still_busy(lt, frame_tx, now);
}

fn given_up_on(lt: &mut LinkThread, port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>) {
    let due = lt.timing.timers.at(TimerId::T1).expect("T1 runs");
    let _ = lt.step(Woke::Timeout, due);
    let dm =
        ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Final(Final::NotFinal) };
    assert_eq!(controls(port_rx), vec![dm]);
}

#[test]
fn a_disconnect_from_a_peer_that_stays_busy_ends_as_a_timeout_after_n2_polls() {
    for writes in [1, 5] {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(up()));
        deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
        for _ in 0..writes {
            session.send(Pid::NoLayer3, Bytes::from_static(b"goodbye")).unwrap();
        }
        session.disconnect().unwrap();
        step_now(&mut lt);
        for _ in 0..10 {
            polled_and_still_busy(&mut lt, &frame_tx, &port_rx);
            assert_eq!(session.try_recv(), None);
        }
        given_up_on(&mut lt, &port_rx);
        assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Timeout)));
    }
}

#[test]
fn a_session_that_goes_leaves_a_peer_that_stays_busy_after_n2_polls() {
    let (mut lt, frame_tx, port_rx, session) = connected_with_session();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    for _ in 0..5 {
        session.send(Pid::NoLayer3, Bytes::from_static(b"goodbye")).unwrap();
    }
    drop(session);
    step_now(&mut lt);
    for _ in 0..10 {
        polled_and_still_busy(&mut lt, &frame_tx, &port_rx);
    }
    given_up_on(&mut lt, &port_rx);
}

#[test]
fn a_peer_that_stays_busy_keeps_its_link_while_a_session_uses_it() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    session.send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
    step_now(&mut lt);
    for _ in 0..12 {
        polled_and_still_busy(&mut lt, &frame_tx, &port_rx);
    }
    assert_eq!(session.try_recv(), None);
}

fn stays_busy_for(lt: &mut LinkThread, frame_tx: &FrameTx, polls: u8) {
    for _ in 0..polls {
        let now = t1_runs_out(lt);
        answered_still_busy(lt, frame_tx, now);
    }
}

fn assert_not_released(
    lt: &LinkThread,
    port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>,
) {
    let released = |control: &ControlField| {
        matches!(control, ControlField::U { kind: UnnumberedKind::Disc | UnnumberedKind::Dm, .. })
    };
    assert!(!controls(port_rx).iter().any(released));
    assert!(lt.is_up());
}

#[test]
fn a_circuit_that_leaves_a_link_text_uses_is_given_up_after_n2_polls_of_a_busy_peer() {
    for writes in [1, 5] {
        let (mut lt, frame_tx, port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
        deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
        for _ in 0..writes {
            circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
        }
        circuit.disconnect().unwrap();
        step_now(&mut lt);
        stays_busy_for(&mut lt, &frame_tx, 10);
        assert_eq!(rest(&mut circuit), vec![]);

        t1_runs_out(&mut lt);
        assert_eq!(rest(&mut circuit), vec![Received::Closed(Closed::Timeout)]);
        assert_eq!(rest(&mut text), vec![]);
        assert_not_released(&lt, &port_rx);
    }
}

#[test]
fn what_a_circuit_given_up_on_had_queued_is_not_sent_when_the_peer_is_ready_again() {
    let (mut lt, frame_tx, port_rx, [text, circuit]) = beside_a_pid_circuit();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    circuit.disconnect().unwrap();
    step_now(&mut lt);
    text.send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
    stays_busy_for(&mut lt, &frame_tx, 10);
    let now = t1_runs_out(&mut lt);
    let _ = controls(&port_rx);

    let seq = Seq::zero(Modulus::Mod8);
    let ready = Frame::response_s(id("NJ7P"), id("N7LEM"), SupervisoryKind::Rr, seq, Final::Final);
    frame_tx.send(&ready).unwrap();
    stepped(&mut lt, now);
    let sent = [(Pid::NoLayer3, Bytes::from_static(b"hello"))];
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), sent);
}

#[test]
fn a_text_circuit_that_leaves_a_link_others_use_is_given_up_after_n2_polls_of_a_busy_peer() {
    let (mut lt, frame_tx, port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    text.send(Pid::NoLayer3, Bytes::from_static(b"goodbye")).unwrap();
    text.disconnect().unwrap();
    step_now(&mut lt);
    stays_busy_for(&mut lt, &frame_tx, 10);
    assert_eq!(rest(&mut text), vec![]);

    t1_runs_out(&mut lt);
    assert_eq!(rest(&mut text), vec![Received::Closed(Closed::Timeout)]);
    assert_eq!(rest(&mut circuit), vec![]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn a_text_circuit_that_leaves_a_link_layer3_uses_is_given_up_after_n2_polls_of_a_busy_peer() {
    let (mut lt, frame_tx, port_rx, mut text, mut router) = shared_link();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    text.send(Pid::NoLayer3, Bytes::from_static(b"goodbye")).unwrap();
    text.disconnect().unwrap();
    step_now(&mut lt);
    stays_busy_for(&mut lt, &frame_tx, 10);
    assert_eq!(rest(&mut text), vec![]);

    t1_runs_out(&mut lt);
    assert_eq!(rest(&mut text), vec![Received::Closed(Closed::Timeout)]);
    assert_eq!(rest(&mut router), vec![]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn a_circuit_that_has_not_asked_to_leave_is_kept_however_long_the_peer_stays_busy() {
    let (mut lt, frame_tx, port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    circuit.send(Pid::from(ip()), Bytes::from_static(b"ip")).unwrap();
    step_now(&mut lt);
    stays_busy_for(&mut lt, &frame_tx, 12);
    assert_eq!([rest(&mut text), rest(&mut circuit)], [vec![], vec![]]);

    circuit.disconnect().unwrap();
    step_now(&mut lt);
    stays_busy_for(&mut lt, &frame_tx, 10);
    assert_eq!(rest(&mut circuit), vec![]);
    t1_runs_out(&mut lt);
    assert_eq!(rest(&mut circuit), vec![Received::Closed(Closed::Timeout)]);
    assert_not_released(&lt, &port_rx);
}

fn acknowledged_and_busy(lt: &mut LinkThread, frame_tx: &FrameTx, nr: u8) {
    let now = t1_runs_out(lt);
    let nr = Seq::new(nr, Modulus::Mod8).unwrap();
    let busy = Frame::response_s(id("NJ7P"), id("N7LEM"), SupervisoryKind::Rnr, nr, Final::Final);
    frame_tx.send(&busy).unwrap();
    stepped(lt, now);
}

#[test]
fn a_leaving_circuit_is_given_n2_polls_more_when_the_peer_takes_something_of_it() {
    let (mut lt, frame_tx, port_rx, [_text, mut circuit]) = beside_a_pid_circuit();
    for _ in 0..5 {
        circuit.send(Pid::from(ip()), Bytes::from_static(b"ip")).unwrap();
    }
    circuit.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(lt.link.outstanding(), 4);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    stays_busy_for(&mut lt, &frame_tx, 5);
    for _ in 0..11 {
        acknowledged_and_busy(&mut lt, &frame_tx, 4);
    }
    assert_eq!(rest(&mut circuit), vec![]);

    t1_runs_out(&mut lt);
    assert_eq!(rest(&mut circuit), vec![Received::Closed(Closed::Timeout)]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn what_the_peer_takes_of_another_circuit_gives_a_leaving_one_no_more_polls() {
    let (mut lt, frame_tx, port_rx, [text, mut circuit]) = beside_a_pid_circuit();
    for _ in 0..4 {
        text.send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
    }
    stepped(&mut lt, Instant::now());
    circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    circuit.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(lt.link.outstanding(), 4);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    stays_busy_for(&mut lt, &frame_tx, 5);
    for _ in 0..5 {
        acknowledged_and_busy(&mut lt, &frame_tx, 4);
    }
    assert_eq!(rest(&mut circuit), vec![]);

    t1_runs_out(&mut lt);
    assert_eq!(rest(&mut circuit), vec![Received::Closed(Closed::Timeout)]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn a_text_circuit_leaving_a_link_others_use_closes_when_its_own_data_is_acknowledged() {
    let (mut lt, frame_tx, port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
    text.send(Pid::NoLayer3, Bytes::from_static(b"goodbye")).unwrap();
    stepped(&mut lt, Instant::now());
    circuit.send(Pid::from(ip()), Bytes::from_static(b"ip")).unwrap();
    stepped(&mut lt, Instant::now());
    text.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(rest(&mut text), vec![]);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(rest(&mut text), vec![Received::Closed(Closed::Local)]);
    assert_eq!(rest(&mut circuit), vec![]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn a_circuit_owed_nothing_closes_at_once_while_text_waits_for_a_busy_peer() {
    let (mut lt, frame_tx, port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
    circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    step_now(&mut lt);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 1));
    text.send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
    step_now(&mut lt);
    assert_eq!(rest(&mut circuit), vec![]);

    circuit.disconnect().unwrap();
    step_now(&mut lt);
    assert_eq!(rest(&mut circuit), vec![Received::Closed(Closed::Local)]);
    assert_eq!(rest(&mut text), vec![]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn a_text_circuit_owed_nothing_closes_at_once_while_layer3_waits_for_a_busy_peer() {
    let (mut lt, frame_tx, port_rx, mut text, mut router) = shared_link();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    router.send(Pid::NetRom, Bytes::from_static(b"nodes")).unwrap();
    step_now(&mut lt);

    text.disconnect().unwrap();
    step_now(&mut lt);
    assert_eq!(rest(&mut text), vec![Received::Closed(Closed::Local)]);
    assert_eq!(rest(&mut router), vec![]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn a_circuit_leaving_behind_text_closes_once_its_own_last_write_is_acknowledged() {
    let (mut lt, frame_tx, port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    text.send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
    step_now(&mut lt);
    circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    circuit.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(rest(&mut circuit), vec![]);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    let sent = [
        (Pid::NoLayer3, Bytes::from_static(b"hello")),
        (Pid::from(ip()), Bytes::from_static(b"bye")),
    ];
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), sent);
    stepped(&mut lt, Instant::now());
    assert_eq!(rest(&mut circuit), vec![]);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 2));
    assert_eq!(rest(&mut circuit), vec![Received::Closed(Closed::Local)]);
    assert_eq!(rest(&mut text), vec![]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn a_busy_peer_has_the_link_take_one_write_from_each_circuit_and_leave_the_rest() {
    let (mut lt, frame_tx, _port_rx, [text, circuit]) = beside_a_pid_circuit();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    for _ in 0..3 {
        text.send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
        circuit.send(Pid::from(ip()), Bytes::from_static(b"ip")).unwrap();
    }
    stepped(&mut lt, Instant::now());
    let waiting = [&text, &circuit].map(|end| end.figures()).map(|f| (f.taken, f.sending.unsent));
    assert_eq!(waiting, [(1, 1), (1, 1)]);
}

#[test]
fn when_everyone_is_leaving_the_link_and_every_circuit_end_after_n2_polls_of_a_busy_peer() {
    let (mut lt, frame_tx, port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    circuit.disconnect().unwrap();
    step_now(&mut lt);
    text.send(Pid::NoLayer3, Bytes::from_static(b"goodbye")).unwrap();
    text.disconnect().unwrap();
    step_now(&mut lt);
    stays_busy_for(&mut lt, &frame_tx, 10);
    assert_eq!([rest(&mut text), rest(&mut circuit)], [vec![], vec![]]);

    let _ = controls(&port_rx);
    given_up_on(&mut lt, &port_rx);
    let closed = || vec![Received::Closed(Closed::Timeout)];
    assert_eq!([rest(&mut text), rest(&mut circuit)], [closed(), closed()]);
}

#[test]
fn a_link_that_quiesces_gives_up_on_a_peer_that_stays_busy_after_n2_polls() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    session.send(Pid::NoLayer3, Bytes::from_static(b"73")).unwrap();
    told_to_quiesce(&mut lt);
    step_now(&mut lt);
    for _ in 0..10 {
        polled_and_still_busy(&mut lt, &frame_tx, &port_rx);
    }
    given_up_on(&mut lt, &port_rx);
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::DaemonShutdown)));
}

#[test]
fn a_link_still_being_set_up_is_not_finished() {
    let (mut lt, _frame_tx, _port_rx, _session) = test_link_thread_with_session();
    assert!(!lt.finished(), "a link that has not been given its chance to connect must not exit");
    lt.call();
    assert!(!lt.finished(), "nor one that is calling out");
}

#[test]
fn a_peer_asking_for_v22_on_a_v20_only_link_ends_it_and_the_session_hears() {
    let params = LinkParams { version: Version::V20, ..test_link_params() };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let (attachment, mut session) = session::attach();
    lt.attach(attachment, None);
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    assert_eq!(session.try_recv(), Some(up()));

    // The peer resets the link asking for v2.2.  This link cannot
    // give it that, so it says so and comes down, and the session
    // is told rather than left on a link that no longer exists.
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabme, Poll::Poll),
    );
    let reply = sent(&port_rx, "a DM refusing the SABME");
    assert_eq!(
        reply.control(),
        urf_protocol::ax25::ControlField::U {
            kind: UnnumberedKind::Dm,
            poll_final: urf_protocol::ax25::PollFinal::Final(urf_protocol::ax25::Final::Final),
        }
    );
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Reset)));
    assert!(lt.finished(), "the link is down and the session has been told");
}

#[test]
fn a_peer_starting_the_link_over_tells_the_session_it_was_reset() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    // The peer has spoken on the link, so a SABM now is no repeat of
    // the one that made it.
    deliver(&mut lt, &frame_tx, &i_frame(0, b"before"));
    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"before") })
    );

    // The peer's SABM on a link that is up starts it over (AX.25
    // 6.3.1).  The link answers UA and stays up; the session is
    // told it was reset, not connected again.
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
    assert_eq!(session.try_recv(), None);
    assert!(!lt.finished(), "the link is still up");

    // The new link starts from zero, and its data reaches the
    // session.
    deliver(&mut lt, &frame_tx, &i_frame(0, b"again"));
    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"again") })
    );
}

#[test]
fn a_reset_waits_behind_what_the_session_has_not_read() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();

    // The session reads nothing.  Connected took one slot; the
    // peer's frames fill the rest, and the last one stays in the
    // receive window.
    for ns in 0..8u8 {
        deliver(&mut lt, &frame_tx, &i_frame(ns, &[b'0' + ns]));
    }

    // The peer starts the link over.  The frame still in the old
    // receive window is handed out ahead of the reset; the session
    // has no room to be told of either, so the link holds them until
    // it has.
    deliver(&mut lt, &frame_tx, &sabm_frame());
    let ua = port_rx.try_iter().last().expect("UA for the SABM");
    let ua = Frame::parse(&ua).expect("valid AX.25 frame");
    assert!(is_ua(ua.control()));
    assert!(!lt.finished(), "the link is still up");

    // When the session does read, it gets what the old link took
    // for it, in order, then the Reset, then what the new link
    // takes.
    assert_eq!(session.try_recv(), Some(up()));
    for n in 0..7u8 {
        assert_eq!(
            session.try_recv(),
            Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::copy_from_slice(&[b'0' + n]) })
        );
    }
    assert_eq!(session.try_recv(), None, "the last frame and the Reset wait for room");
    deliver(&mut lt, &frame_tx, &i_frame(0, b"new"));
    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"7") })
    );
    assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"new") })
    );
}

#[test]
fn a_link_that_times_out_with_a_reset_waiting_tells_the_session_of_both() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();

    // The session reads nothing: Connected and seven frames fill its
    // channel, and the peer starts the link over with no room left to
    // say so.
    for ns in 0..8u8 {
        deliver(&mut lt, &frame_tx, &i_frame(ns, &[b'0' + ns]));
    }
    deliver(&mut lt, &frame_tx, &sabm_frame());

    // What the session writes goes out, and nobody answers it: the
    // link times out while the Reset still waits.
    session.send(Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"x");
    let from = Instant::now();
    for hour in 1..=11 {
        lt.fire_expired_timers_at(from + Duration::from_secs(3600 * hour));
    }
    assert!(lt.finished());

    // The session hears the reset before the close.
    read_what_the_channel_took(&mut session);
    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"7") })
    );
    assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Timeout)));
    assert_eq!(session.try_recv(), None);
}

#[test]
fn a_session_given_a_link_that_is_still_calling_waits_for_it_to_come_up() {
    // v2.0, so the peer's UA is the whole answer: a v2.2 link
    // defers its confirmation until XID settles.
    let params = LinkParams { version: Version::V20, ..test_link_params() };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    lt.call();
    port_rx.try_recv().expect("SABM for the call");

    // The session arrives while our SABM(E) is still out.  The
    // link is not up, and saying it is would have the session
    // write into a link that cannot take it.
    let (attachment, mut session) = session::attach();
    lt.attach(attachment, None);
    assert_eq!(session.try_recv(), None, "the link is not up yet");

    // The far end answers: now the session is told.
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final),
    );
    assert_eq!(session.try_recv(), Some(up()));
}

fn attempt(number: u16, of: u16) -> Received {
    Received::Progress(session::Progress::Attempt { number, of })
}

fn calling(
    version: Version,
    through: Vec<urf::station::Id>,
) -> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (attachment, session) = session::attach();
    let link_params = LinkParams { version, ..test_link_params() };
    let origin =
        switch::Origin { route: switch::Route::through(through), opened: switch::Opened::Outbound };
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let (lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(key, link_params, origin, switch::Served::Session(attachment, None)),
        Instant::now(),
    );
    (lt, frame_tx, port_rx, session)
}

fn heard(session: &mut session::Session) -> Vec<Received> {
    std::iter::from_fn(|| session.try_recv()).collect()
}

#[test]
fn a_call_tells_its_session_each_sabm_it_sends_and_then_what_was_established() {
    let (mut lt, frame_tx, _port_rx, mut session) = calling(Version::V20, std::vec![]);
    assert_eq!(heard(&mut session), [attempt(1, 10)]);
    lt.handle_event(Event::T1Expired);
    assert_eq!(heard(&mut session), [attempt(2, 10)]);
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final),
    );
    assert_eq!(heard(&mut session), [up()]);
}

fn polled_ui() -> Frame {
    Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ui(Pid::NoLayer3), Poll::Poll)
        .with_info(Bytes::from_static(b"beacon"))
}

#[test]
fn a_polled_ui_frame_on_a_link_that_is_up_is_answered_rr_with_f_and_the_link_stays_up() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    deliver(&mut lt, &frame_tx, &polled_ui());
    let nr = Seq::zero(Modulus::Mod8);
    let rr = Frame::response_s(id("N7LEM"), id("NJ7P"), SupervisoryKind::Rr, nr, Final::Final);
    assert_eq!(sent(&port_rx, "the RR"), rr);
    assert!(port_rx.try_recv().is_err());

    deliver(&mut lt, &frame_tx, &i_frame(0, b"x"));
    assert_eq!(heard(&mut session), [up(), data_x()]);
}

fn answered_dm_while_calling(asked: &Frame) {
    let (mut lt, frame_tx, port_rx, mut session) = calling(Version::V20, std::vec![]);
    assert_eq!(is_kind(&sent(&port_rx, "the SABM")), UnnumberedKind::Sabm);
    assert_eq!(heard(&mut session), [attempt(1, 10)]);
    deliver(&mut lt, &frame_tx, asked);
    let dm = Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::Final);
    assert_eq!(sent(&port_rx, "the DM"), dm);
    assert_eq!(heard(&mut session), []);
}

#[test]
fn a_dm_that_answers_a_polled_ui_frame_while_calling_is_no_attempt() {
    answered_dm_while_calling(&polled_ui());
}

#[test]
fn a_dm_that_answers_a_disc_while_calling_is_no_attempt() {
    answered_dm_while_calling(&disc_frame());
}

fn has_no_route(leaving: &port::Leaving) {
    leaving.link.as_ref().expect("a link's frame").send(port::NoRoute).unwrap();
}

#[test]
fn a_call_whose_first_frame_has_no_route_ends_at_once_and_sends_nothing_more() {
    for version in [Version::Auto, Version::V22Minus, Version::V20] {
        let (mut lt, _frame_tx, port_rx, mut session) = calling(version, std::vec![]);
        let first = port_rx.try_recv().expect("the call's first frame");
        assert!(port_rx.is_empty());
        let _ = heard(&mut session);

        has_no_route(&first);
        let woke = lt.poll().expect("the answer wakes the link");
        assert!(!lt.step(woke, Instant::now()), "the link is finished");
        assert_eq!(heard(&mut session), [Received::Closed(Closed::NoRoute)], "{version:?}");
        assert!(port_rx.is_empty(), "{version:?}");
        assert!(lt.timing.timers.is_empty(), "{version:?}");
    }
}

#[test]
fn a_call_with_no_route_is_logged_as_that_and_not_as_a_timeout() {
    let (mut lt, _frame_tx, port_rx, _session) = calling(Version::Auto, std::vec![]);
    has_no_route(&port_rx.try_recv().expect("the call's first frame"));
    let woke = lt.poll().expect("the answer wakes the link");
    let log = logged(|| assert!(!lt.step(woke, Instant::now())));
    let line = " INFO the modem has no route to the station; ending the link port=vhf \
                remote=N7LEM local=NJ7P\n";
    assert_eq!(log, line);
}

#[test]
fn a_link_that_is_up_and_whose_frame_has_no_route_ends_at_once_with_that_reason() {
    let (mut lt, _frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    session.send(Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    lt.process_requests();
    let i_frame = port_rx.try_recv().expect("the I frame");

    has_no_route(&i_frame);
    let woke = lt.poll().expect("the answer wakes the link");
    assert!(!lt.step(woke, Instant::now()), "the link is finished");
    let dm =
        ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Final(Final::NotFinal) };
    assert_eq!(controls(&port_rx), vec![dm], "the give-up's DM");
    assert_eq!(heard(&mut session), [Received::Closed(Closed::NoRoute)]);
    assert!(lt.timing.timers.is_empty());
}

fn asking_an_xid_on_its_link()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, mut session) = calling(Version::V22Minus, std::vec![]);
    assert_eq!(is_kind(&sent(&port_rx, "the SABME")), UnnumberedKind::Sabme);
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(is_kind(&sent(&port_rx, "the XID")), UnnumberedKind::Xid);
    let up = up_with(session::Effective { modulus: Modulus::Mod128, ..v20() });
    assert_eq!(heard(&mut session), [attempt(1, 10), up]);
    (lt, frame_tx, port_rx, session)
}

fn is_kind(frame: &Frame) -> UnnumberedKind {
    let ControlField::U { kind, .. } = frame.control() else {
        panic!("an unnumbered frame, not {frame:?}");
    };
    kind
}

#[test]
fn a_silent_station_that_answers_the_xid_on_the_link_is_logged_as_one_to_name_v22_minus() {
    let answered = |kind| Frame::response_u(id("NJ7P"), id("N7LEM"), kind, Final::Final);
    let xid = answered(Unnumbered::Xid).with_info(xid_offering(&v22_xid(false)).info().clone());
    for (version, refused, line) in [
        (
            Version::Auto,
            false,
            " INFO peer left the XID before the link unanswered and answered the one on it; \
             naming it v22- under peers saves that wait port=vhf remote=N7LEM local=NJ7P\n",
        ),
        (Version::Auto, true, ""),
        (Version::V22Minus, false, ""),
    ] {
        let (mut lt, frame_tx, _port_rx, _session) = calling(version, std::vec![]);
        if refused {
            deliver(&mut lt, &frame_tx, &answered(Unnumbered::Dm));
        } else if version == Version::Auto {
            lt.handle_event(Event::T1Expired);
            lt.handle_event(Event::T1Expired);
        }
        deliver(&mut lt, &frame_tx, &answered(Unnumbered::Ua));
        let log = logged(|| deliver(&mut lt, &frame_tx, &xid));
        assert_eq!(log, line, "{version:?} {refused}");
    }
}

#[test]
fn a_write_while_an_xid_is_out_on_the_link_is_cut_by_what_the_response_agrees() {
    let (mut lt, frame_tx, port_rx, session) = asking_an_xid_on_its_link();
    let data = counted_lines(600);
    session.send(Pid::NoLayer3, data.clone()).unwrap();
    lt.process_requests();
    lt.offer_held(When::AsItComes);
    assert_eq!(i_frames(&port_rx, Modulus::Mod128), vec![]);

    let agreed = xid_offering(&v22_xid(false));
    let response = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Xid, Final::Final)
        .with_info(agreed.info().clone());
    deliver(&mut lt, &frame_tx, &response);
    lt.offer_held(When::AsItComes);
    let segments = protocol::ax25::segment::SegmentSession::new()
        .segment_outbound(Pid::NoLayer3, &data, 256)
        .unwrap();
    assert_eq!(segments.len(), 3);
    assert_eq!(i_frames(&port_rx, Modulus::Mod128), segments);
}

#[test]
fn a_write_while_an_xid_goes_unanswered_on_the_link_goes_plainly_after_the_second_wait() {
    let (mut lt, _frame_tx, port_rx, session) = asking_an_xid_on_its_link();
    let data = counted_lines(300);
    session.send(Pid::NoLayer3, data.clone()).unwrap();
    lt.process_requests();
    lt.handle_event(Event::T1Expired);
    lt.offer_held(When::AsItComes);
    assert_eq!(is_kind(&sent(&port_rx, "the second XID")), UnnumberedKind::Xid);
    assert_eq!(i_frames(&port_rx, Modulus::Mod128), vec![]);

    lt.handle_event(Event::T1Expired);
    lt.offer_held(When::AsItComes);
    assert_eq!(
        i_frames(&port_rx, Modulus::Mod128),
        vec![(Pid::NoLayer3, data.slice(..256)), (Pid::NoLayer3, data.slice(256..))]
    );
}

#[test]
fn a_session_that_writes_and_hangs_up_while_the_xid_is_out_has_its_data_sent_before_the_disc() {
    let (mut lt, _frame_tx, port_rx, session) = asking_an_xid_on_its_link();
    session.send(Pid::NoLayer3, Bytes::from_static(b"73\r")).unwrap();
    session.disconnect().unwrap();
    let now = lt.timing.now;
    assert!(lt.step(Woke::Timeout, now));
    lt.process_requests();
    assert!(lt.step(Woke::Timeout, now));
    assert!(port_rx.try_recv().is_err(), "nothing goes while the XID is out");

    lt.handle_event(Event::T1Expired);
    assert_eq!(is_kind(&sent(&port_rx, "the second XID")), UnnumberedKind::Xid);
    lt.handle_event(Event::T1Expired);
    assert!(lt.step(Woke::Timeout, now));
    assert_eq!(
        i_frames(&port_rx, Modulus::Mod128),
        vec![(Pid::NoLayer3, Bytes::from_static(b"73\r"))]
    );
}

#[test]
fn a_call_nothing_answers_counts_its_sabmes_and_says_it_settled_for_v20_before_its_sabm() {
    let (mut lt, _frame_tx, _port_rx, mut session) = calling(Version::Auto, std::vec![]);
    lt.handle_event(Event::T1Expired);
    assert_eq!(heard(&mut session), []);
    for sabme in 1..=10 {
        lt.handle_event(Event::T1Expired);
        assert_eq!(heard(&mut session), [attempt(sabme, 10)]);
    }
    lt.handle_event(Event::T1Expired);
    assert_eq!(
        heard(&mut session),
        [Received::Progress(session::Progress::Negotiated(v20())), attempt(1, 10)]
    );
}

#[test]
fn attempts_a_session_does_not_read_leave_room_to_say_the_link_is_up() {
    let (mut lt, frame_tx, _port_rx, mut session) = calling(Version::V20, std::vec![]);
    for _ in 0..9 {
        lt.handle_event(Event::T1Expired);
    }
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final),
    );
    let mut told: Vec<Received> = (1..=7).map(|number| attempt(number, 10)).collect();
    told.push(up());
    assert_eq!(heard(&mut session), told);
}

#[test]
fn a_digipeater_heard_repeating_a_call_is_reported_until_the_call_is_answered() {
    let hops = [id("VK3XX"), id("VK2DOT")];
    let (mut lt, frame_tx, port_rx, mut session) = calling(Version::V20, hops.to_vec());
    assert_eq!(heard(&mut session), [attempt(1, 10)]);
    let mut repeated = sent(&port_rx, "the SABM");
    repeated.along(&[(hops[0], true), (hops[1], false)]);
    deliver(&mut lt, &frame_tx, &repeated);
    repeated.along(&[(hops[0], true), (hops[1], true)]);
    deliver(&mut lt, &frame_tx, &repeated);
    assert_eq!(
        heard(&mut session),
        hops.map(|hop| Received::Progress(session::Progress::RepeatedBy(hop)))
    );
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final),
    );
    deliver(&mut lt, &frame_tx, &repeated);
    assert_eq!(heard(&mut session), [up()]);
    assert!(lt.is_up());
}

fn told_at_its_end(session: &mut session::Session, asked: bool, written: u64) -> Ended {
    let Some(Received::Closed(why)) = rest(session).pop() else {
        panic!("the circuit has ended");
    };
    let owed = written > session.figures().acknowledged;
    match (rings::Ended { why, asked, owed }).told::<Ax25>() {
        Cause::Protocol(ended) => ended,
        Cause::Local(why) => panic!("the far end ended it, not {why:?}"),
    }
}

#[test]
fn a_peer_with_no_link_to_us_resets_a_session_whose_text_it_has_not_acknowledged() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    session.send(Pid::NoLayer3, Bytes::from_static(b"greeting")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"greeting");
    answers(&mut lt, &frame_tx, Unnumbered::Dm);
    assert_eq!(told_at_its_end(&mut session, false, 1), Ended::Reset);
}

#[test]
fn a_peer_with_no_link_to_us_has_hung_up_where_nothing_of_ours_is_unacknowledged() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    session.send(Pid::NoLayer3, Bytes::from_static(b"greeting")).unwrap();
    stepped(&mut lt, Instant::now());
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    answers(&mut lt, &frame_tx, Unnumbered::Dm);
    assert_eq!(told_at_its_end(&mut session, false, 1), Ended::DmAllAcknowledged);
}

#[test]
fn a_peer_with_no_link_to_us_resets_a_session_whose_text_never_went_out() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    session.send(Pid::NoLayer3, Bytes::from_static(b"greeting")).unwrap();
    lt.process_requests();
    assert_eq!(i_frames_of(&port_rx), vec![], "the peer is busy");
    answers(&mut lt, &frame_tx, Unnumbered::Dm);
    assert_eq!(told_at_its_end(&mut session, false, 1), Ended::Reset);
}

#[test]
fn a_peer_with_no_link_to_us_resets_a_session_whose_text_the_link_had_not_taken() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    session.send(Pid::NoLayer3, Bytes::from_static(b"greeting")).unwrap();
    answers(&mut lt, &frame_tx, Unnumbered::Dm);
    assert_eq!(told_at_its_end(&mut session, false, 1), Ended::Reset);
}

#[test]
fn a_peer_with_no_link_to_us_resets_only_the_circuit_it_owes_an_acknowledgment() {
    for says in [SupervisoryKind::Rr, SupervisoryKind::Rnr] {
        let (mut lt, frame_tx, _port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
        deliver(&mut lt, &frame_tx, &peer_says(says, 0));
        text.send(Pid::NoLayer3, Bytes::from_static(b"greeting")).unwrap();
        stepped(&mut lt, Instant::now());
        answers(&mut lt, &frame_tx, Unnumbered::Dm);
        assert_eq!(told_at_its_end(&mut text, false, 1), Ended::Reset);
        assert_eq!(told_at_its_end(&mut circuit, false, 0), Ended::DmAllAcknowledged);
    }
}

#[test]
fn a_link_that_a_modem_reset_disconnects_ends_as_a_link_failure_answered_or_not() {
    let answered = |lt: &mut LinkThread, frame_tx: &FrameTx| answers(lt, frame_tx, Unnumbered::Ua);
    let unanswered = |lt: &mut LinkThread, _: &FrameTx| {
        while let Some(due) = lt.timing.timers.at(TimerId::T1) {
            lt.step(Woke::Timeout, due);
        }
    };
    for ends in [answered, unanswered] {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(up()));
        assert!(lt.step(Woke::Control(Ok(switch::Control::Disconnect)), Instant::now()));
        assert_eq!(controls(&port_rx), vec![disc()]);
        ends(&mut lt, &frame_tx);
        assert_eq!(rest(&mut session), vec![Received::Closed(Closed::LinkFailure)]);
    }
}

#[derive(Debug, Clone, Copy)]
enum Happens {
    Writes(usize),
    Steps,
    Acknowledges,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]
    #[test]
    fn a_circuit_is_told_that_the_far_end_acknowledged_everything_only_if_it_did(
        happened in prop::collection::vec(
            prop_oneof![
                (0..2usize).prop_map(Happens::Writes),
                Just(Happens::Steps),
                Just(Happens::Acknowledges),
            ],
            0..=session::DOWN_CAPACITY,
        ),
        asked in any::<[bool; 2]>(),
        by_dm in any::<bool>(),
    ) {
        const PIDS: [u8; 2] = [0xF0, 0xCC];
        let (mut lt, frame_tx, port_rx, mut circuits) = beside_a_pid_circuit();
        let (mut written, mut heard, mut acknowledged) = ([0u64; 2], [0u64; 2], [0u64; 2]);
        for happens in happened {
            match happens {
                Happens::Writes(by) => {
                    circuits[by].send(Pid::from(PIDS[by]), Bytes::from_static(b"73")).unwrap();
                    written[by] += 1;
                }
                Happens::Steps => stepped(&mut lt, Instant::now()),
                Happens::Acknowledges => {
                    for (pid, _) in i_frames(&port_rx, Modulus::Mod8) {
                        heard[usize::from(pid != Pid::NoLayer3)] += 1;
                    }
                    let nr = u8::try_from(heard.iter().sum::<u64>() % 8).unwrap();
                    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, nr));
                    acknowledged = heard;
                }
            }
        }
        for (circuit, _) in circuits.iter().zip(asked).filter(|(_, asked)| *asked) {
            circuit.disconnect().unwrap();
        }
        let dm = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Dm, Final::NotFinal);
        let disc = disc_frame();
        far_end_ends_it(&mut lt, if by_dm { &dm } else { &disc });
        for (by, circuit) in circuits.iter_mut().enumerate() {
            let expected = match (by_dm, asked[by], written[by] == acknowledged[by]) {
                (_, true, true) => Ended::Shutdown,
                (false, _, _) => Ended::Disconnected,
                (true, false, true) => Ended::DmAllAcknowledged,
                (true, _, false) => Ended::Reset,
            };
            prop_assert_eq!(told_at_its_end(circuit, asked[by], written[by]), expected);
        }
    }
}

#[test]
fn a_call_through_a_digipeater_is_addressed_through_it() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let (attachment, mut session) = session::attach();
    // The call is placed as the link is made, and its SABM goes out
    // addressed through the digipeaters, in the order it visits them,
    // none of them repeated yet.
    let link_params = LinkParams { version: Version::V20, ..test_link_params() };
    let origin = switch::Origin {
        route: switch::Route::through(std::vec![id("VK3XX"), id("VK2DOT")]),
        opened: switch::Opened::Outbound,
    };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(key, link_params, origin, switch::Served::Session(attachment, None)),
        Instant::now(),
    );
    let sabm = sent(&port_rx, "the SABM");
    assert_eq!(sabm.digipeaters(), std::vec![id("VK3XX"), id("VK2DOT")]);

    // The answer comes back the way it went, and what we send on
    // the link takes the same road.
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final),
    );
    assert_eq!(session.try_recv(), Some(attempt(1, 10)));
    assert_eq!(session.try_recv(), Some(up()));
    session.send(Pid::NoLayer3, Bytes::from_static(b"through the digi")).unwrap();
    lt.process_requests();
    let i = sent(&port_rx, "the I frame");
    assert_eq!(i.digipeaters(), std::vec![id("VK3XX"), id("VK2DOT")]);
}

#[test]
fn a_link_that_goes_down_tells_its_session() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));

    deliver(
        &mut lt,
        &frame_tx,
        &Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Disc, Poll::Poll),
    );

    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Normal)));
}

/// A link whose session reads nothing, hung up on by the peer.
/// Connected is in the session's channel and the peer's frames fill
/// the rest; the last one, `7`, was acknowledged and stayed in the
/// receive window, and then the peer sent DISC.
fn hung_up_on_while_stalled()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, session) = connected_with_session();
    for ns in 0..8u8 {
        deliver(&mut lt, &frame_tx, &i_frame(ns, &[b'0' + ns]));
    }
    deliver(&mut lt, &frame_tx, &disc_frame());
    (lt, frame_tx, port_rx, session)
}

/// The UA a link answers the peer's DISC or SABM with.
fn ua() -> ControlField {
    ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
}

/// Connected and the seven frames the stalled session's channel took.
fn read_what_the_channel_took(session: &mut session::Session) {
    assert_eq!(session.try_recv(), Some(up()));
    for n in 0..7u8 {
        assert_eq!(
            session.try_recv(),
            Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::copy_from_slice(&[b'0' + n]) })
        );
    }
}

fn read_the_rest_and_then(session: &mut session::Session, why: Closed) {
    read_what_the_channel_took(session);
    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"7") })
    );
    assert_eq!(session.try_recv(), Some(Received::Closed(why)));
    assert_eq!(session.try_recv(), None);
}

#[test]
fn a_peer_that_hangs_up_on_a_stalled_session_leaves_it_all_it_sent_and_then_why() {
    let (lt, _frame_tx, port_rx, mut session) = hung_up_on_while_stalled();
    assert_eq!(controls(&port_rx), vec![ua()]);
    assert!(lt.finished(), "the link waits for nobody to read");
    read_the_rest_and_then(&mut session, Closed::Normal);
}

#[test]
fn a_peer_that_hangs_up_on_a_session_that_has_hung_up_leaves_it_all_it_sent() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    for ns in 0..8u8 {
        deliver(&mut lt, &frame_tx, &i_frame(ns, &[b'0' + ns]));
    }
    session.send(Pid::NoLayer3, Bytes::from_static(b"x")).unwrap();
    session.disconnect().unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"x", "and the goodbye waits for it");

    deliver(&mut lt, &frame_tx, &disc_frame());
    assert!(lt.finished());
    read_the_rest_and_then(&mut session, Closed::Normal);
}

fn disc() -> ControlField {
    ControlField::U { kind: UnnumberedKind::Disc, poll_final: PollFinal::Poll(Poll::Poll) }
}

#[test]
fn a_session_that_hangs_up_goes_on_reading_until_the_link_is_down() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    for ns in 0..8u8 {
        deliver(&mut lt, &frame_tx, &i_frame(ns, &[b'0' + ns]));
    }
    let _ = controls(&port_rx);
    session.disconnect().unwrap();
    lt.process_requests();
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert!(!lt.finished(), "the peer has not answered");
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert!(lt.finished());
    read_the_rest_and_then(&mut session, Closed::Local);
}

#[test]
fn a_session_that_aborts_is_closed_at_once_and_what_it_wrote_is_not_waited_for() {
    let (mut lt, frame_tx, port_rx, session) = connected_with_session();
    for ns in 0..8u8 {
        deliver(&mut lt, &frame_tx, &i_frame(ns, &[b'0' + ns]));
    }
    let (reader, writer) = session.split();
    for n in 0..6u8 {
        writer.send(Pid::NoLayer3, Bytes::copy_from_slice(&[b'a' + n])).unwrap();
    }
    lt.process_requests();
    assert_eq!(i_frames(&port_rx, Modulus::Mod8).len(), 4, "the window is full");

    writer.abort(None);
    let woke = lt.wait(Duration::ZERO);
    assert!(matches!(woke, Woke::Aborted(Writer::Text)));
    assert!(lt.step(woke, Instant::now()));
    assert_eq!(controls(&port_rx), vec![disc()]);
    read_the_rest_and_then(&mut (reader, writer).into(), Closed::Local);
}

#[test]
fn an_abort_comes_before_what_the_session_had_queued() {
    for _ in 0..32 {
        let (mut lt, _frame_tx, port_rx, session) = connected_with_session();
        let (_reader, writer) = session.split();
        writer.try_send(Pid::NoLayer3, Bytes::from_static(b"unsent")).unwrap();
        writer.abort(None);

        let woke = lt.poll().expect("the abort wakes the link");
        assert!(lt.step(woke, Instant::now()));
        assert_eq!(controls(&port_rx), vec![disc()]);
    }
}

#[test]
fn a_text_circuit_that_aborts_on_a_link_layer3_uses_closes_at_once_without_disc() {
    let (mut lt, frame_tx, port_rx, session, mut router) = shared_link();
    for ns in 1..9u8 {
        deliver(&mut lt, &frame_tx, &i_frame(ns % 8, &[b'0' + ns]));
    }
    let _ = controls(&port_rx);
    let (mut reader, writer) = session.split();
    writer.abort(None);
    let woke = lt.wait(Duration::ZERO);
    assert!(matches!(woke, Woke::Aborted(Writer::Text)));
    assert!(lt.step(woke, Instant::now()));
    let mut read = Vec::new();
    while let Ok(Some(received)) = reader.try_recv() {
        read.push(received);
    }
    let mut wanted: Vec<Received> = (1..9u8)
        .map(|n| Received::Data { pid: Pid::NoLayer3, data: Bytes::copy_from_slice(&[b'0' + n]) })
        .collect();
    wanted.push(Received::Closed(Closed::Local));
    assert_eq!(read, wanted);
    assert!(!controls(&port_rx).contains(&disc()));
    assert_eq!(router.try_recv(), None);
    assert!(matches!(lt.link, Link::Connected(_)));
}

#[test]
fn data_the_link_cannot_take_yet_is_held_rather_than_dropped() {
    let (mut lt, _frame_tx, port_rx, session) = connected_with_session();

    // The transmit window is 4.  Offer more than it can hold; the
    // surplus must wait for an ack, not vanish -- and the link
    // holds one, the one the window refused; the rest stay with
    // the session, where the writer feels it.
    for n in 0..6u8 {
        session.send(Pid::NoLayer3, Bytes::copy_from_slice(&[b'0' + n])).unwrap();
    }
    lt.process_requests();

    assert_eq!(i_frame_info(&port_rx), b"0123", "only a window's worth may go out at once");
    assert_eq!(
        lt.held_for_transmit(),
        1,
        "the link holds the one frame the window refused, no more"
    );
}

#[test]
fn a_peer_ack_lets_the_held_frame_out() {
    let (mut lt, frame_tx, port_rx, session) = connected_with_session();
    for n in 0..6u8 {
        session.send(Pid::NoLayer3, Bytes::copy_from_slice(&[b'0' + n])).unwrap();
    }
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"0123");
    assert_eq!(lt.held_for_transmit(), 1);

    // The peer acknowledges all four.  The frame the link held
    // goes out, and the one still with the session follows it.
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 4));
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"45");
    assert_eq!(lt.held_for_transmit(), 0);
}

/// The info fields of every I-frame waiting on the wire, in order.
fn i_frame_info(port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>) -> Vec<u8> {
    let mut sent: Vec<u8> = Vec::new();
    while let Ok(raw) = port_rx.try_recv() {
        let frame = Frame::parse(&raw).expect("valid AX.25 frame");
        if matches!(frame.control(), urf_protocol::ax25::ControlField::I { .. }) {
            sent.extend_from_slice(frame.info().as_ref());
        }
    }
    sent
}

/// Serve the link until the writer has had `target` sends taken,
/// or two seconds pass.
fn settle(lt: &mut LinkThread, sent: &std::sync::atomic::AtomicUsize, target: usize) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        lt.process_requests();
        if sent.load(std::sync::atomic::Ordering::SeqCst) >= target {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_writer_that_outruns_the_link_is_made_to_wait() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (mut lt, frame_tx, port_rx, session) = connected_with_session();
    let sent = Arc::new(AtomicUsize::new(0));
    let counter = sent.clone();
    // The writer keeps its session: dropping it would end the link
    // under the frames still on their way to the window.
    let writer = std::thread::spawn(move || {
        for n in 0..14u8 {
            session.send(Pid::NoLayer3, Bytes::copy_from_slice(&[b'a' + n])).unwrap();
            counter.fetch_add(1, Ordering::SeqCst);
        }
        session
    });

    // Four go out (the window), one is taken and held because the
    // window refused it, eight wait in the session's channel.  The
    // fourteenth send blocks: that wait is the backpressure.
    settle(&mut lt, &sent, 13);
    std::thread::sleep(Duration::from_millis(200));
    lt.process_requests();
    assert_eq!(sent.load(Ordering::SeqCst), 13, "the writer must be waiting");
    assert_eq!(lt.held_for_transmit(), 1);
    assert_eq!(i_frame_info(&port_rx), b"abcd");

    // The peer acknowledges everything: the window opens, the held
    // frame and three more go out, and the writer runs on.  The
    // fourteenth send completes the moment the link takes one more
    // from the channel, so the link is served again once the
    // writer is done, to take the rest of what the window has
    // room for.
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_s(
            id("NJ7P"),
            id("N7LEM"),
            SupervisoryKind::Rr,
            Seq::new(4, Modulus::Mod8).unwrap(),
            urf_protocol::ax25::Final::NotFinal,
        ),
    );
    settle(&mut lt, &sent, 14);
    let session = writer.join().unwrap();
    lt.process_requests();
    assert_eq!(sent.load(Ordering::SeqCst), 14);
    assert_eq!(i_frame_info(&port_rx), b"efgh");
    assert_eq!(lt.held_for_transmit(), 1);
    drop(session);
}

/// A ROSE switch answers a user's link as its far end: the UA comes
/// from VE7APU through every hop the user named, each marked as
/// having repeated it, so the user's TNC takes it as VE7APU's answer.
#[test]
fn a_users_link_is_answered_as_though_from_its_destination() {
    let via = [id("NJ7P"), id("201478")];
    let link_params = test_link_params();
    let origin = switch::Origin {
        route: switch::Route::along(via.iter().rev().copied().collect(), vec![]),
        opened: switch::Opened::Access,
    };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(
            LinkKey::between(port::num(1), "W1AW", "VE7APU"),
            link_params,
            origin,
            switch::Served::Nobody,
        ),
        Instant::now(),
    );
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::command_u(id("VE7APU"), id("W1AW"), Unnumbered::Sabm, Poll::Poll)
            .with_digipeaters(&via),
    );

    let mut ua = Frame::response_u(
        id("W1AW"),
        id("VE7APU"),
        Unnumbered::Ua,
        urf_protocol::ax25::Final::Final,
    );
    ua.along(&[(id("201478"), true), (id("NJ7P"), true)]);
    assert_eq!(Frame::parse(&port_rx.try_recv().expect("the UA")).unwrap(), ua);
}

fn put_through_to_a_user()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (port_tx, _port_rx) = crossbeam_channel::unbounded();
    let mac = Arc::new(port::Mac::station_for_tests("vhf", "NJ7P", port_tx));
    let ports = Arc::new(BTreeMap::from([(port::num(1), mac)]));
    let (switch, mgmt_rx) = switch::Handle::new(ports, id("NJ7P"));
    let route = switch::Route::through(std::vec![]);
    let mut session = switch
        .place_for_user(port::num(1), id("N7LEM"), id("NJ7P"), route)
        .expect("a link to the user");
    let Ok(switch::Command::NewLink(mut born)) = mgmt_rx.try_recv() else {
        panic!("a new link");
    };
    born.link_params = Box::new(LinkParams { version: Version::V20, ..test_link_params() });
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(born, Instant::now());
    port_rx.try_recv().expect("the SABM");
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final),
    );
    assert_eq!(session.try_recv(), Some(attempt(1, 10)));
    assert_eq!(session.try_recv(), Some(up()));
    (lt, frame_tx, port_rx, session)
}

#[test]
fn a_link_put_through_to_a_user_gives_its_session_frames_of_every_pid() {
    let (mut lt, frame_tx, _port_rx, mut session) = put_through_to_a_user();
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    lt.runs_with_tap(Owner::Rose, rose_tx);
    let pids = [Pid::NetRom, Pid::X25Plp, Pid::ArpaInternet, Pid::Other(0x42), Pid::NoLayer3];
    for (ns, pid) in (0..).zip(pids) {
        deliver(&mut lt, &frame_tx, &i_frame_with(ns, pid, b"x"));
        assert_eq!(
            session.try_recv(),
            Some(Received::Data { pid, data: Bytes::from_static(b"x") }),
            "{pid:?}"
        );
    }
    assert!(netrom_rx.try_recv().is_err());
    assert!(rose_rx.try_recv().is_err());
}

#[test]
fn a_user_that_hangs_up_leaves_its_session_the_frames_of_every_pid_the_window_held() {
    let (mut lt, frame_tx, _port_rx, mut session) = put_through_to_a_user();
    for ns in 0..9u8 {
        deliver(&mut lt, &frame_tx, &i_frame_with(ns % 8, Pid::NetRom, &[b'0' + ns]));
    }
    deliver(&mut lt, &frame_tx, &disc_frame());
    for n in 0..9u8 {
        assert_eq!(
            session.try_recv(),
            Some(Received::Data { pid: Pid::NetRom, data: Bytes::copy_from_slice(&[b'0' + n]) })
        );
    }
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Normal)));
}

#[test]
fn a_frame_of_another_pid_too_long_for_the_link_to_a_user_is_dropped_not_cut() {
    let (mut lt, _frame_tx, port_rx, session) = put_through_to_a_user();
    session.send(Pid::NetRom, Bytes::from(std::vec![b'n'; 257])).unwrap();
    session.send(Pid::NetRom, Bytes::from_static(b"nodes")).unwrap();
    session.send(Pid::NoLayer3, Bytes::from_static(b"hi")).unwrap();
    lt.process_requests();
    assert_eq!(
        i_frames_of(&port_rx),
        std::vec![
            (Pid::NetRom, Bytes::from_static(b"nodes")),
            (Pid::NoLayer3, Bytes::from_static(b"hi")),
        ]
    );
}

fn connected_with_every_pid(
    params: LinkParams,
) -> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let (attachment, session) = session::attach();
    lt.attach(attachment.carrying(lt.switch.every_pid_of(&lt.key)), None);
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    (lt, frame_tx, port_rx, session)
}

fn under(pid: u8, data: &'static [u8]) -> Received {
    Received::Data { pid: Pid::from(pid), data: Bytes::from_static(data) }
}

#[test]
fn a_stations_every_pid_session_is_given_every_pid_nobody_lists_in_link_order() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_every_pid(test_link_params());
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    let frames = [(0xCD, b"arp"), (0xCC, b"ip4"), (0xF0, b"txt"), (0xCF, b"net"), (0x42, b"etc")];
    for (ns, (pid, data)) in (0..).zip(frames) {
        deliver(&mut lt, &frame_tx, &i_frame_with(ns, Pid::from(pid), data));
    }
    let heard: Vec<_> = std::iter::from_fn(|| session.try_recv()).collect();
    assert_eq!(heard, [up(), under(0xCD, b"arp"), under(0xF0, b"txt"), under(0x42, b"etc")]);
    let (pid, mut circuit) = rung_under(&calls);
    assert_eq!(pid, ip());
    assert_eq!(circuit.try_recv(), Some(up()));
    assert_eq!(circuit.try_recv(), Some(under(0xCC, b"ip4")));
    assert_eq!(next_tapped(&netrom_rx).data, b"net".as_slice());
}

#[test]
fn a_frame_under_flexnets_pid_is_a_listed_circuits_on_a_station_that_does_no_flexnet() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_every_pid(test_link_params());
    let calls = listing_at_nj7p(&lt, &[0xCE]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::FlexNet, b"0! "));
    assert_eq!(session.try_recv(), Some(up()));
    assert_eq!(session.try_recv(), None);
    let (pid, mut circuit) = rung_under(&calls);
    assert_eq!(u8::from(pid), 0xCE);
    assert_eq!(circuit.try_recv(), Some(up()));
    assert_eq!(circuit.try_recv(), Some(under(0xCE, b"0! ")));
}

#[test]
fn an_every_pid_session_that_reads_nothing_holds_the_far_end_off_whatever_the_pid() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_every_pid(test_link_params());
    assert_eq!(session.try_recv(), Some(up()));
    let fills = UP_CAPACITY + WINDOW - 1;
    for n in 0..=fills {
        deliver(&mut lt, &frame_tx, &i_frame_with((n % 8) as u8, Pid::from(0xCC), b"x"));
    }
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(1));
    assert_eq!(controls(&port_rx), vec![rnr(((fills + 1) % 8) as u8)]);
    for _ in 0..UP_CAPACITY {
        assert_eq!(session.try_recv(), Some(under(0xCC, b"x")));
    }
    assert_eq!(session.try_recv(), None);
}

#[test]
fn a_long_packet_of_an_every_pid_session_goes_in_segments_that_say_its_pid() {
    let (mut lt, _frame_tx, port_rx, session) = connected_with_every_pid(segmenting_unnegotiated());
    let data = Bytes::from(std::vec![b'z'; 257]);
    session.send(Pid::from(0xCC), data.clone()).unwrap();
    lt.process_requests();
    assert_eq!(
        i_frames_of(&port_rx),
        std::vec![segment(&[0x81, 0xCC], &data[..254]), segment(&[0x00], &data[254..]),]
    );
}

#[test]
fn a_circuit_riding_a_layer3_link_that_asks_for_every_pid_is_given_what_follows() {
    let (mut lt, frame_tx, _port_rx, _netrom_rx) = layer3_link();
    let calls = listening_at_nj7p(&lt);
    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    let mut session = riding(&calls);
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::from(0xCC), b"unanswered"));
    let _ = answered(&mut lt, Ask::Set(Setting::EveryPid(true)));
    deliver(&mut lt, &frame_tx, &i_frame_with(2, Pid::from(0xCC), b"ip"));
    let heard: Vec<_> = std::iter::from_fn(|| session.try_recv()).collect();
    assert_eq!(heard, [up(), under(0xF0, b"hello"), under(0xCC, b"ip")]);
}

/// A call refused on a port with a frame lifetime, and the next call
/// placed on the same link: it goes when two lifetimes run out, not
/// before, and the link lasts until it does.
#[test]
fn a_call_placed_after_one_refused_goes_when_two_frame_lifetimes_run_out() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let (attachment, mut session) = session::attach();
    let lifetime = Duration::from_millis(450);
    let start = Instant::now();
    let link_params =
        LinkParams { version: Version::V20, frame_lifetime: Some(lifetime), ..test_link_params() };
    let origin = switch::Origin {
        route: switch::Route::through(std::vec![]),
        opened: switch::Opened::Outbound,
    };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(key, link_params, origin, switch::Served::Session(attachment, None)),
        start,
    );
    port_rx.try_recv().expect("the first SABM");
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Dm, Final::Final),
    );
    assert_eq!(session.try_recv(), Some(attempt(1, 10)));
    assert_eq!(session.try_recv(), Some(Received::Closed(session::Closed::Normal)));
    assert!(!lt.finished(), "the link waits out the lifetime");
    let refused_at = lt.timing.now;

    let (attachment, _again) = session::attach();
    lt.serve(switch::Served::Session(attachment, None));
    assert!(port_rx.is_empty(), "nothing goes yet");
    lt.fire_expired_timers_at(refused_at + lifetime / 2);
    assert!(port_rx.is_empty(), "nothing goes yet");
    lt.fire_expired_timers_at(refused_at + lifetime);
    assert!(port_rx.is_empty(), "nothing goes yet");
    lt.fire_expired_timers_at(refused_at + lifetime * 2);
    let sabm = sent(&port_rx, "the second SABM");
    assert!(matches!(sabm.control(), ControlField::U { kind: UnnumberedKind::Sabm, .. }));
}

fn stepped(lt: &mut LinkThread, now: Instant) {
    while let Some(woke) = lt.poll() {
        assert!(lt.step(woke, now));
    }
}

fn layer3_link() -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    crossbeam_channel::Receiver<switch::FromLink>,
) {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let origin = switch::Origin {
        route: switch::Route::through(vec![]),
        opened: switch::Opened::Inbound(switch::Admitted::NetworkLayer),
    };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(key, test_link_params(), origin, switch::Served::Nobody),
        Instant::now(),
    );
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert!(is_ua(sent(&port_rx, "UA for the SABM").control()));
    (lt, frame_tx, port_rx, netrom_rx)
}

fn calling_n7lem_for_flexnet()
-> (LinkThread, FrameTx, session::Session, crossbeam_channel::Receiver<switch::FromLink>) {
    let (rose_tx, _) = crossbeam_channel::unbounded();
    let (mut lt, frame_tx, _router) = calling_n7lem_for_the_router(rose_tx);
    lt.taps.0.remove(&Owner::Rose);
    let (flexnet_tx, flexnet_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Flexnet, flexnet_tx);
    lt.switch.neighbors_are(Owner::Flexnet, [n7lem()].into());
    let (attachment, flexnet) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Flexnet, attachment));
    (lt, frame_tx, flexnet, flexnet_rx)
}

fn told_flexnet(
    flexnet_rx: &crossbeam_channel::Receiver<switch::FromLink>,
) -> Vec<(LinkKey, CameUp)> {
    let came_up = |from_link| match from_link {
        switch::FromLink::Up(key, how) => (key, how),
        other => panic!("a link up, not {other:?}"),
    };
    flexnet_rx.try_iter().map(came_up).collect()
}

#[test]
fn flexnet_is_told_whether_the_neighbor_called_too_when_a_link_it_placed_comes_up() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");

    let (mut lt, frame_tx, _flexnet, flexnet_rx) = calling_n7lem_for_flexnet();
    n7lem_answers(&mut lt, &frame_tx);
    assert_eq!(told_flexnet(&flexnet_rx), [(key, CameUp::Called)]);

    let (mut lt, frame_tx, _flexnet, flexnet_rx) = calling_n7lem_for_flexnet();
    deliver(&mut lt, &frame_tx, &sabm_frame());
    n7lem_answers(&mut lt, &frame_tx);
    assert_eq!(told_flexnet(&flexnet_rx), [(key, CameUp::Answered)]);
}

#[test]
fn flexnet_is_told_that_a_link_it_is_on_started_over() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let (mut lt, frame_tx, _flexnet, flexnet_rx) = calling_n7lem_for_flexnet();
    n7lem_answers(&mut lt, &frame_tx);
    assert_eq!(told_flexnet(&flexnet_rx), [(key, CameUp::Called)]);
    peer_starts_the_link_over(&mut lt, &frame_tx);
    assert_eq!(told_flexnet(&flexnet_rx), [(key, CameUp::StartedOver)]);
}

#[test]
fn a_link_flexnet_uses_gives_each_layer_its_frames_and_flexnet_only_its_own() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let (mut lt, frame_tx, _flexnet, flexnet_rx) = calling_n7lem_for_flexnet();
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    n7lem_answers(&mut lt, &frame_tx);
    assert_eq!(told_flexnet(&flexnet_rx), [(key, CameUp::Called)]);

    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"netrom"));
    let tapped = next_tapped(&netrom_rx);
    assert_eq!((tapped.key, &tapped.data[..]), (key, &b"netrom"[..]));
    deliver(&mut lt, &frame_tx, &i_frame(1, b"hello"));
    deliver(&mut lt, &frame_tx, &i_frame_with(2, Pid::X25Plp, b"rose"));
    assert!(flexnet_rx.try_recv().is_err());
    assert_eq!(lt.switch.discarded().total(), switch::Discards { count: 1, bytes: 5 });

    deliver(&mut lt, &frame_tx, &i_frame_with(3, Pid::FlexNet, b"flexnet"));
    assert_eq!(&next_tapped(&flexnet_rx).data[..], b"flexnet");
    assert!(netrom_rx.try_recv().is_err());
}

fn called_by_flexnet_neighbor()
-> (LinkThread, FrameTx, session::Session, crossbeam_channel::Receiver<switch::FromLink>) {
    let (mut lt, frame_tx, _port_rx, _netrom_rx) = layer3_link();
    let (flexnet_tx, flexnet_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Flexnet, flexnet_tx);
    let (attachment, flexnet) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Flexnet, attachment));
    (lt, frame_tx, flexnet, flexnet_rx)
}

#[test]
fn flexnet_reads_a_relaxed_neighbors_timing_in_text_that_no_session_holds_and_no_other_text() {
    let (mut lt, frame_tx, _flexnet, flexnet_rx) = called_by_flexnet_neighbor();
    lt.switch.relaxed_flexnet_neighbors_are([n7lem()].into());
    let calls = listening_at_nj7p(&lt);
    deliver(&mut lt, &frame_tx, &i_frame(0, b"1600\r"));
    assert_eq!(&next_tapped(&flexnet_rx).data[..], b"1600\r");
    deliver(&mut lt, &frame_tx, &i_frame(1, b"2  \r"));
    assert_eq!(&next_tapped(&flexnet_rx).data[..], b"2  \r");
    assert!(calls.try_take().is_none());

    deliver(&mut lt, &frame_tx, &i_frame(2, b"3+\r"));
    let mut session = riding(&calls);
    assert_eq!(session.try_recv(), Some(up()));
    assert_eq!(session.try_recv(), Some(under(0xF0, b"3+\r")));
    deliver(&mut lt, &frame_tx, &i_frame(3, b"1600\r"));
    assert_eq!(session.try_recv(), Some(under(0xF0, b"1600\r")));
    assert!(flexnet_rx.try_recv().is_err());
}

#[test]
fn timing_in_the_text_of_any_other_flexnet_neighbor_is_text() {
    let (mut lt, frame_tx, _flexnet, flexnet_rx) = called_by_flexnet_neighbor();
    let calls = listening_at_nj7p(&lt);
    deliver(&mut lt, &frame_tx, &i_frame(0, b"1600\r"));
    let mut session = riding(&calls);
    assert_eq!(session.try_recv(), Some(up()));
    assert_eq!(session.try_recv(), Some(under(0xF0, b"1600\r")));
    assert!(flexnet_rx.try_recv().is_err());
}

#[test]
fn a_relaxed_neighbors_text_is_not_read_for_flexnet_once_flexnet_has_left_the_link() {
    let (mut lt, frame_tx, flexnet, flexnet_rx) = called_by_flexnet_neighbor();
    lt.switch.relaxed_flexnet_neighbors_are([n7lem()].into());
    let calls = listening_at_nj7p(&lt);
    let (attachment, _netrom) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Netrom, attachment));
    drop(flexnet);
    stepped(&mut lt, Instant::now());
    deliver(&mut lt, &frame_tx, &i_frame(0, b"1600\r"));
    let mut session = riding(&calls);
    assert_eq!(session.try_recv(), Some(up()));
    assert_eq!(session.try_recv(), Some(under(0xF0, b"1600\r")));
    assert!(flexnet_rx.try_recv().is_err());
}

fn listening_at_nj7p(lt: &LinkThread) -> crate::listener::Arrivals {
    lt.switch
        .listeners()
        .open(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(id("NJ7P")),
            crate::listener::Ports::Every,
        )
        .1
}

fn riding(calls: &crate::listener::Arrivals) -> session::Session {
    match calls.try_take().expect("the text is offered") {
        crate::listener::Incoming::Link { key, session, rides_link: true, .. } => {
            assert_eq!(key, LinkKey::between(port::num(1), "N7LEM", "NJ7P"));
            session
        }
        _ => panic!("a circuit riding the layer 3 link"),
    }
}

#[test]
fn text_on_a_layer3_link_is_offered_as_a_circuit_riding_it_and_nothing_goes_on_the_air() {
    let (mut lt, frame_tx, port_rx, _netrom_rx) = layer3_link();
    let calls = listening_at_nj7p(&lt);
    assert!(calls.try_take().is_none(), "a layer 3 link is offered to nobody when it comes up");

    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    let mut session = riding(&calls);
    assert_eq!(session.try_recv(), Some(up()));
    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"hello") })
    );
    assert_eq!(controls(&port_rx), vec![]);
    assert!(calls.try_take().is_none(), "offered once");
}

#[test]
fn text_on_a_layer3_link_nobody_listens_for_is_discarded_and_counted_and_the_link_stays() {
    let (mut lt, frame_tx, port_rx, netrom_rx) = layer3_link();

    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    deliver(&mut lt, &frame_tx, &i_frame(1, b"again!"));
    deliver(&mut lt, &frame_tx, &i_frame_with(2, Pid::NetRom, b"nodes"));

    assert_eq!(controls(&port_rx), vec![]);
    assert!(matches!(lt.link, Link::Connected(_)));
    assert_eq!(&next_tapped(&netrom_rx).data[..], b"nodes");
    assert_eq!(lt.switch.discarded().total(), switch::Discards { count: 2, bytes: 11 });
}

#[test]
fn text_on_a_layer3_link_nobody_listens_for_is_offered_once() {
    let (mut lt, frame_tx, _port_rx, _netrom_rx) = layer3_link();
    let log = logged(|| deliver(&mut lt, &frame_tx, &i_frame(0, b"hello")));
    let line = " WARN text arrived and nobody will take a session for it — dropped; \
                the router uses the link port=vhf remote=N7LEM local=NJ7P\n";
    assert_eq!(log, line);
}

#[test]
fn text_that_waited_for_a_session_that_has_gone_is_counted_as_dropped() {
    let (mut lt, _frame_tx, _port_rx, session) = connected_with_session();
    lt.users.get_mut(&Writer::Text).expect("the text circuit").unread.push_back(data_x());
    drop(session);
    let log = logged_at(tracing::Level::DEBUG, || assert!(lt.flush_pending()));
    let line = "DEBUG what the peer sent is dropped: nobody is reading \
                port=vhf remote=N7LEM local=NJ7P\n";
    assert_eq!(log, line);
}

#[test]
fn a_circuit_refused_on_a_layer3_link_leaves_the_link_up_for_layer3() {
    let (mut lt, frame_tx, port_rx, netrom_rx) = layer3_link();
    let calls = listening_at_nj7p(&lt);
    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    drop(riding(&calls));
    lt.process_requests();

    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::NetRom, b"nodes"));
    assert_eq!(controls(&port_rx), vec![]);
    assert!(matches!(lt.link, Link::Connected(_)));
    assert_eq!(&next_tapped(&netrom_rx).data[..], b"nodes");
}

#[test]
fn a_circuit_riding_a_layer3_link_that_hangs_up_closes_and_sends_no_disc() {
    let (mut lt, frame_tx, port_rx, _netrom_rx) = layer3_link();
    let calls = listening_at_nj7p(&lt);
    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    let mut session = riding(&calls);
    assert_eq!(session.try_recv(), Some(up()));
    assert_eq!(
        session.try_recv(),
        Some(Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"hello") })
    );

    session.disconnect().unwrap();
    lt.process_requests();
    assert_eq!(controls(&port_rx), vec![]);
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Local)));
    assert!(matches!(lt.link, Link::Connected(_)));
}

fn shared_link() -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    session::Session,
    session::Session,
) {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    let mut router = next_tapped(&netrom_rx).session.expect("the router's end");
    assert_eq!(router.try_recv(), Some(up()));
    (lt, frame_tx, port_rx, session, router)
}

#[test]
fn a_text_circuit_that_hangs_up_on_a_link_layer3_uses_closes_once_acknowledged_without_disc() {
    let (mut lt, frame_tx, port_rx, mut session, mut router) = shared_link();
    session.send(Pid::NoLayer3, Bytes::from_static(b"bye")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"bye");
    session.disconnect().unwrap();
    lt.process_requests();
    assert_eq!(controls(&port_rx), vec![]);
    assert_eq!(session.try_recv(), None, "the close waits for the peer to take what was written");

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(controls(&port_rx), vec![], "no DISC: layer 3 still uses the link");
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Local)));
    assert_eq!(router.try_recv(), None);
    assert!(matches!(lt.link, Link::Connected(_)));

    drop(router);
    stepped(&mut lt, Instant::now());
    assert_eq!(
        controls(&port_rx),
        vec![ControlField::U {
            kind: UnnumberedKind::Disc,
            poll_final: PollFinal::Poll(Poll::Poll),
        }],
        "neither text nor layer 3 uses the link now"
    );
}

#[test]
fn a_text_circuit_that_goes_from_a_link_layer3_uses_leaves_it_up() {
    let (mut lt, _frame_tx, port_rx, session, mut router) = shared_link();
    drop(session);
    lt.process_requests();
    assert_eq!(controls(&port_rx), vec![]);
    assert_eq!(router.try_recv(), None);
    assert!(matches!(lt.link, Link::Connected(_)));
}

#[test]
fn a_network_layer_that_has_finished_is_closed_and_the_link_stays_up_for_its_text_circuit() {
    let (mut lt, _frame_tx, port_rx, mut session, mut router) = shared_link();
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![]);
    assert_eq!(rest(&mut router), vec![Received::Closed(Closed::Local)]);
    assert_eq!(session.try_recv(), None, "the text circuit is untouched");

    session.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_network_layer_that_has_finished_is_closed_once_the_peer_has_what_it_wrote() {
    let (mut lt, frame_tx, port_rx, mut text, mut router) = shared_link();
    router.send(Pid::NetRom, Bytes::from_static(b"last")).unwrap();
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frame_info(&port_rx), b"last");
    assert_eq!(rest(&mut router), vec![]);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(rest(&mut router), vec![Received::Closed(Closed::Local)]);
    assert_eq!(rest(&mut text), vec![]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn a_network_layer_that_leaves_a_link_text_uses_is_given_up_after_n2_polls_of_a_busy_peer() {
    let (mut lt, frame_tx, port_rx, mut text, mut router) = shared_link();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    router.send(Pid::NetRom, Bytes::from_static(b"last")).unwrap();
    router.disconnect().unwrap();
    step_now(&mut lt);
    stays_busy_for(&mut lt, &frame_tx, 10);
    assert_eq!(rest(&mut router), vec![]);

    t1_runs_out(&mut lt);
    assert_eq!(rest(&mut router), vec![Received::Closed(Closed::Timeout)]);
    assert_eq!(rest(&mut text), vec![]);
    assert_not_released(&lt, &port_rx);
}

#[test]
fn a_network_layer_given_a_link_that_is_not_yet_up_keeps_it() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    let (attachment, mut router) = session::attach();
    let served = Woke::Attach(Ok(switch::Served::Layer3(Owner::Netrom, attachment)));
    assert!(lt.step(served, Instant::now()), "its SABM is still to be read");
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    assert_eq!(rest(&mut router), vec![up()]);
}

#[test]
fn a_link_only_layer3_used_ends_once_it_has_finished_and_what_it_sent_is_acknowledged() {
    let (mut lt, frame_tx, port_rx, session, router) = shared_link();
    drop(session);
    stepped(&mut lt, Instant::now());
    router.send(Pid::NetRom, Bytes::from_static(b"last")).unwrap();
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frame_info(&port_rx), b"last");
    assert_eq!(controls(&port_rx), vec![], "the DISC waits for the acknowledgment");

    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_layer3_frame_either_way_puts_a_link_layer3_had_finished_with_in_use_again() {
    let heard = |lt: &mut LinkThread, frames: &FrameTx| {
        let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
        lt.taps.0.insert(Owner::Netrom, netrom_tx.into());
        stepped(lt, Instant::now());
        deliver(lt, frames, &i_frame_with(1, Pid::NetRom, b"more"));
        next_tapped(&netrom_rx).session.expect("the router's end")
    };
    let sent = |lt: &mut LinkThread, _: &FrameTx| {
        let (attachment, router) = session::attach();
        lt.serve(switch::Served::Layer3(Owner::Netrom, attachment));
        router.send(Pid::NetRom, Bytes::from_static(b"more")).unwrap();
        router
    };
    for again in [&heard as &dyn Fn(&mut LinkThread, &FrameTx) -> session::Session, &sent] {
        let (mut lt, frame_tx, port_rx, session, router) = shared_link();
        router.disconnect().unwrap();
        let mut router = again(&mut lt, &frame_tx);
        stepped(&mut lt, Instant::now());
        drop(session);
        stepped(&mut lt, Instant::now());
        assert!(!controls(&port_rx).contains(&disc()));
        assert!(lt.is_up());
        assert_eq!(rest(&mut router), vec![up()]);
    }
}

#[test]
fn what_a_network_layer_wrote_before_its_end_was_dropped_goes_before_what_its_next_end_writes() {
    let (mut lt, _frame_tx, port_rx, _session, _router) = shared_link();
    let (attachment, rose) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Rose, attachment));
    rose.send(Pid::X25Plp, Bytes::from_static(b"clear 1 ")).unwrap();
    rose.send(Pid::X25Plp, Bytes::from_static(b"clear 2 ")).unwrap();
    drop(rose);
    let (attachment, mut rebuilt) = session::attach();
    let served = Woke::Attach(Ok(switch::Served::Layer3(Owner::Rose, attachment)));
    assert!(lt.step(served, Instant::now()));
    assert_eq!(rest(&mut rebuilt), vec![up()]);
    rebuilt.send(Pid::X25Plp, Bytes::from_static(b"restart")).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frame_info(&port_rx), b"clear 1 clear 2 restart");
}

fn new_link(mgmt_rx: &crossbeam_channel::Receiver<switch::Command>) -> Option<switch::Born> {
    mgmt_rx.try_iter().find_map(|command| match command {
        switch::Command::NewLink(born) => Some(born),
        _ => None,
    })
}

#[test]
fn a_call_for_a_link_whose_disc_is_out_waits_for_the_answer_and_is_placed_on_a_new_link() {
    let (mut lt, frame_tx, port_rx, mgmt_rx) = test_link_thread();
    let (attach_tx, attach_rx) = crossbeam_channel::bounded(4);
    lt.inbox.attach = attach_rx;
    let (attachment, first) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Netrom, attachment));
    deliver(&mut lt, &frame_tx, &sabm_frame());
    first.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert!(controls(&port_rx).contains(&disc()));

    let (attachment, mut again) = session::attach();
    assert!(attach_tx.send(switch::Served::Layer3(Owner::Netrom, attachment)).is_ok());
    stepped(&mut lt, Instant::now());
    assert!(new_link(&mgmt_rx).is_none(), "the DISC is not answered yet");
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    frame_tx.send(&ua).unwrap();
    let woke = lt.poll().expect("the UA wakes the link");
    assert!(!lt.step(woke, Instant::now()), "the link is finished");

    let born = new_link(&mgmt_rx).expect("a link placed");
    assert_eq!(born.key, lt.key);
    assert!(matches!(*born.served, switch::Served::Layer3(Owner::Netrom, _)));
    assert_eq!(rest(&mut again), vec![], "it waits for the new link");
}

#[test]
fn a_link_one_network_layer_has_finished_with_stays_up_for_the_other() {
    let (mut lt, _frame_tx, port_rx, session, router) = shared_link();
    let (attachment, rose) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Rose, attachment));
    drop(session);
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![]);

    rose.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_link_its_last_network_layer_goes_from_waits_for_the_answer_to_its_disc() {
    let (mut lt, frame_tx, port_rx, session, router) = shared_link();
    drop(session);
    stepped(&mut lt, Instant::now());
    let _ = controls(&port_rx);

    drop(router);
    let woke = lt.wait(Duration::ZERO);
    assert!(matches!(woke, Woke::Asked(Writer::Layer3(Owner::Netrom), Err(_))));
    assert!(lt.step(woke, Instant::now()), "the link waits for the answer to its DISC");
    assert_eq!(controls(&port_rx), vec![disc()]);
    t1_runs_out(&mut lt);
    assert_eq!(controls(&port_rx), vec![disc()]);

    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert!(lt.finished());
}

fn rose_finishes_with_a_link_the_router_has_gone_from()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, session, router) = shared_link();
    let (attachment, mut rose) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Rose, attachment));
    assert_eq!(rest(&mut rose), vec![up()]);
    drop((session, router));
    stepped(&mut lt, Instant::now());
    assert_not_released(&lt, &port_rx);

    rose.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert_eq!(rest(&mut rose), vec![]);
    (lt, frame_tx, port_rx, rose)
}

#[test]
fn a_link_its_last_network_layer_has_finished_with_sends_disc_again_and_closes_it_at_the_ua() {
    let (mut lt, frame_tx, port_rx, mut rose) =
        rose_finishes_with_a_link_the_router_has_gone_from();
    t1_runs_out(&mut lt);
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert_eq!(rest(&mut rose), vec![]);

    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(rest(&mut rose), vec![Received::Closed(Closed::Local)]);
    assert!(lt.finished());
}

#[test]
fn a_link_its_last_network_layer_has_finished_with_is_given_up_after_n2_more_discs() {
    let (mut lt, _frame_tx, port_rx, mut rose) =
        rose_finishes_with_a_link_the_router_has_gone_from();
    for _ in 0..10 {
        t1_runs_out(&mut lt);
        assert_eq!(controls(&port_rx), vec![disc()]);
    }
    assert_eq!(rest(&mut rose), vec![]);
    let due = lt.timing.timers.at(TimerId::T1).expect("T1 runs");
    assert!(!lt.step(Woke::Timeout, due), "the link is finished");
    assert_eq!(controls(&port_rx), vec![]);
    assert_eq!(rest(&mut rose), vec![Received::Closed(Closed::Timeout)]);
}

#[test]
fn a_link_accepted_for_layer3_ends_once_layer3_has_finished_with_it() {
    let (mut lt, frame_tx, port_rx, netrom_rx) = layer3_link();
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    let mut router = next_tapped(&netrom_rx).session.expect("the router's end");
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert_eq!(rest(&mut router), vec![up()]);
    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(rest(&mut router), vec![Received::Closed(Closed::Local)]);
}

#[test]
fn a_link_accepted_for_layer3_that_layer3_has_finished_with_ends_with_its_text_circuit() {
    let (mut lt, frame_tx, port_rx, netrom_rx) = layer3_link();
    let calls = listening_at_nj7p(&lt);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    let mut router = next_tapped(&netrom_rx).session.expect("the router's end");
    deliver(&mut lt, &frame_tx, &i_frame(1, b"hello"));
    let text = riding(&calls);
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(rest(&mut router), vec![up(), Received::Closed(Closed::Local)]);
    assert_eq!(controls(&port_rx), vec![]);

    text.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_link_accepted_for_layer3_outlasts_a_text_circuit_that_was_on_it_before_layer3() {
    let (mut lt, frame_tx, port_rx, netrom_rx) = layer3_link();
    let calls = listening_at_nj7p(&lt);
    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    let mut text = riding(&calls);
    text.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(rest(&mut text).last(), Some(&Received::Closed(Closed::Local)));
    assert_eq!(controls(&port_rx), vec![]);

    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::NetRom, b"nodes"));
    let router = next_tapped(&netrom_rx).session.expect("the router's end");
    assert_eq!(controls(&port_rx), vec![]);
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn the_far_ends_disc_ends_the_text_circuit_and_layer3_on_a_shared_link() {
    let (mut lt, frame_tx, port_rx, mut session, mut router) = shared_link();
    deliver(&mut lt, &frame_tx, &disc_frame());
    assert_eq!(controls(&port_rx).into_iter().filter(|c| is_ua(*c)).count(), 1);
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Normal)));
    assert_eq!(router.try_recv(), Some(Received::Closed(Closed::Normal)));
}

use crate::session::Ask;
use std::num::NonZeroU8;
use urf::packet::wire::Bounded;

fn answered(lt: &mut LinkThread, ask: Ask<Setting>) -> Option<Setting> {
    let (tuning, mut replied) = session::Tuning::new(ask);
    lt.handle_request(session::Request::Ax25(tuning), Writer::Text);
    replied.try_recv().expect("every option asked about is answered")
}

#[test]
fn an_option_set_on_a_link_is_answered_with_what_is_in_effect() {
    let (mut lt, _frame_tx, _port_rx, _session) = connected_with_session();
    let secs = Duration::from_secs;
    let window = |k| Setting::Window(Bounded::new(k).unwrap());
    let paclen = |n| Setting::Paclen(Bounded::new(n).unwrap());
    let n2 = Setting::N2(urf::ax25::N2::new(5).unwrap());
    let t1 = Setting::T1(urf::ax25::T1::new(secs(20)).unwrap());
    for (asked, in_effect) in [
        (window(2), window(2)),
        (window(7), window(4)),
        (paclen(64), paclen(64)),
        (paclen(1000), paclen(256)),
        (n2.clone(), n2),
        (t1.clone(), t1),
        (Setting::T2(secs(25)), Setting::T2(secs(20))),
        (Setting::T3(None), Setting::T3(None)),
        (Setting::Idle(Some(secs(9))), Setting::Idle(Some(secs(9)))),
        (Setting::Version(urf::ax25::wire::Version::V2_2), Setting::Version(V2_0)),
        (Setting::N1(Bounded::new(64).unwrap()), Setting::N1(Bounded::new(256).unwrap())),
        (Setting::Compression(true), Setting::Compression(false)),
    ] {
        let name = urf::packet::wire::Setting::name(&asked);
        assert_eq!(answered(&mut lt, Ask::Set(asked)), Some(in_effect.clone()));
        assert_eq!(answered(&mut lt, Ask::Get(name)), Some(in_effect));
    }
    assert_eq!(answered(&mut lt, Ask::Get(OptionName::Pid)), None);
}

#[test]
fn a_window_and_a_paclen_set_on_a_link_are_in_its_figures_when_the_answer_comes() {
    let (mut lt, _frame_tx, _port_rx, session) = connected_with_session();
    let window = Setting::Window(Bounded::new(3).unwrap());
    assert_eq!(answered(&mut lt, Ask::Set(window.clone())), Some(window));
    assert_eq!(session.figures().sending.window, NonZeroU8::new(3));
    assert_eq!(session.figures().paclen, Bounded::new(256));
    let paclen = Setting::Paclen(Bounded::new(100).unwrap());
    assert_eq!(answered(&mut lt, Ask::Set(paclen.clone())), Some(paclen));
    assert_eq!(session.figures().paclen, Bounded::new(100));
}

#[test]
fn a_window_set_on_a_link_stays_in_its_figures_while_the_link_goes_down() {
    let (mut lt, frame_tx, _port_rx, session) = connected_with_session();
    let _ = answered(&mut lt, Ask::Set(Setting::Window(Bounded::new(3).unwrap())));
    session.disconnect().unwrap();
    lt.process_requests();
    stepped(&mut lt, Instant::now());
    assert_eq!(
        session.figures().sending.window,
        NonZeroU8::new(3),
        "DISC is sent and not answered"
    );

    frame_tx
        .send(&Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final))
        .unwrap();
    let woke = lt.poll().expect("the UA");
    let _ = lt.step(woke, Instant::now());
    assert_eq!(session.figures().sending.window, NonZeroU8::new(3), "the link is down");
}

const V2_0: urf::ax25::wire::Version = urf::ax25::wire::Version::V2_0;

#[test]
fn a_paclen_cuts_what_is_written_after_it_and_not_before() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod8, false);
    session.send(Pid::NoLayer3, Bytes::from_static(b"before")).unwrap();
    let shorter = Ask::Set(Setting::Paclen(Bounded::new(2).unwrap()));
    let mut set = std::pin::pin!(session.tune(shorter));
    assert!(futures_util::FutureExt::now_or_never(&mut set).is_none());
    session.send(Pid::NoLayer3, Bytes::from_static(b"after")).unwrap();
    lt.process_requests();
    let sent: Vec<_> = i_frames(&port_rx, Modulus::Mod8).into_iter().map(|(_, d)| d).collect();
    assert_eq!(sent, [&b"before"[..], b"af", b"te", b"r"].map(Bytes::from_static));
}

fn cut_at_160() -> LinkParams {
    LinkParams { paclen: NonZeroU16::new(160).unwrap().into(), ..test_link_params() }
}

#[test]
fn text_goes_in_pieces_of_the_links_paclen_when_its_writer_asked_for_none() {
    let (mut lt, _frame_tx, port_rx, mut session) = connected_with_session_speaking(cut_at_160());
    let up = session::Effective { paclen: 160, ..v20() };
    assert_eq!(session.try_recv(), Some(up_with(up)));
    let in_force = answered(&mut lt, Ask::Get(OptionName::Paclen));
    assert_eq!(in_force, Some(Setting::Paclen(Bounded::new(160).unwrap())));
    let text = counted_lines(300);
    session.send(Pid::NoLayer3, text.clone()).unwrap();
    lt.process_requests();
    assert_eq!(
        i_frames(&port_rx, Modulus::Mod8),
        [(Pid::NoLayer3, text.slice(..160)), (Pid::NoLayer3, text.slice(160..))]
    );
}

#[test]
fn a_writer_that_asks_for_a_longer_paclen_than_the_links_has_the_links() {
    let (mut lt, _frame_tx, port_rx, session) = connected_with_session_speaking(cut_at_160());
    let paclen = |n| Setting::Paclen(Bounded::new(n).unwrap());
    assert_eq!(answered(&mut lt, Ask::Set(paclen(100))), Some(paclen(100)));
    assert_eq!(answered(&mut lt, Ask::Set(paclen(200))), Some(paclen(160)));
    let text = counted_lines(300);
    session.send(Pid::NoLayer3, text.clone()).unwrap();
    lt.process_requests();
    assert_eq!(
        i_frames(&port_rx, Modulus::Mod8),
        [(Pid::NoLayer3, text.slice(..160)), (Pid::NoLayer3, text.slice(160..))]
    );
}

#[test]
fn a_packet_under_another_pid_goes_whole_up_to_n1_whatever_the_links_paclen() {
    let (mut lt, _frame_tx, port_rx, session) = connected_with_every_pid(cut_at_160());
    let packet = counted_lines(256);
    session.send(Pid::from(0xCC), packet.clone()).unwrap();
    lt.process_requests();
    assert_eq!(i_frames_of(&port_rx), [(Pid::from(0xCC), packet)]);
}

#[test]
fn a_layer_3_packet_goes_whole_up_to_n1_whatever_the_links_paclen() {
    let mut link = Layer3::beside_text_speaking(cut_at_160());
    let packet = counted_lines(256);
    link.writes(Owner::Netrom, &packet);
    assert_eq!(link.sent(), [(Pid::NetRom, packet)]);
}

#[test]
fn a_layer_3_packet_longer_than_the_links_paclen_goes_in_segments_of_it_where_the_link_segments() {
    let params = LinkParams { segment_unnegotiated: true, ..cut_at_160() };
    let mut link = Layer3::beside_text_speaking(params);
    let packet = counted_lines(256);
    link.writes(Owner::Rose, &packet);
    let segments = [segment(&[0x81, 0x01], &packet[..158]), segment(&[0x00], &packet[158..])];
    assert_eq!(link.sent(), segments);
}

#[test]
fn a_packet_longer_than_paclen_is_segmented_on_a_v22_link_and_arrives_whole() {
    for (length, longest) in [(100, 10), (5000, 41), (32_639, 256)] {
        let (mut lt, _frame_tx, _port_rx, _session) = connected_at(Modulus::Mod128, false);
        let data = Bytes::from(vec![b'x'; length]);
        let paclen = Setting::Paclen(Bounded::new(10).unwrap());
        assert_eq!(answered(&mut lt, Ask::Set(paclen.clone())), Some(paclen));
        let written = Written {
            by: Writer::Text,
            user: Number(1),
            pid: Pid::NoLayer3,
            data: data.clone(),
            writes: 1,
            paclen: lt.paclen_asked(Writer::Text),
            _slot: None,
        };
        let pieces = lt.cut(&written).expect("a packet the link takes");
        assert_eq!(pieces.iter().map(|(_, piece)| piece.len()).max(), Some(longest));
        let mut far = SegmentSession::new();
        let whole = pieces.into_iter().map(|(pid, piece)| far.reassemble_inbound(pid, piece));
        assert_eq!(whole.last(), Some(ReassembleResult::Reassembled(Pid::NoLayer3, data)));
    }
}

#[test]
fn a_narrower_window_bounds_what_is_out_and_a_wider_one_lets_the_rest_go() {
    let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod8, false);
    let window = |k| Ask::Set(Setting::Window(Bounded::new(k).unwrap()));
    let _ = answered(&mut lt, window(1));
    for data in [&b"a"[..], b"b"] {
        session.send(Pid::NoLayer3, Bytes::from_static(data)).unwrap();
    }
    lt.process_requests();
    assert_eq!(i_frames(&port_rx, Modulus::Mod8).len(), 1);
    let _ = answered(&mut lt, window(4));
    lt.process_requests();
    assert_eq!(i_frames(&port_rx, Modulus::Mod8).len(), 1);
}

#[test]
fn an_idle_time_set_on_a_link_runs_from_when_it_was_set() {
    let (mut lt, _frame_tx, port_rx, _session) = connected_with_session();
    let set_at = Instant::now() + Duration::from_secs(300);
    lt.timing.now = set_at;
    let _ = answered(&mut lt, Ask::Set(Setting::Idle(Some(Duration::from_secs(10)))));
    lt.reap_if_idle_at(set_at + Duration::from_secs(9));
    assert_eq!(controls(&port_rx), vec![]);
    lt.reap_if_idle_at(set_at + Duration::from_secs(10));
    let disc = |c: &ControlField| matches!(c, ControlField::U { kind: UnnumberedKind::Disc, .. });
    assert!(controls(&port_rx).iter().any(disc));
}

#[test]
fn a_circuit_riding_a_layer3_link_does_not_inherit_the_paclen_of_the_one_before_it() {
    let (mut lt, frame_tx, _port_rx, _netrom_rx) = layer3_link();
    let calls = listening_at_nj7p(&lt);
    let paclen = |n| Setting::Paclen(Bounded::new(n).unwrap());
    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    let first = riding(&calls);
    assert_eq!(answered(&mut lt, Ask::Set(paclen(64))), Some(paclen(64)));
    first.disconnect().unwrap();
    lt.process_requests();
    deliver(&mut lt, &frame_tx, &i_frame(1, b"again"));
    let _second = riding(&calls);
    assert_eq!(answered(&mut lt, Ask::Get(OptionName::Paclen)), Some(paclen(256)));
}

#[test]
fn what_is_sent_again_is_counted_against_the_station_it_goes_to_next() {
    let (mut lt, frame_tx, port_rx, session) = connected_with_session();
    let now = Instant::now();
    let reception = urf::packet::link::Reception {
        mode: None,
        level: 0.5,
        noise_floor: 0.1,
        snr_db: 14.0,
        corrected: None,
    };
    lt.switch.route_frame_at(lt.key.port, &i_frame(0, b"x").encode(), Some(reception), now);
    let (_reader, writer) = session.split();
    for piece in [b"a", b"b"] {
        writer.send(Pid::NoLayer3, Bytes::from_static(piece)).unwrap();
    }
    lt.process_requests();
    assert_eq!(i_frames_of(&port_rx).len(), 2);
    let retransmissions = |lt: &LinkThread| {
        let observed = lt.switch.mac(lt.key.port).unwrap().observed(now);
        observed[&id("N7LEM")].conditions.unwrap().retransmissions
    };
    assert_eq!(retransmissions(&lt), 0);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rej, 0));
    assert_eq!(i_frames_of(&port_rx).len(), 2);
    assert_eq!(retransmissions(&lt), 2);
}

const T2: Duration = Duration::from_millis(500);
const T3: Duration = Duration::from_secs(180);

fn with_a_t1_of_3_s() -> LinkParams {
    LinkParams { baud_rate: NonZeroU32::new(9600).unwrap(), ..test_link_params() }
}

#[test]
fn a_session_is_given_the_timers_that_run_on_its_link_and_the_tries_of_what_awaits_an_answer() {
    let (mut lt, frame_tx, _port_rx, session) = connected_with_session_speaking(with_a_t1_of_3_s());
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let given = || match session.figures().call {
        Some(Call::Ax25(call)) => call,
        other => panic!("an AX.25 link's timers, not {other:?}"),
    };

    frame_tx.send(&i_frame(0, b"hello")).unwrap();
    stepped(&mut lt, start);
    let idle = Some(start + KILL_TIMEOUT);
    let heard = Ax25Call { t1: None, t2: Some(start + T2), t3: Some(start + T3), idle, tries: 0 };
    assert_eq!(given(), heard);

    assert!(lt.step(Woke::Timeout, start + T2));
    assert_eq!(given(), Ax25Call { t2: None, ..heard });

    session.send(Pid::NoLayer3, Bytes::from_static(b"one")).unwrap();
    stepped(&mut lt, after(1));
    let idle = Some(after(1) + KILL_TIMEOUT);
    let sent = Ax25Call { t1: Some(after(4)), t2: None, t3: None, idle, tries: 1 };
    assert_eq!(given(), sent);

    assert!(lt.step(Woke::Timeout, after(4)));
    assert_eq!(given(), Ax25Call { t1: Some(after(7)), tries: 2, ..sent });
    assert!(lt.step(Woke::Timeout, after(7)));
    assert_eq!(given(), Ax25Call { t1: Some(after(10)), tries: 3, ..sent });

    let nr = Seq::new(1, Modulus::Mod8).unwrap();
    let answer = Frame::response_s(id("NJ7P"), id("N7LEM"), SupervisoryKind::Rr, nr, Final::Final);
    frame_tx.send(&answer).unwrap();
    stepped(&mut lt, after(8));
    let quiet = Ax25Call { t1: None, t2: None, t3: Some(after(8) + T3), idle, tries: 0 };
    assert_eq!(given(), quiet);
}

#[test]
fn a_link_with_no_idle_timeout_gives_its_session_no_idle_timer() {
    let (mut lt, frame_tx, _port_rx, session) = connected_with_session();
    assert_eq!(answered(&mut lt, Ask::Set(Setting::Idle(None))), Some(Setting::Idle(None)));
    let start = Instant::now();
    frame_tx.send(&i_frame(0, b"hello")).unwrap();
    stepped(&mut lt, start);
    let call =
        Ax25Call { t1: None, t2: Some(start + T2), t3: Some(start + T3), idle: None, tries: 0 };
    assert_eq!(session.figures().call, Some(Call::Ax25(call)));
}

#[test]
fn a_session_is_given_the_figures_of_its_link() {
    use urf::packet::calls::SequenceNumbers;

    use crate::session::{Figures, Frames, Sending};
    let (mut lt, frame_tx, _port_rx, mut session) =
        connected_with_session_speaking(with_a_t1_of_3_s());
    assert_eq!(session.try_recv(), Some(up()));
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let window = NonZeroU8::new(4);

    frame_tx.send(&i_frame(0, b"hello")).unwrap();
    stepped(&mut lt, start);
    session.send(Pid::NoLayer3, Bytes::from_static(b"one")).unwrap();
    session.send(Pid::NoLayer3, Bytes::from_static(b"two")).unwrap();
    stepped(&mut lt, start);
    let both_out = Figures {
        taken: 2,
        acknowledged: 0,
        frames: Frames { sent: 3, again: 0, received: 2, rejects: 0, heard: Some(start) },
        sending: Sending {
            round_trip: None,
            window,
            unsent: 0,
            unacknowledged: 2,
            sequence: SequenceNumbers { send: 2, receive: 1, acknowledged: 0 },
        },
        link: Some(v20()),
        paclen: Bounded::new(256),
        effective_packet_size: Bounded::new(256),
        call: Some(Call::Ax25(Ax25Call {
            t1: Some(after(3)),
            t2: Some(start + T2),
            t3: None,
            idle: Some(start + KILL_TIMEOUT),
            tries: 1,
        })),
        through: None,
        resets: 0,
        closed: None,
    };
    assert_eq!(session.figures(), both_out);

    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    stepped(&mut lt, after(3));
    let round_trip = Some(Duration::from_secs(3));
    let one_acknowledged = Figures {
        acknowledged: 1,
        frames: Frames { received: 3, heard: Some(after(3)), ..both_out.frames },
        sending: Sending {
            round_trip,
            unacknowledged: 1,
            sequence: SequenceNumbers { send: 2, receive: 1, acknowledged: 1 },
            ..both_out.sending
        },
        call: Some(Call::Ax25(Ax25Call {
            t1: Some(after(6)),
            t2: Some(start + T2),
            t3: None,
            idle: Some(start + KILL_TIMEOUT),
            tries: 1,
        })),
        ..both_out
    };
    assert_eq!(session.figures(), one_acknowledged);

    frame_tx.send(&peer_says(SupervisoryKind::Rej, 1)).unwrap();
    let seq = |n| Seq::new(n, Modulus::Mod8).unwrap();
    let ahead = Frame::command_i(
        id("NJ7P"),
        id("N7LEM"),
        seq(2),
        seq(1),
        Poll::NoPoll,
        Pid::NoLayer3,
        Bytes::from_static(b"ahead"),
    );
    frame_tx.send(&ahead).unwrap();
    stepped(&mut lt, after(4));
    let frames = Frames { sent: 5, again: 1, received: 5, rejects: 1, heard: Some(after(4)) };
    let call = Some(Call::Ax25(Ax25Call {
        t1: Some(after(13)),
        t2: Some(start + T2),
        t3: None,
        idle: Some(start + KILL_TIMEOUT),
        tries: 1,
    }));
    assert_eq!(session.figures(), Figures { frames, call, ..one_acknowledged });

    frame_tx.send(&peer_says(SupervisoryKind::Rnr, 2)).unwrap();
    stepped(&mut lt, after(5));
    session.send(Pid::NoLayer3, Bytes::from_static(b"three")).unwrap();
    stepped(&mut lt, after(5));
    let waiting = session.figures();
    assert_eq!((waiting.taken, waiting.sending.unsent, waiting.sending.unacknowledged), (3, 1, 0));
}

#[test]
fn the_figures_of_a_text_circuit_count_the_reset_that_took_its_unacknowledged_text() {
    let (mut lt, frame_tx, _port_rx, [text, circuit]) = beside_a_pid_circuit();
    let now = Instant::now();
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 0)).unwrap();
    stepped(&mut lt, now);
    text.send(Pid::NoLayer3, Bytes::from_static(b"one")).unwrap();
    stepped(&mut lt, now);
    let before = text.figures();
    assert_eq!((before.taken, before.sending.unacknowledged, before.resets), (1, 1, 0));

    frame_tx.send(&sabm_frame()).unwrap();
    stepped(&mut lt, now);
    let after = text.figures();
    assert_eq!((after.taken, after.sending.unacknowledged, after.resets), (1, 0, 1));
    assert_eq!(circuit.figures().resets, 0);
}

#[test]
fn text_is_unacknowledged_until_a_link_started_over_after_a_frmr_is_up_again() {
    let (mut lt, frame_tx, _port_rx, session) = connected_with_session();
    let now = Instant::now();
    session.send(Pid::NoLayer3, Bytes::from_static(b"taken")).unwrap();
    stepped(&mut lt, now);
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    stepped(&mut lt, now);
    session.send(Pid::NoLayer3, Bytes::from_static(b"lost")).unwrap();
    stepped(&mut lt, now);
    let told = || {
        let figures = session.figures();
        (figures.sending.unacknowledged, figures.resets)
    };
    assert_eq!(told(), (1, 0));

    let response = |kind| Frame::response_u(id("NJ7P"), id("N7LEM"), kind, Final::Final);
    frame_tx.send(&response(Unnumbered::Frmr)).unwrap();
    stepped(&mut lt, now);
    assert!(!lt.is_up());
    assert_eq!(told(), (1, 0));

    frame_tx.send(&response(Unnumbered::Ua)).unwrap();
    stepped(&mut lt, now);
    assert_eq!(told(), (0, 1));
}

#[test]
fn a_text_circuit_that_follows_another_on_a_link_has_none_of_its_resets() {
    let (mut lt, frame_tx, _port_rx, text, _rose) = link_rose_and_text_use();
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Rose, rose_tx);
    let now = Instant::now();
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 0)).unwrap();
    stepped(&mut lt, now);
    frame_tx.send(&sabm_frame()).unwrap();
    stepped(&mut lt, now);
    let _rose = rose_begins_again(&rose_rx);
    assert_eq!(text.figures().resets, 1);
    drop(text);
    stepped(&mut lt, now);
    let (attachment, later) = session::attach();
    lt.attach(attachment, None);
    later.send(Pid::NoLayer3, Bytes::from_static(b"two")).unwrap();
    stepped(&mut lt, now);
    assert_eq!((later.figures().taken, later.figures().resets), (1, 0));
}

#[test]
fn the_figures_a_session_ends_with_count_the_frame_that_ended_it() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let now = Instant::now();
    frame_tx.send(&disc_frame()).unwrap();
    let woke = lt.poll().expect("the DISC");
    let _ = lt.step(woke, now);
    assert_eq!(session.try_recv(), Some(Received::Closed(session::Closed::Normal)));
    let after = session.figures().frames;
    assert_eq!((after.sent, after.received, after.heard), (2, 2, Some(now)));
}

#[test]
fn a_reject_is_a_rej_or_an_srej() {
    let control = |kind| peer_says(kind, 0).control();
    for (kind, reject) in [
        (SupervisoryKind::Rr, false),
        (SupervisoryKind::Rnr, false),
        (SupervisoryKind::Rej, true),
        (SupervisoryKind::Srej, true),
    ] {
        assert_eq!(rejects(control(kind)), reject, "{kind:?}");
    }
    assert!(!rejects(sabm_frame().control()));
}

#[test]
fn a_call_placed_on_a_link_that_served_another_has_figures_of_its_own() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let (attachment, session) = session::attach();
    let lifetime = Duration::from_millis(450);
    let start = Instant::now();
    let link_params =
        LinkParams { version: Version::V20, frame_lifetime: Some(lifetime), ..test_link_params() };
    let origin = switch::Origin {
        route: switch::Route::through(std::vec![]),
        opened: switch::Opened::Outbound,
    };
    let (mut lt, frame_tx, _port_rx, _mgmt_rx) = link_thread_of(
        born(key, link_params, origin, switch::Served::Session(attachment, None)),
        start,
    );
    let refusal = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Dm, Final::Final);
    frame_tx.send(&refusal).unwrap();
    stepped(&mut lt, start);
    let counted = |session: &session::Session| {
        let session::Frames { sent, received, .. } = session.figures().frames;
        (sent, received)
    };
    assert_eq!(counted(&session), (1, 1));

    let (attachment, again) = session::attach();
    lt.serve(switch::Served::Session(attachment, None));
    assert!(lt.step(Woke::Timeout, start + lifetime * 2));
    assert_eq!(counted(&again), (1, 0));
}

fn ip() -> ClientPid {
    ClientPid::try_from(0xCC).unwrap()
}

fn listing_at_nj7p(lt: &LinkThread, pids: &[u8]) -> crate::listener::Arrivals {
    let takes = crate::listener::Takes::Only(crate::listener::Listing {
        octets: pids.iter().copied().collect(),
        peers: vec![],
    });
    lt.switch
        .listeners()
        .open_taking(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(id("NJ7P")),
            crate::listener::Ports::Every,
            takes,
        )
        .1
}

fn rung_under(calls: &crate::listener::Arrivals) -> (ClientPid, session::Session) {
    match calls.try_take().expect("a call rings") {
        crate::listener::Incoming::Link { key, session, pid, rides_link: true, .. } => {
            assert_eq!(key, LinkKey::between(port::num(1), "N7LEM", "NJ7P"));
            (pid, session)
        }
        _ => panic!("a call riding the link"),
    }
}

fn ip_data(data: &'static [u8]) -> Received {
    Received::Data { pid: Pid::from(0xCC), data: Bytes::from_static(data) }
}

fn step_now(lt: &mut LinkThread) {
    let woke = lt.wait(Duration::ZERO);
    assert!(lt.step(woke, Instant::now()));
}

#[test]
fn a_frame_under_a_listed_pid_rings_the_endpoint_that_lists_it() {
    let (mut lt, frame_tx, _port_rx, mut text) = connected_with_session();
    assert_eq!(text.try_recv(), Some(up()));
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    let (pid, _circuit) = rung_under(&calls);
    assert_eq!(pid, ip());
    assert_eq!(text.try_recv(), None);
}

#[test]
fn the_frame_that_rang_is_the_first_the_circuit_delivers() {
    let (mut lt, frame_tx, _port_rx, _text) = connected_with_session();
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    let (_, mut circuit) = rung_under(&calls);
    assert_eq!(circuit.try_recv(), Some(up()));
    assert_eq!(circuit.try_recv(), Some(ip_data(b"ip")));
}

#[test]
fn text_and_a_pid_circuit_share_a_link() {
    let (mut lt, frame_tx, _port_rx, mut text) = connected_with_session();
    assert_eq!(text.try_recv(), Some(up()));
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame(0, b"hi"));
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::from(0xCC), b"ip"));
    deliver(&mut lt, &frame_tx, &i_frame(2, b"yo"));
    let (_, mut circuit) = rung_under(&calls);
    let text_data = |data| Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(data) };
    assert_eq!(text.try_recv(), Some(text_data(b"hi")));
    assert_eq!(text.try_recv(), Some(text_data(b"yo")));
    assert_eq!(text.try_recv(), None);
    assert_eq!(circuit.try_recv(), Some(up()));
    assert_eq!(circuit.try_recv(), Some(ip_data(b"ip")));
    assert_eq!(circuit.try_recv(), None);
}

#[test]
fn a_frame_under_a_pid_nobody_lists_rings_no_endpoint_that_lists_none() {
    let (mut lt, frame_tx, _port_rx, mut text) = connected_with_session();
    assert_eq!(text.try_recv(), Some(up()));
    let calls = listening_at_nj7p(&lt);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    assert!(calls.try_take().is_none());
    assert_eq!(text.try_recv(), None);
}

#[test]
fn a_full_pid_circuit_drops_frames_and_the_peer_hears_no_rnr() {
    let (mut lt, frame_tx, port_rx, _text) = connected_with_session();
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    for n in 0..UP_CAPACITY + 2 {
        let info: &[u8] = &[n as u8];
        deliver(&mut lt, &frame_tx, &i_frame_with((n % 8) as u8, Pid::from(0xCC), info));
    }
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(1));
    let sent = controls(&port_rx);
    assert!(sent.iter().all(|control| *control != rnr(((UP_CAPACITY + 2) % 8) as u8)), "{sent:?}");
    assert_eq!(sent.last(), Some(&rr(((UP_CAPACITY + 2) % 8) as u8)));
    let (_, mut circuit) = rung_under(&calls);
    assert_eq!(circuit.try_recv(), Some(up()));
    let delivered: Vec<_> = std::iter::from_fn(|| circuit.try_recv()).collect();
    let expected: Vec<_> = (0..UP_CAPACITY - 1)
        .map(|n| Received::Data { pid: Pid::from(0xCC), data: Bytes::copy_from_slice(&[n as u8]) })
        .collect();
    assert_eq!(delivered, expected);
}

#[test]
fn what_a_pid_circuit_writes_goes_out_under_its_pid() {
    let (mut lt, frame_tx, port_rx, _text) = connected_with_session();
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    let (_, circuit) = rung_under(&calls);
    let (_reader, writer) = circuit.split();
    let _ = controls(&port_rx);
    writer.try_send(Pid::NoLayer3, Bytes::from_static(b"reply")).unwrap();
    step_now(&mut lt);
    let frame = sent(&port_rx, "the reply");
    assert_eq!((frame.pid(), &frame.info()[..]), (Some(Pid::from(0xCC)), &b"reply"[..]));
}

#[test]
fn a_pid_circuits_write_past_n1_goes_out_in_segments_on_a_segmenting_v20_link() {
    let (mut lt, frame_tx, port_rx, _text) =
        connected_with_session_speaking(segmenting_unnegotiated());
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    let (_, circuit) = rung_under(&calls);
    let (_reader, writer) = circuit.split();
    let _ = controls(&port_rx);
    let packet: Vec<u8> = (0..300).map(|n| n as u8).collect();
    writer.try_send(Pid::NoLayer3, Bytes::from(packet.clone())).unwrap();
    step_now(&mut lt);
    let first = sent(&port_rx, "the first segment");
    let second = sent(&port_rx, "the second segment");
    assert_eq!(
        (first.pid(), first.info().to_vec()),
        (Some(Pid::SegmentationFragment), [&[0x81, 0xCC][..], &packet[..254]].concat())
    );
    assert_eq!(
        (second.pid(), second.info().to_vec()),
        (Some(Pid::SegmentationFragment), [&[0x00][..], &packet[254..]].concat())
    );
}

#[test]
fn a_frame_under_a_second_listed_pid_rings_on_a_link_this_station_placed() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let link_params = LinkParams { version: Version::V20, ..test_link_params() };
    let origin = switch::Origin {
        route: switch::Route::through(std::vec![]),
        opened: switch::Opened::Outbound,
    };
    let (attachment, _first) = session::attach();
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(key, link_params, origin, switch::Served::Session(attachment, None)),
        Instant::now(),
    );
    let calls = listing_at_nj7p(&lt, &[0xCC, 0xCD]);
    sent(&port_rx, "the SABM");
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCD), b"arp"));
    let (pid, _circuit) = rung_under(&calls);
    assert_eq!(pid, ClientPid::try_from(0xCD).unwrap());
}

#[test]
fn a_segmented_packet_under_a_listed_pid_arrives_whole_on_a_segmenting_link() {
    let (mut lt, frame_tx, _port_rx, mut text) =
        connected_with_session_speaking(segmenting_unnegotiated());
    assert_eq!(text.try_recv(), Some(segmenting_up()));
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    let packet: Vec<u8> = (0..300).map(|n| n as u8).collect();
    let first = [&[0x81, 0xCC][..], &packet[..150]].concat();
    let second = [&[0x00][..], &packet[150..]].concat();
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::SegmentationFragment, &first));
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::SegmentationFragment, &second));
    let (_, mut circuit) = rung_under(&calls);
    let longer = session::Effective { largest_packet: 32_639, segments: true, ..v20() };
    assert_eq!(circuit.try_recv(), Some(up_with(longer)));
    assert_eq!(
        circuit.try_recv(),
        Some(Received::Data { pid: Pid::from(0xCC), data: packet.into() })
    );
    assert_eq!(text.try_recv(), None);
}

#[test]
fn a_text_circuits_release_keeps_what_a_pid_circuit_wrote() {
    let (mut lt, frame_tx, port_rx, text) = connected_with_session();
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    let (_, circuit) = rung_under(&calls);
    let (_circuit_reader, circuit) = circuit.split();
    let (text_reader, text) = text.split();
    for n in 0..WINDOW {
        text.try_send(Pid::NoLayer3, Bytes::copy_from_slice(&[n as u8])).unwrap();
        step_now(&mut lt);
    }
    circuit.try_send(Pid::NoLayer3, Bytes::from_static(b"reply")).unwrap();
    step_now(&mut lt);
    let _ = controls(&port_rx);
    drop((text_reader, text));
    step_now(&mut lt);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, WINDOW as u8));
    let frame = sent(&port_rx, "the PID circuit's write");
    assert_eq!((frame.pid(), &frame.info()[..]), (Some(Pid::from(0xCC)), &b"reply"[..]));
}

fn is_disc(control: &ControlField) -> bool {
    matches!(control, ControlField::U { kind: UnnumberedKind::Disc, .. })
}

fn rest(session: &mut session::Session) -> Vec<Received> {
    std::iter::from_fn(|| session.try_recv()).collect()
}

fn link_with_a_pid_circuit()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    let (_, mut circuit) = rung_under(&calls);
    assert_eq!(rest(&mut circuit), vec![up(), ip_data(b"ip")]);
    let _ = controls(&port_rx);
    (lt, frame_tx, port_rx, circuit)
}

#[test]
fn a_text_circuit_that_disconnects_leaves_the_link_to_a_pid_circuit() {
    let (mut lt, frame_tx, port_rx, text) = connected_with_session();
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    let (_, mut circuit) = rung_under(&calls);
    let (mut text_reader, text) = text.split();
    text.disconnect().unwrap();
    step_now(&mut lt);
    assert!(!controls(&port_rx).iter().any(is_disc));
    assert_eq!(rest(&mut circuit), vec![up(), ip_data(b"ip")]);
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::from(0xCC), b"more"));
    assert_eq!(rest(&mut circuit), vec![ip_data(b"more")]);
    let closed = std::iter::from_fn(|| text_reader.try_recv().ok().flatten()).last();
    assert_eq!(closed, Some(Received::Closed(Closed::Local)));
}

#[test]
fn a_pid_circuit_that_disconnects_leaves_the_link_to_text() {
    let (mut lt, frame_tx, port_rx, mut text) = connected_with_session();
    assert_eq!(text.try_recv(), Some(up()));
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    let (_, circuit) = rung_under(&calls);
    let (_reader, circuit) = circuit.split();
    circuit.disconnect().unwrap();
    step_now(&mut lt);
    assert!(!controls(&port_rx).iter().any(is_disc));
    deliver(&mut lt, &frame_tx, &i_frame(1, b"hi"));
    let text_data = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"hi") };
    assert_eq!(text.try_recv(), Some(text_data));
}

#[test]
fn the_link_ends_when_its_last_circuit_does() {
    let (mut lt, _frame_tx, port_rx, circuit) = link_with_a_pid_circuit();
    let (_reader, circuit) = circuit.split();
    circuit.disconnect().unwrap();
    step_now(&mut lt);
    assert!(controls(&port_rx).iter().any(is_disc));
}

#[test]
fn a_pid_circuit_that_aborts_with_its_queue_full_is_closed_and_its_link_disconnected_at_once() {
    let (mut lt, frame_tx, port_rx, circuit) = link_with_a_pid_circuit();
    let (mut reader, writer) = circuit.split();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    let write = Bytes::from_static(b"unread");
    for _ in 0..session::DOWN_CAPACITY {
        writer.try_send(Pid::from(ip()), write.clone()).unwrap();
    }
    step_now(&mut lt);
    writer.try_send(Pid::from(ip()), write.clone()).unwrap();
    let full = Err(session::NotTaken::Full(write.clone()));
    assert_eq!(writer.try_send(Pid::from(ip()), write), full);
    assert_eq!(controls(&port_rx), vec![]);

    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(Closed::Local))));
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn an_abort_of_a_pid_circuit_comes_before_what_it_had_queued() {
    for _ in 0..32 {
        let (mut lt, _frame_tx, port_rx, circuit) = link_with_a_pid_circuit();
        let (_reader, writer) = circuit.split();
        writer.try_send(Pid::from(ip()), Bytes::from_static(b"unsent")).unwrap();
        writer.abort(None);
        step_now(&mut lt);
        assert_eq!(controls(&port_rx), vec![disc()]);
    }
}

#[test]
fn a_pid_circuit_that_aborts_leaves_the_link_to_text_and_nothing_it_queued_goes_out() {
    let (mut lt, frame_tx, port_rx, [text, circuit]) = beside_a_pid_circuit();
    let (mut reader, writer) = circuit.split();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    for write in [&b"held"[..], b"queued"] {
        writer.try_send(Pid::from(ip()), Bytes::from_static(write)).unwrap();
    }
    step_now(&mut lt);
    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(Closed::Local))));

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    text.send(Pid::NoLayer3, Bytes::from_static(b"hi")).unwrap();
    step_now(&mut lt);
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), [(Pid::NoLayer3, Bytes::from_static(b"hi"))]);
    assert!(matches!(lt.link, Link::Connected(_)));
}

#[test]
fn an_abort_of_the_last_circuit_waits_for_what_one_that_disconnected_had_sent() {
    let (mut lt, frame_tx, port_rx, circuit) = link_with_a_pid_circuit();
    let (attachment, arp) = session::attach();
    let arp_pid = ClientPid::try_from(0xCD).unwrap();
    lt.serve(switch::Served::Circuit(arp_pid, attachment, None));
    arp.send(Pid::from(arp_pid), Bytes::from_static(b"arp")).unwrap();
    step_now(&mut lt);
    arp.disconnect().unwrap();
    step_now(&mut lt);
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), [(arp_pid.into(), Bytes::from_static(b"arp"))]);

    let (_reader, writer) = circuit.split();
    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(controls(&port_rx), vec![]);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn an_abort_of_the_last_circuit_does_not_wait_for_its_own_data_behind_text_that_was_acknowledged() {
    let (mut lt, frame_tx, port_rx, [text, circuit]) = beside_a_pid_circuit();
    text.send(Pid::NoLayer3, Bytes::from_static(b"bye")).unwrap();
    step_now(&mut lt);
    circuit.send(Pid::from(ip()), Bytes::from_static(b"ip")).unwrap();
    step_now(&mut lt);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    drop(text);
    step_now(&mut lt);
    let _ = controls(&port_rx);

    let (_reader, writer) = circuit.split();
    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_pid_circuit_that_disconnects_reads_on_until_its_data_is_acknowledged_and_leaves_the_link_to_text()
 {
    let (mut lt, frame_tx, port_rx, [_text, mut circuit]) = beside_a_pid_circuit();
    circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    step_now(&mut lt);
    circuit.disconnect().unwrap();
    step_now(&mut lt);
    assert_eq!(rest(&mut circuit), vec![]);
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::from(0xCC), b"more"));
    assert_eq!(rest(&mut circuit), vec![ip_data(b"more")]);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(rest(&mut circuit), vec![Received::Closed(Closed::Local)]);
    assert!(!controls(&port_rx).iter().any(is_disc));
    assert!(matches!(lt.link, Link::Connected(_)));
}

#[test]
fn the_last_circuit_to_disconnect_is_closed_when_the_far_end_answers_the_disc() {
    let (mut lt, frame_tx, port_rx, mut circuit) = link_with_a_pid_circuit();
    circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    step_now(&mut lt);
    circuit.disconnect().unwrap();
    step_now(&mut lt);
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), [(ip().into(), Bytes::from_static(b"bye"))]);

    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert_eq!(rest(&mut circuit), vec![]);
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(rest(&mut circuit), vec![Received::Closed(Closed::Local)]);
}

#[test]
fn an_abort_cuts_short_a_pid_circuits_disconnect() {
    let (mut lt, _frame_tx, port_rx, circuit) = link_with_a_pid_circuit();
    let (mut reader, writer) = circuit.split();
    writer.try_send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    step_now(&mut lt);
    writer.disconnect().unwrap();
    step_now(&mut lt);
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), [(ip().into(), Bytes::from_static(b"bye"))]);

    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(Closed::Local))));
}

#[test]
fn an_abort_of_the_text_circuit_waits_for_what_a_pid_circuit_that_disconnected_had_sent() {
    let (mut lt, frame_tx, port_rx, [text, circuit]) = beside_a_pid_circuit();
    circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    step_now(&mut lt);
    circuit.disconnect().unwrap();
    step_now(&mut lt);
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), [(ip().into(), Bytes::from_static(b"bye"))]);

    let (mut reader, writer) = text.split();
    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(Closed::Local))));
    assert_eq!(controls(&port_rx), vec![]);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn an_abort_of_the_text_circuit_waits_for_what_a_network_layer_that_has_finished_had_sent() {
    let (mut lt, frame_tx, port_rx, text, router) = shared_link();
    router.send(Pid::NetRom, Bytes::from_static(b"last")).unwrap();
    stepped(&mut lt, Instant::now());
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frame_info(&port_rx), b"last");

    let (mut reader, writer) = text.split();
    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(Closed::Local))));
    assert_eq!(controls(&port_rx), vec![]);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_pid_circuit_whose_client_has_gone_is_noticed_and_the_link_ends_when_it_was_the_last() {
    let (mut lt, _frame_tx, port_rx, circuit) = link_with_a_pid_circuit();
    drop(circuit);
    step_now(&mut lt);
    assert!(controls(&port_rx).iter().any(is_disc));
}

#[test]
fn a_text_session_that_goes_has_disc_wait_until_what_it_wrote_is_acknowledged() {
    let (mut lt, frame_tx, port_rx, session) = connected_with_session();
    session.send(Pid::NoLayer3, Bytes::from_static(b"73")).unwrap();
    drop(session);
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frame_info(&port_rx), b"73");
    assert_eq!(controls(&port_rx), vec![]);

    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_network_layer_that_goes_has_disc_wait_until_what_it_wrote_is_acknowledged() {
    let (mut on_a_text_link, frames, port_rx, text, router) = shared_link();
    drop(text);
    stepped(&mut on_a_text_link, Instant::now());
    let _ = controls(&port_rx);
    let (mut accepted, accepted_frames, accepted_port_rx, netrom_rx) = layer3_link();
    deliver(&mut accepted, &accepted_frames, &i_frame_with(0, Pid::NetRom, b"nodes"));
    let accepted_router = next_tapped(&netrom_rx).session.expect("the router's end");
    let _ = controls(&accepted_port_rx);
    for (mut lt, frame_tx, port_rx, router) in [
        (on_a_text_link, frames, port_rx, router),
        (accepted, accepted_frames, accepted_port_rx, accepted_router),
    ] {
        router.send(Pid::NetRom, Bytes::from_static(b"last")).unwrap();
        drop(router);
        stepped(&mut lt, Instant::now());
        assert_eq!(i_frame_info(&port_rx), b"last");
        assert_eq!(controls(&port_rx), vec![]);

        frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
        stepped(&mut lt, Instant::now());
        assert_eq!(controls(&port_rx), vec![disc()]);
    }
}

#[test]
fn a_pid_circuit_that_goes_has_all_it_wrote_sent_before_the_disc() {
    let (mut lt, frame_tx, port_rx, circuit) = link_with_a_pid_circuit();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    for write in [&b"first"[..], b"second"] {
        circuit.send(Pid::from(ip()), Bytes::from_static(write)).unwrap();
    }
    drop(circuit);
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![]);

    frame_tx.send(&peer_says(SupervisoryKind::Rr, 0)).unwrap();
    stepped(&mut lt, Instant::now());
    let sent = [&b"first"[..], b"second"].map(|write| (ip().into(), Bytes::from_static(write)));
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), sent);

    frame_tx.send(&peer_says(SupervisoryKind::Rr, 2)).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_text_session_that_has_gone_with_writes_waiting_holds_up_nobody_else_on_its_link() {
    let (mut lt, frame_tx, _port_rx, [text, mut circuit]) = beside_a_pid_circuit();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    for _ in 0..2 {
        text.send(Pid::NoLayer3, Bytes::from_static(b"goodbye")).unwrap();
    }
    drop(text);
    stepped(&mut lt, Instant::now());

    deliver(&mut lt, &frame_tx, &i_frame(1, b"unread"));
    deliver(&mut lt, &frame_tx, &i_frame_with(2, Pid::from(0xCC), b"more"));
    assert_eq!(rest(&mut circuit), vec![ip_data(b"more")]);
}

#[test]
fn an_abort_of_the_text_circuit_a_network_layer_has_left_alone_has_disc_sent_at_once() {
    let (mut lt, _frame_tx, port_rx, text, mut router) = shared_link();
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(rest(&mut router), vec![Received::Closed(Closed::Local)]);
    let _ = controls(&port_rx);

    let (mut reader, writer) = text.split();
    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(Closed::Local))));
}

#[test]
fn a_network_layer_that_aborts_the_link_it_alone_uses_has_disc_sent_at_once() {
    let (mut lt, frame_tx, port_rx, netrom_rx) = layer3_link();
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::NetRom, b"nodes"));
    let router = next_tapped(&netrom_rx).session.expect("the router's end");
    let _ = controls(&port_rx);
    let (mut reader, writer) = router.split();
    writer.try_send(Pid::NetRom, Bytes::from_static(b"unacknowledged")).unwrap();
    step_now(&mut lt);
    assert_eq!(i_frame_info(&port_rx), b"unacknowledged");
    assert_eq!(reader.try_recv(), Ok(Some(up())));

    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(Closed::Local))));
}

fn sabm() -> ControlField {
    ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) }
}

fn gives_up(link: &mut Layer3, owner: Owner) {
    assert!(link.lt.step(Woke::Aborted(Writer::Layer3(owner)), Instant::now()));
}

#[test]
fn a_network_layer_that_gives_up_a_link_others_use_has_it_start_over() {
    let [taken, typed, nodes, plp] =
        [&b"taken"[..], b"typed", b"nodes", b"plp"].map(Bytes::from_static);
    for (giver, again) in
        [(Owner::Netrom, vec![]), (Owner::Rose, vec![(Pid::NetRom, nodes.clone())])]
    {
        let mut link = Layer3::beside_text();
        link.writes(Owner::Netrom, &taken);
        link.hears(&peer_says(SupervisoryKind::Rr, 1));
        link.types(&typed);
        link.writes(Owner::Netrom, &nodes);
        link.writes(Owner::Rose, &plp);
        link.hears(&peer_says(SupervisoryKind::Rnr, 1));
        let _ = controls(&link.port_rx);

        gives_up(&mut link, giver);
        assert_eq!(controls(&link.port_rx), [sabm()]);
        let (gone, stays) = if giver == Owner::Netrom {
            (&mut link.netrom, &mut link.rose)
        } else {
            (&mut link.rose, &mut link.netrom)
        };
        assert_eq!(rest(gone), [Received::Closed(Closed::Local)]);
        assert_eq!(told_but_progress(stays), []);

        link.hears_response(Unnumbered::Ua);
        assert_eq!(link.sent(), again);
        assert_eq!(told_but_progress(&mut link.text), [Received::Reset(Reset::FrameReject)]);
        assert!(link.lt.is_up());
    }
}

#[test]
fn a_network_layer_that_gives_up_a_link_whose_peer_has_taken_nothing_has_it_let_go_and_called_again()
 {
    let mut link = Layer3::beside_text();
    link.hears(&peer_says(SupervisoryKind::Rnr, 0));
    gives_up(&mut link, Owner::Netrom);
    assert_eq!(controls(&link.port_rx), [disc()]);
    link.hears_response(Unnumbered::Ua);
    assert_eq!(controls(&link.port_rx), [sabm()]);
    link.hears_response(Unnumbered::Ua);
    assert_eq!(told_but_progress(&mut link.text), [Received::Reset(Reset::FrameReject)]);
    assert_eq!(rest(&mut link.netrom), [Received::Closed(Closed::Local)]);
    assert!(link.lt.is_up());
}

#[test]
fn a_link_given_up_while_a_circuit_waits_for_its_last_write_starts_over_and_ends_with_the_circuit()
{
    let (mut lt, frame_tx, port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
    let (attachment, router) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Netrom, attachment));
    text.send(Pid::NoLayer3, Bytes::from_static(b"taken")).unwrap();
    text.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(rest(&mut text), [Received::Closed(Closed::Local)]);
    circuit.send(Pid::from(ip()), Bytes::from_static(b"bye")).unwrap();
    circuit.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    let _ = controls(&port_rx);

    let (_reader, writer) = router.split();
    writer.abort(None);
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), [sabm()]);
    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(i_frames_of(&port_rx), [(ip().into(), Bytes::from_static(b"bye"))]);
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
    assert_eq!(controls(&port_rx), [disc()]);
    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(told_but_progress(&mut circuit), [Received::Closed(Closed::Local)]);
}

#[test]
fn a_text_circuit_that_is_last_to_disconnect_is_closed_when_the_far_end_answers_the_disc() {
    let (mut lt, frame_tx, port_rx, mut text, router) = shared_link();
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    text.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert_eq!(rest(&mut text), vec![]);
    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(rest(&mut text), vec![Received::Closed(Closed::Local)]);
}

#[test]
fn a_text_circuit_owed_nothing_closes_at_once_while_a_network_layer_waits_for_its_last_write() {
    let (mut lt, frame_tx, port_rx, mut text, mut router) = shared_link();
    router.send(Pid::NetRom, Bytes::from_static(b"last")).unwrap();
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    text.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frame_info(&port_rx), b"last");
    assert_eq!(rest(&mut text), vec![Received::Closed(Closed::Local)]);
    assert_eq!(rest(&mut router), vec![]);
    assert_not_released(&lt, &port_rx);

    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert_eq!(rest(&mut router), vec![]);
    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(rest(&mut router), vec![Received::Closed(Closed::Local)]);
}

#[test]
fn a_far_ends_disc_ends_every_circuit_on_the_link() {
    let (mut lt, frame_tx, _port_rx, mut text) = connected_with_session();
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"));
    let (_, mut circuit) = rung_under(&calls);
    deliver(&mut lt, &frame_tx, &disc_frame());
    assert_eq!(rest(&mut text).last(), Some(&Received::Closed(Closed::Normal)));
    assert_eq!(rest(&mut circuit).last(), Some(&Received::Closed(Closed::Normal)));
}

fn far_end_ends_it(lt: &mut LinkThread, frame: &Frame) {
    let frame = Addressed::parse(&frame.encode()).unwrap();
    assert!(!lt.step(Woke::Frame(Ok(frame)), Instant::now()), "the link is finished");
}

#[test]
fn a_circuit_that_asked_to_disconnect_is_told_whether_the_far_end_had_taken_everything() {
    for (acknowledged, why) in [(false, Ended::Disconnected), (true, Ended::Shutdown)] {
        let (mut lt, frame_tx, _port_rx, mut circuit) = link_with_a_pid_circuit();
        circuit.send(Pid::from(ip()), Bytes::from_static(b"73")).unwrap();
        stepped(&mut lt, Instant::now());
        if acknowledged {
            deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 1));
        }
        circuit.disconnect().unwrap();
        far_end_ends_it(&mut lt, &disc_frame());
        assert_eq!(told_at_its_end(&mut circuit, true, 1), why);
    }
}

#[test]
fn a_circuit_whose_last_write_the_link_had_not_taken_is_told_the_far_end_did_not_take_it() {
    let (mut lt, _frame_tx, port_rx, mut circuit) = link_with_a_pid_circuit();
    circuit.send(Pid::from(ip()), Bytes::from_static(b"73")).unwrap();
    circuit.disconnect().unwrap();
    far_end_ends_it(&mut lt, &disc_frame());
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), []);
    assert_eq!(told_at_its_end(&mut circuit, true, 1), Ended::Disconnected);
}

#[test]
fn a_circuit_is_not_told_of_what_another_on_its_link_was_owed() {
    let (mut lt, _frame_tx, _port_rx, [mut text, mut circuit]) = beside_a_pid_circuit();
    circuit.send(Pid::from(ip()), Bytes::from_static(b"73")).unwrap();
    stepped(&mut lt, Instant::now());
    text.disconnect().unwrap();
    circuit.disconnect().unwrap();
    far_end_ends_it(&mut lt, &disc_frame());
    assert_eq!(told_at_its_end(&mut text, true, 0), Ended::Shutdown);
    assert_eq!(told_at_its_end(&mut circuit, true, 1), Ended::Disconnected);
}

#[test]
fn a_circuit_that_did_not_ask_to_disconnect_is_told_only_that_the_far_end_did() {
    let (mut lt, _frame_tx, _port_rx, mut circuit) = link_with_a_pid_circuit();
    circuit.send(Pid::from(ip()), Bytes::from_static(b"73")).unwrap();
    stepped(&mut lt, Instant::now());
    far_end_ends_it(&mut lt, &disc_frame());
    assert_eq!(told_at_its_end(&mut circuit, false, 1), Ended::Disconnected);
}

#[test]
fn a_disconnect_that_finishes_after_a_reset_lost_text_is_not_told_as_the_far_ends() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    session.send(Pid::NoLayer3, Bytes::from_static(b"73")).unwrap();
    stepped(&mut lt, Instant::now());
    peer_starts_the_link_over(&mut lt, &frame_tx);
    assert_eq!(session.figures().resets, 1);
    session.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(session.figures().acknowledged, 0);
    assert_eq!(told_at_its_end(&mut session, true, 1), Ended::Shutdown);
}

#[test]
fn data_on_a_pid_circuit_keeps_the_link_from_the_kill_timer() {
    let (mut lt, frame_tx, _port_rx, _circuit) = link_with_a_pid_circuit();
    let later = Instant::now() + Duration::from_secs(590);
    frame_tx.send(&i_frame_with(1, Pid::from(0xCC), b"ip")).unwrap();
    let woke = lt.wait(Duration::ZERO);
    assert!(lt.step(woke, later));
    assert_eq!(lt.timing.last_data, Some(later));
}

#[test]
fn text_nobody_takes_on_a_link_a_pid_circuit_uses_is_dropped_and_the_link_stays() {
    let (mut lt, frame_tx, port_rx, mut circuit) = link_with_a_pid_circuit();
    deliver(&mut lt, &frame_tx, &i_frame(1, b"N7LEM node\r"));
    assert!(!controls(&port_rx).iter().any(is_disc));
    deliver(&mut lt, &frame_tx, &i_frame_with(2, Pid::from(0xCC), b"more"));
    assert_eq!(rest(&mut circuit), vec![ip_data(b"more")]);
}

#[test]
fn a_pid_circuit_is_told_what_it_lost_before_the_next_frame() {
    let (mut lt, frame_tx, _port_rx, _text) = connected_with_session();
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    for n in 0..UP_CAPACITY + 2 {
        let info: &[u8] = &[n as u8];
        deliver(&mut lt, &frame_tx, &i_frame_with((n % 8) as u8, Pid::from(0xCC), info));
    }
    let (_, mut circuit) = rung_under(&calls);
    assert_eq!(rest(&mut circuit).len(), UP_CAPACITY);
    let next = ((UP_CAPACITY + 2) % 8) as u8;
    deliver(&mut lt, &frame_tx, &i_frame_with(next, Pid::from(0xCC), b"next"));
    assert_eq!(rest(&mut circuit), vec![Received::Dropped { count: 3 }, ip_data(b"next")]);
}

#[test]
fn a_circuit_under_a_pid_joins_a_link_and_is_told_it_is_up() {
    let (mut lt, _frame_tx, port_rx, _text) = connected_with_session();
    let (attachment, mut circuit) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), attachment, None));
    assert_eq!(rest(&mut circuit), vec![up()]);
    assert!(port_rx.try_recv().is_err(), "nothing is sent for a circuit that joins a link");
}

#[test]
fn a_second_circuit_under_one_pid_is_told_already_linked() {
    let (mut lt, _frame_tx, _port_rx, _text) = connected_with_session();
    let (first, mut first_circuit) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), first, None));
    let (second, mut second_circuit) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), second, None));
    assert_eq!(rest(&mut second_circuit), vec![Received::Closed(Closed::AlreadyLinked)]);
    assert_eq!(rest(&mut first_circuit), vec![up()]);
}

#[test]
fn a_circuit_under_a_pid_joins_a_link_layer_3_uses() {
    let (mut lt, _frame_tx, _port_rx, _netrom_rx) = layer3_link();
    let (attachment, mut circuit) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), attachment, None));
    assert_eq!(rest(&mut circuit), vec![up()]);
}

#[test]
fn text_on_a_link_placed_for_a_pid_reaches_no_listener_and_the_link_stays() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let link_params = LinkParams { version: Version::V20, ..test_link_params() };
    let origin = switch::Origin {
        route: switch::Route::through(std::vec![]),
        opened: switch::Opened::Outbound,
    };
    let (attachment, mut circuit) = session::attach();
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(key, link_params, origin, switch::Served::Circuit(ip(), attachment, None)),
        Instant::now(),
    );
    let calls = listening_at_nj7p(&lt);
    sent(&port_rx, "the SABM");
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(rest(&mut circuit), vec![up()]);
    deliver(&mut lt, &frame_tx, &i_frame(0, b"N7LEM node\r"));
    assert!(calls.try_take().is_none());
    assert!(!controls(&port_rx).iter().any(is_disc));
    assert!(matches!(lt.link, Link::Connected(_)));
}

fn link_placed_for_a_pid()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let link_params = LinkParams { version: Version::V20, ..test_link_params() };
    let origin = switch::Origin {
        route: switch::Route::through(std::vec![]),
        opened: switch::Opened::Outbound,
    };
    let (attachment, mut circuit) = session::attach();
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(key, link_params, origin, switch::Served::Circuit(ip(), attachment, None)),
        Instant::now(),
    );
    sent(&port_rx, "the SABM");
    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    deliver(&mut lt, &frame_tx, &ua);
    assert_eq!(rest(&mut circuit), vec![up()]);
    (lt, frame_tx, port_rx, circuit)
}

#[test]
fn a_text_session_joins_a_link_made_for_a_pid_and_sends_no_sabm() {
    let (mut lt, _frame_tx, port_rx, _circuit) = link_placed_for_a_pid();
    let (attachment, text) = session::attach();
    lt.serve(switch::Served::Session(attachment, None));
    assert!(port_rx.try_recv().is_err(), "nothing is sent for a session that joins a link");
    let (mut reader, writer) = text.split();
    assert_eq!(reader.try_recv(), Ok(Some(up())));
    writer.try_send(Pid::NoLayer3, Bytes::from_static(b"hello")).unwrap();
    step_now(&mut lt);
    let frame = sent(&port_rx, "the text");
    assert_eq!((frame.pid(), &frame.info()[..]), (Some(Pid::NoLayer3), &b"hello"[..]));
}

#[test]
fn a_second_text_session_is_told_already_linked() {
    let (mut lt, _frame_tx, _port_rx, _circuit) = link_placed_for_a_pid();
    let (first, _first_text) = session::attach();
    lt.serve(switch::Served::Session(first, None));
    let (second, mut second_text) = session::attach();
    lt.serve(switch::Served::Session(second, None));
    assert_eq!(rest(&mut second_text), vec![Received::Closed(Closed::AlreadyLinked)]);
}

#[test]
fn text_arriving_on_a_pid_link_reaches_the_text_session_that_joined_it() {
    let (mut lt, frame_tx, _port_rx, _circuit) = link_placed_for_a_pid();
    let (attachment, mut text) = session::attach();
    lt.serve(switch::Served::Session(attachment, None));
    deliver(&mut lt, &frame_tx, &i_frame(0, b"hi"));
    let hi = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"hi") };
    assert_eq!(rest(&mut text), vec![up(), hi]);
}

fn peers_link() -> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>) {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let origin = switch::Origin {
        route: switch::Route::through(vec![]),
        opened: switch::Opened::Inbound(switch::Admitted::Peer),
    };
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = link_thread_of(
        born(key, test_link_params(), origin, switch::Served::Nobody),
        Instant::now(),
    );
    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert!(is_ua(sent(&port_rx, "UA for the SABM").control()));
    (lt, frame_tx, port_rx)
}

#[test]
fn a_peers_first_text_frame_rings_the_text_endpoint() {
    let (mut lt, frame_tx, _port_rx) = peers_link();
    let calls = listening_at_nj7p(&lt);
    assert!(calls.try_take().is_none(), "a peer's link is offered to nobody when it comes up");
    deliver(&mut lt, &frame_tx, &i_frame(0, b"hello"));
    match calls.try_take().expect("the text rings") {
        crate::listener::Incoming::Link { pid, rides_link, .. } => {
            assert_eq!((pid, rides_link), (ClientPid::TEXT, true));
        }
        _ => panic!("a call riding the link"),
    }
}

#[test]
fn text_on_a_peers_link_that_nobody_takes_is_dropped_and_the_link_stays() {
    let (mut lt, frame_tx, port_rx) = peers_link();
    deliver(&mut lt, &frame_tx, &i_frame(0, b"N7LEM node\r"));
    assert!(!controls(&port_rx).iter().any(is_disc));
    assert!(matches!(lt.link, Link::Connected(_)));
}

fn disc_by(
    lt: &mut LinkThread,
    port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>,
    at: Instant,
) -> bool {
    assert!(lt.step(Woke::Timeout, at));
    controls(port_rx).iter().any(is_disc)
}

fn hear_at(lt: &mut LinkThread, frame_tx: &FrameTx, frame: &Frame, at: Instant) {
    frame_tx.send(frame).unwrap();
    let woke = lt.wait(Duration::ZERO);
    assert!(lt.step(woke, at));
}

#[test]
fn a_link_held_for_a_peer_ends_after_five_quiet_minutes() {
    let (mut lt, _frame_tx, port_rx) = peers_link();
    let t0 = lt.timing.now;
    assert!(!disc_by(&mut lt, &port_rx, t0 + Duration::from_secs(299)));
    assert!(disc_by(&mut lt, &port_rx, t0 + Duration::from_secs(300)));
}

#[test]
fn a_frame_under_a_listed_pid_keeps_a_peers_link() {
    let (mut lt, frame_tx, port_rx) = peers_link();
    let t0 = lt.timing.now;
    let at = t0 + Duration::from_secs(200);
    hear_at(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"), at);
    assert!(!disc_by(&mut lt, &port_rx, t0 + Duration::from_secs(499)));
    assert!(disc_by(&mut lt, &port_rx, t0 + Duration::from_secs(500)));
}

#[test]
fn a_peers_link_with_a_circuit_on_it_is_not_ended_by_the_quiet_time() {
    let (mut lt, frame_tx, port_rx) = peers_link();
    let t0 = lt.timing.now;
    let calls = listing_at_nj7p(&lt, &[0xCC]);
    let at = t0 + Duration::from_secs(100);
    hear_at(&mut lt, &frame_tx, &i_frame_with(0, Pid::from(0xCC), b"ip"), at);
    let (_, _circuit) = rung_under(&calls);
    assert!(!disc_by(&mut lt, &port_rx, t0 + Duration::from_secs(300)));
    assert!(!disc_by(&mut lt, &port_rx, t0 + Duration::from_secs(599)));
}

fn rose_link(
    least_receive_limit: u16,
) -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    crossbeam_channel::Receiver<switch::FromLink>,
) {
    rose_link_speaking(LinkParams { least_receive_limit, ..test_link_params() })
}

fn linux_rose_link() -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    crossbeam_channel::Receiver<switch::FromLink>,
) {
    rose_link_speaking(LinkParams {
        least_receive_limit: 260,
        segment_unnegotiated: true,
        ..test_link_params()
    })
}

fn rose_link_speaking(
    params: LinkParams,
) -> (
    LinkThread,
    FrameTx,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    crossbeam_channel::Receiver<switch::FromLink>,
) {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Rose, rose_tx);
    deliver(&mut lt, &frame_tx, &sabm_frame());
    port_rx.try_recv().expect("UA for the SABM");
    (lt, frame_tx, port_rx, rose_rx)
}

fn tapped(rose_rx: &crossbeam_channel::Receiver<switch::FromLink>) -> Vec<Bytes> {
    rose_rx.try_iter().map(|from_link| frame_of(from_link).data).collect()
}

fn acknowledged(
    lt: &mut LinkThread,
    port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>,
) -> Vec<ControlField> {
    lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(1));
    controls(port_rx)
}

#[test]
fn a_link_taking_long_info_fields_takes_a_260_octet_i_frame_where_n1_is_256() {
    let (mut lt, frame_tx, port_rx, rose_rx) = rose_link(260);
    let packet = Bytes::from(vec![0x10; 260]);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, &packet));
    assert_eq!(tapped(&rose_rx), vec![packet]);
    assert_eq!(acknowledged(&mut lt, &port_rx), vec![rr(1)]);
}

#[test]
fn a_link_with_segment_unnegotiated_puts_259_octet_segments_back_together() {
    let (mut lt, frame_tx, port_rx, rose_rx) = linux_rose_link();
    let packet: Bytes = (0..700u32).map(|n| (n % 251) as u8).collect();
    let pieces = protocol::ax25::segment::SegmentSession::new()
        .segment_outbound(Pid::X25Plp, &packet, 259)
        .unwrap();
    let lengths: Vec<usize> = pieces.iter().map(|(_, info)| info.len()).collect();
    assert_eq!(lengths, [259, 259, 186]);
    for frame in peer_i_frames(&pieces, 0, Modulus::Mod8) {
        deliver(&mut lt, &frame_tx, &frame);
    }
    assert_eq!(tapped(&rose_rx), vec![packet]);
    assert_eq!(acknowledged(&mut lt, &port_rx), vec![rr(3)]);
}

#[test]
fn a_link_taking_long_info_fields_is_established_again_for_a_261_octet_i_frame() {
    let (mut lt, frame_tx, port_rx, rose_rx) = rose_link(260);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, &[0x10; 261]));
    assert_eq!(tapped(&rose_rx), Vec::<Bytes>::new());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_link_to_any_other_neighbor_is_established_again_for_a_257_octet_i_frame() {
    let (mut lt, frame_tx, port_rx, rose_rx) = rose_link(256);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, &[0x10; 257]));
    assert_eq!(tapped(&rose_rx), Vec::<Bytes>::new());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn on_a_port_with_long_info_fields_a_link_to_no_neighbor_takes_260_octets_and_no_more() {
    let born = called_by_n7lem(test_link_params());
    let (mut lt, frame_tx, port_rx, _mgmt_rx) =
        link_thread_on(born, Instant::now(), port::Mac::with_long_info_fields);
    lt.switch.mac(port::num(1)).expect("port 1").neighbors_are(BTreeMap::new());
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Rose, rose_tx);
    let now = Instant::now();
    hear_at(&mut lt, &frame_tx, &sabm_frame(), now);
    port_rx.try_recv().expect("UA for the SABM");

    let packet = Bytes::from(vec![0x10; 260]);
    hear_at(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, &packet), now);
    let first = next_tapped(&rose_rx);
    assert_eq!(first.data, packet);
    hear_at(&mut lt, &frame_tx, &i_frame_with(1, Pid::X25Plp, &[0x10; 261]), now);
    assert_eq!(tapped(&rose_rx), Vec::<Bytes>::new());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_link_with_segment_unnegotiated_sends_no_longer_an_i_field_than_n1() {
    let (mut lt, frame_tx, port_rx, rose_rx) = linux_rose_link();
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, b"first"));
    let _rose = next_tapped(&rose_rx).session.expect("ROSE's end");
    lt.handle_request(
        session::Request::Data { pid: Pid::X25Plp, data: Bytes::from(vec![0x20; 700]) },
        Writer::Layer3(Owner::Rose),
    );
    lt.offer_held(When::AsItComes);
    let lengths: Vec<usize> = i_frames_of(&port_rx).iter().map(|(_, info)| info.len()).collect();
    assert_eq!(lengths, [256, 256, 192]);
}

#[test]
fn a_link_that_is_up_takes_260_octets_while_its_neighbor_has_long_info_fields() {
    let (mut lt, frame_tx, port_rx, rose_rx) = rose_link(256);
    let now = Instant::now();
    n7lem_is_given(&lt, &[ax25::wire::Workaround::LongInfoFields]);
    let packet = Bytes::from(vec![0x10; 260]);
    hear_at(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, &packet), now);
    let first = next_tapped(&rose_rx);
    assert_eq!(first.data, packet);

    n7lem_is_given(&lt, &[]);
    hear_at(&mut lt, &frame_tx, &i_frame_with(1, Pid::X25Plp, &packet), now);
    assert_eq!(tapped(&rose_rx), Vec::<Bytes>::new());
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_link_that_is_up_segments_while_its_neighbor_has_segment_unnegotiated() {
    let (mut lt, frame_tx, port_rx, rose_rx) = rose_link(256);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, b"first"));
    let rose = next_tapped(&rose_rx).session.expect("ROSE's end");
    let segments = || rose.figures().link.expect("the link is up").segments;
    let packet = Bytes::from(vec![0x20; 700]);
    let writes = |lt: &mut LinkThread| {
        let request = session::Request::Data { pid: Pid::X25Plp, data: packet.clone() };
        assert!(lt.step(Woke::Asked(Writer::Layer3(Owner::Rose), Ok(request)), Instant::now()));
        i_frames_of(&port_rx).iter().map(|(_, info)| info.len()).collect::<Vec<_>>()
    };
    n7lem_is_given(&lt, &[ax25::wire::Workaround::SegmentUnnegotiated]);
    assert_eq!(writes(&mut lt), [256, 256, 192]);
    assert!(segments());

    n7lem_is_given(&lt, &[]);
    assert_eq!(writes(&mut lt), Vec::<usize>::new());
    assert!(!segments());
}

fn segments_of_700_octets() -> Vec<(Pid, Bytes)> {
    let packet: Bytes = (0..700u32).map(|n| (n % 251) as u8).collect();
    protocol::ax25::segment::SegmentSession::new()
        .segment_outbound(Pid::X25Plp, &packet, 256)
        .unwrap()
}

#[test]
fn a_link_made_with_sabm_puts_no_segments_back_together_and_acknowledges_them() {
    let (mut lt, frame_tx, port_rx, rose_rx) = rose_link(256);
    for frame in peer_i_frames(&segments_of_700_octets(), 0, Modulus::Mod8) {
        deliver(&mut lt, &frame_tx, &frame);
    }
    assert_eq!(tapped(&rose_rx), Vec::<Bytes>::new());
    assert_eq!(acknowledged(&mut lt, &port_rx), vec![rr(3)]);
}

#[test]
fn a_segment_on_a_link_that_does_not_segment_reaches_no_text_circuit() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let only = i_frame_with(0, Pid::SegmentationFragment, &[0x80, 0xF0, b'a']);
    deliver(&mut lt, &frame_tx, &only);
    deliver(&mut lt, &frame_tx, &i_frame_with(1, Pid::NoLayer3, b"x"));
    assert_eq!(rest(&mut session), vec![data_x()]);
}

#[test]
fn text_longer_than_n1_goes_out_as_text_in_two_i_frames_on_a_modulo_8_link_that_segments() {
    let (mut lt, _frame_tx, port_rx, session) =
        connected_with_session_speaking(segmenting_unnegotiated());
    let data = counted_lines(300);
    session.send(Pid::NoLayer3, data.clone()).unwrap();
    lt.process_requests();
    let sent = [(Pid::NoLayer3, data.slice(..256)), (Pid::NoLayer3, data.slice(256..))];
    assert_eq!(i_frames_of(&port_rx), sent);
}

#[test]
fn text_longer_than_n1_goes_out_as_text_in_two_i_frames_on_a_modulo_8_link_whose_peers_xid_was_answered()
 {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(test_link_params());
    let (attachment, session) = session::attach();
    lt.attach(attachment, None);
    deliver(&mut lt, &frame_tx, &xid_offering(&AT_MODULO_8));
    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert!(lt.ctx.segments());
    let _answers = controls(&port_rx);
    let data = counted_lines(300);
    session.send(Pid::NoLayer3, data.clone()).unwrap();
    lt.process_requests();
    let sent = [(Pid::NoLayer3, data.slice(..256)), (Pid::NoLayer3, data.slice(256..))];
    assert_eq!(i_frames_of(&port_rx), sent);
}

#[test]
fn a_segment_on_a_link_that_does_not_segment_is_logged_at_warn_with_the_option_to_set() {
    let (mut lt, frame_tx, _port_rx, _rose_rx) = rose_link(256);
    let last = i_frame_with(0, Pid::SegmentationFragment, &[0x80, 0xF0, b'a']);
    let log = logged(|| deliver(&mut lt, &frame_tx, &last));
    let line = " WARN segment dropped: the link has not agreed to segment and the neighbor \
                does not have the option port=vhf remote=N7LEM local=NJ7P len=3 \
                option=segment_unnegotiated\n";
    assert_eq!(log, line);
}

#[test]
fn a_segment_on_a_link_with_segment_unnegotiated_is_not_logged() {
    let (mut lt, frame_tx, _port_rx, _rose_rx) = linux_rose_link();
    let first = i_frame_with(0, Pid::SegmentationFragment, &[0x81, 0x01, 0x10]);
    assert_eq!(logged(|| deliver(&mut lt, &frame_tx, &first)), "");
}

fn rose_writes(lt: &mut LinkThread, len: usize) {
    lt.handle_request(
        session::Request::Data { pid: Pid::X25Plp, data: Bytes::from(vec![0x20; len]) },
        Writer::Layer3(Owner::Rose),
    );
    lt.offer_held(When::AsItComes);
}

#[test]
fn a_link_made_with_sabm_sends_nothing_of_a_layer_3_packet_longer_than_n1() {
    let (mut lt, frame_tx, port_rx, rose_rx) = rose_link(256);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, b"first"));
    let _rose = next_tapped(&rose_rx).session.expect("ROSE's end");
    rose_writes(&mut lt, 700);
    assert_eq!(i_frames_of(&port_rx), vec![]);
    rose_writes(&mut lt, 200);
    let lengths: Vec<usize> = i_frames_of(&port_rx).iter().map(|(_, info)| info.len()).collect();
    assert_eq!(lengths, [200]);
}

#[test]
fn a_layer_3_packet_a_link_cannot_carry_is_logged_at_warn() {
    let (mut lt, frame_tx, _port_rx, rose_rx) = rose_link(256);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, b"first"));
    let _rose = next_tapped(&rose_rx).session.expect("ROSE's end");
    let line = " WARN a write the link cannot cut is dropped port=vhf remote=N7LEM local=NJ7P \
                error=257 octets is longer than the 256 of an I field on a link that does not \
                segment len=257\n";
    assert_eq!(logged(|| rose_writes(&mut lt, 257)), line);
}

#[test]
fn a_link_whose_peers_xid_was_answered_segments_a_layer_3_packet_longer_than_n1() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(test_link_params());
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Rose, rose_tx);
    deliver(&mut lt, &frame_tx, &xid_offering(&AT_MODULO_8));
    deliver(&mut lt, &frame_tx, &sabm_frame());
    let _answers = controls(&port_rx);
    deliver(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, b"first"));
    let _rose = next_tapped(&rose_rx).session.expect("ROSE's end");
    rose_writes(&mut lt, 700);
    let sent = [
        segment(&[0x82, 0x01], &[0x20; 254]),
        segment(&[0x01], &[0x20; 255]),
        segment(&[0x00], &[0x20; 191]),
    ];
    assert_eq!(i_frames_of(&port_rx), sent);
}

#[test]
fn a_link_whose_peers_xid_was_answered_puts_segments_back_together() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(test_link_params());
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Rose, rose_tx);
    deliver(&mut lt, &frame_tx, &xid_offering(&AT_MODULO_8));
    deliver(&mut lt, &frame_tx, &sabm_frame());
    let _answers = controls(&port_rx);
    let pieces = segments_of_700_octets();
    for frame in peer_i_frames(&pieces, 0, Modulus::Mod8) {
        deliver(&mut lt, &frame_tx, &frame);
    }
    let packet: Bytes = (0..700u32).map(|n| (n % 251) as u8).collect();
    assert_eq!(tapped(&rose_rx), vec![packet]);
}

fn redialed_with_xid(modulus: Modulus) -> Peer {
    let kind = match modulus {
        Modulus::Mod8 => Unnumbered::Sabm,
        Modulus::Mod128 => Unnumbered::Sabme,
    };
    let call = Frame::command_u(id("NJ7P"), id("N7LEM"), kind, Poll::Poll);
    let (mut lt, frame_tx, port_rx, _mgmt_rx) =
        test_link_thread_speaking(params_compressing(false));
    let (attachment, mut session) = session::attach();
    lt.attach(attachment, None);
    deliver(&mut lt, &frame_tx, &call);
    let before = peer_i_frames(&[(Pid::NoLayer3, Bytes::from_static(b"x"))], 0, modulus);
    deliver(&mut lt, &frame_tx, &before[0]);
    let effective = session::Effective { modulus, ..v20() };
    assert_eq!(rest(&mut session), vec![up_with(effective), data_x()]);

    deliver(&mut lt, &frame_tx, &xid_offering(&v22_xid(false)));
    deliver(
        &mut lt,
        &frame_tx,
        &Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabme, Poll::Poll),
    );
    assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
    while port_rx.try_recv().is_ok() {}
    Peer { lt, frame_tx, port_rx, session, ns: 0 }
}

#[test]
fn a_segmented_message_from_a_peer_that_redialed_with_xid_on_a_link_still_up_arrives_whole() {
    for modulus in [Modulus::Mod8, Modulus::Mod128] {
        let mut peer = redialed_with_xid(modulus);
        let (data, pieces) = segments_of(b'z');
        assert_eq!(peer.sends(&pieces), vec![Received::Data { pid: Pid::NoLayer3, data }]);
    }
}

#[test]
fn a_message_to_a_peer_that_redialed_with_xid_on_a_link_still_up_goes_out_in_segments() {
    let mut peer = redialed_with_xid(Modulus::Mod128);
    let (data, pieces) = segments_of(b'z');
    peer.session.send(Pid::NoLayer3, data).unwrap();
    peer.lt.process_requests();
    assert_eq!(i_frames(&peer.port_rx, Modulus::Mod128), pieces);
}

fn beside_a_pid_circuit()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, [session::Session; 2]) {
    let (mut lt, frame_tx, port_rx, circuit) = link_with_a_pid_circuit();
    let (attachment, mut text) = session::attach();
    lt.attach(attachment, None);
    assert_eq!(rest(&mut text), vec![up()]);
    (lt, frame_tx, port_rx, [text, circuit])
}

#[test]
fn each_circuit_on_a_link_has_the_links_figures_and_counts_its_own_writes() {
    let (mut lt, frame_tx, _port_rx, [text, circuit]) = beside_a_pid_circuit();
    text.send(Pid::NoLayer3, Bytes::from_static(b"one")).unwrap();
    text.send(Pid::NoLayer3, Bytes::from_static(b"two")).unwrap();
    circuit.send(Pid::from(0xCC), Bytes::from_static(b"ip")).unwrap();
    stepped(&mut lt, Instant::now());
    let of_text = text.figures();
    assert_eq!((of_text.taken, of_text.sending.unacknowledged), (2, 3));
    assert_eq!(circuit.figures(), session::Figures { taken: 1, ..of_text });
    assert_eq!(circuit.figures().sending.window, NonZeroU8::new(4));

    frame_tx.send(&peer_says(SupervisoryKind::Rnr, 3)).unwrap();
    stepped(&mut lt, Instant::now());
    circuit.send(Pid::from(0xCC), Bytes::from_static(b"held")).unwrap();
    stepped(&mut lt, Instant::now());
    let waiting = [&text, &circuit].map(|end| end.figures()).map(|f| (f.taken, f.sending.unsent));
    assert_eq!(waiting, [(2, 0), (2, 1)]);
}

#[test]
fn a_text_circuit_that_follows_another_on_a_link_counts_its_writes_from_none() {
    let (mut lt, frame_tx, _port_rx, text, _rose) = link_rose_and_text_use();
    text.send(Pid::NoLayer3, Bytes::from_static(b"one")).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(text.figures().taken, 1);
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    drop(text);
    stepped(&mut lt, Instant::now());
    let (attachment, later) = session::attach();
    lt.attach(attachment, None);
    later.send(Pid::NoLayer3, Bytes::from_static(b"two")).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(later.figures().taken, 1);
}

struct Followed {
    lt: LinkThread,
    frame_tx: FrameTx,
    port_rx: crossbeam_channel::Receiver<crate::port::Leaving>,
    follower: session::Session,
    _stays: session::Session,
}

fn followed_after_an_abort(pid: Pid) -> Followed {
    let (mut lt, frame_tx, port_rx, [text, circuit]) = beside_a_pid_circuit();
    let is_text = pid == Pid::NoLayer3;
    let (goes, stays) = if is_text { (text, circuit) } else { (circuit, text) };
    goes.send(pid, Bytes::from_static(b"old")).unwrap();
    stepped(&mut lt, Instant::now());
    let (_reader, writer) = goes.split();
    writer.abort(None);
    stepped(&mut lt, Instant::now());

    let (attachment, mut follower) = session::attach();
    lt.serve(if is_text {
        switch::Served::Session(attachment, None)
    } else {
        switch::Served::Circuit(ip(), attachment, None)
    });
    assert_eq!(rest(&mut follower), vec![up()]);
    follower.send(pid, Bytes::from_static(b"new")).unwrap();
    stepped(&mut lt, Instant::now());
    let old_and_new = [&b"old"[..], b"new"].map(|write| (pid, Bytes::from_static(write)));
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), old_and_new);
    Followed { lt, frame_tx, port_rx, follower, _stays: stays }
}

#[test]
fn a_circuit_that_follows_an_aborted_one_is_not_credited_with_its_acknowledgments() {
    for pid in [Pid::NoLayer3, ip().into()] {
        let Followed { mut lt, frame_tx, follower, .. } = followed_after_an_abort(pid);
        for (nr, acknowledged) in [(1, 0), (2, 1)] {
            frame_tx.send(&peer_says(SupervisoryKind::Rr, nr)).unwrap();
            stepped(&mut lt, Instant::now());
            let figures = follower.figures();
            assert_eq!((figures.taken, figures.acknowledged), (1, acknowledged), "{pid:?}");
        }
    }
}

#[test]
fn what_an_aborted_circuit_wrote_does_not_go_again_for_the_one_that_follows_it() {
    let followed = followed_after_an_abort(ip().into());
    let Followed { mut lt, frame_tx, port_rx, mut follower, .. } = followed;
    deliver(&mut lt, &frame_tx, &sabm_frame());
    let new = [(ip().into(), Bytes::from_static(b"new"))];
    assert_eq!(i_frames_of(&port_rx), new);
    assert_eq!(rest(&mut follower), vec![]);
}

fn attached(lt: &mut LinkThread, paclen: Option<NonZeroU16>) -> session::Session {
    let (attachment, session) = session::attach();
    lt.attach(attachment, paclen);
    session
}

fn counts(session: &session::Session) -> (u64, u64, u64) {
    let figures = session.figures();
    (figures.taken, figures.acknowledged, figures.resets)
}

fn text(pieces: &[&'static str]) -> Vec<(Pid, Bytes)> {
    pieces.iter().map(|piece| (Pid::NoLayer3, Bytes::from_static(piece.as_bytes()))).collect()
}

#[test]
fn a_text_circuit_that_follows_one_the_peer_still_owes_an_acknowledgment_counts_from_none() {
    let (mut lt, frame_tx, port_rx, earlier) = connected_with_session();
    let now = Instant::now();
    earlier.send(Pid::NoLayer3, Bytes::from_static(b"taken")).unwrap();
    stepped(&mut lt, now);
    for frame in [peer_says(SupervisoryKind::Rr, 1), sabm_frame()] {
        frame_tx.send(&frame).unwrap();
        stepped(&mut lt, now);
    }
    while port_rx.try_recv().is_ok() {}
    earlier.send(Pid::NoLayer3, Bytes::from_static(b"old")).unwrap();
    stepped(&mut lt, now);
    assert_eq!(counts(&earlier), (2, 1, 1));
    earlier.disconnect().unwrap();
    stepped(&mut lt, now);

    let later = attached(&mut lt, None);
    step_now(&mut lt);
    assert_eq!(counts(&later), (0, 0, 0));
    later.send(Pid::NoLayer3, Bytes::from_static(b"new")).unwrap();
    stepped(&mut lt, now);
    assert_eq!(i_frames_of(&port_rx), text(&["old", "new"]));
    for (nr, counted) in [(1, (1, 0, 0)), (2, (1, 1, 0))] {
        frame_tx.send(&peer_says(SupervisoryKind::Rr, nr)).unwrap();
        stepped(&mut lt, now);
        assert_eq!(counts(&later), counted);
    }
}

#[test]
fn a_text_circuit_that_follows_one_still_owed_data_is_cut_at_the_paclen_it_asked_for() {
    let (mut lt, _frame_tx, port_rx, earlier) = connected_with_session();
    earlier.send(Pid::NoLayer3, Bytes::from_static(b"old")).unwrap();
    earlier.disconnect().unwrap();
    stepped(&mut lt, Instant::now());

    let later = attached(&mut lt, NonZeroU16::new(3));
    later.send(Pid::NoLayer3, Bytes::from_static(b"abcdefgh")).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(later.figures().paclen, Bounded::new(3));
    assert_eq!(i_frames_of(&port_rx), text(&["old", "abc", "def", "gh"]));
}

#[test]
fn what_a_text_circuit_wrote_and_the_link_had_not_read_goes_before_what_the_next_one_writes() {
    let (mut lt, frame_tx, port_rx, earlier) = connected_with_session();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    earlier.send(Pid::NoLayer3, Bytes::from_static(b"one")).unwrap();
    earlier.send(Pid::NoLayer3, Bytes::from_static(b"two")).unwrap();
    drop(earlier);
    stepped(&mut lt, Instant::now());

    let later = attached(&mut lt, None);
    later.send(Pid::NoLayer3, Bytes::from_static(b"new")).unwrap();
    stepped(&mut lt, Instant::now());
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rr, 0));
    assert_eq!(i_frames_of(&port_rx), text(&["one", "two", "new"]));
}

#[test]
fn text_that_waited_in_the_window_is_read_by_the_circuit_that_was_there_and_not_by_the_next() {
    let (mut lt, frame_tx, _port_rx, mut earlier) = connected_with_session();
    assert_eq!(rest(&mut earlier), [up()]);
    earlier.send(Pid::NoLayer3, Bytes::from_static(b"old")).unwrap();
    earlier.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    for (ns, digit) in [0, 1, 2, 3, 4, 5, 6, 7, 0].into_iter().zip(b'0'..) {
        deliver(&mut lt, &frame_tx, &i_frame(ns, &[digit]));
    }

    let mut later = attached(&mut lt, None);
    let data = |digit: &'static str| Received::Data {
        pid: Pid::NoLayer3,
        data: Bytes::from_static(digit.as_bytes()),
    };
    let mut read: Vec<_> = ["0", "1", "2", "3", "4", "5", "6", "7", "8"].map(data).into();
    read.push(Received::Closed(Closed::Local));
    assert_eq!(rest(&mut earlier), read);
    assert_eq!(rest(&mut later), [up()]);
}

#[test]
fn what_a_text_circuit_left_queued_is_given_up_after_n2_polls_of_a_busy_peer_and_the_next_stays() {
    let (mut lt, frame_tx, port_rx, earlier) = connected_with_session();
    deliver(&mut lt, &frame_tx, &peer_says(SupervisoryKind::Rnr, 0));
    earlier.send(Pid::NoLayer3, Bytes::from_static(b"old")).unwrap();
    earlier.disconnect().unwrap();
    stepped(&mut lt, Instant::now());

    let mut later = attached(&mut lt, None);
    later.send(Pid::NoLayer3, Bytes::from_static(b"new")).unwrap();
    stepped(&mut lt, Instant::now());
    stays_busy_for(&mut lt, &frame_tx, 10);
    let now = t1_runs_out(&mut lt);
    assert_not_released(&lt, &port_rx);

    let seq = Seq::zero(Modulus::Mod8);
    let ready = Frame::response_s(id("NJ7P"), id("N7LEM"), SupervisoryKind::Rr, seq, Final::Final);
    frame_tx.send(&ready).unwrap();
    stepped(&mut lt, now);
    assert_eq!(i_frames_of(&port_rx), text(&["new"]));
    assert_eq!(rest(&mut later), [up()]);
}

#[test]
fn an_abort_of_a_text_circuit_waits_for_what_the_one_before_it_had_sent() {
    let (mut lt, frame_tx, port_rx, earlier) = connected_with_session();
    earlier.send(Pid::NoLayer3, Bytes::from_static(b"old")).unwrap();
    earlier.disconnect().unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(i_frames_of(&port_rx), text(&["old"]));

    let later = attached(&mut lt, None);
    let (mut reader, writer) = later.split();
    assert_eq!(reader.try_recv(), Ok(Some(up())));
    writer.abort(None);
    step_now(&mut lt);
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(Closed::Local))));
    assert_eq!(controls(&port_rx), []);
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(controls(&port_rx), [disc()]);
}

#[test]
fn what_netrom_left_on_the_air_goes_again_and_is_not_counted_for_its_next_end() {
    let (mut lt, frame_tx, port_rx, _text, router) = shared_link();
    router.send(Pid::NetRom, Bytes::from_static(b"old")).unwrap();
    router.disconnect().unwrap();
    stepped(&mut lt, Instant::now());

    let (attachment, later) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Netrom, attachment));
    step_now(&mut lt);
    assert_eq!(counts(&later), (0, 0, 0));
    while port_rx.try_recv().is_ok() {}
    peer_starts_the_link_over(&mut lt, &frame_tx);
    assert_eq!(i_frames_of(&port_rx), [(Pid::NetRom, Bytes::from_static(b"old"))]);
    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    stepped(&mut lt, Instant::now());
    assert_eq!(counts(&later), (0, 0, 0));
}

#[test]
fn what_rose_wrote_by_its_last_end_does_not_go_again_on_a_link_that_has_started_over() {
    let mut link = Layer3::beside_text();
    link.writes(Owner::Rose, &Bytes::from_static(b"old"));
    link.rose.disconnect().unwrap();
    stepped(&mut link.lt, Instant::now());
    let (attachment, _later) = session::attach();
    link.lt.serve(switch::Served::Layer3(Owner::Rose, attachment));
    assert_eq!(link.sent(), [(Pid::X25Plp, Bytes::from_static(b"old"))]);

    peer_starts_the_link_over(&mut link.lt, &link.frame_tx);
    assert_eq!(link.sent(), []);
    let _started_over = rose_begins_again(&link.rose_rx);
}

fn asked_by(lt: &mut LinkThread, by: Writer, ask: Ask<Setting>) -> Option<Setting> {
    let (tuning, mut replied) = session::Tuning::new(ask);
    lt.handle_request(session::Request::Ax25(tuning), by);
    replied.try_recv().expect("every option asked about is answered")
}

#[test]
fn a_paclen_set_on_a_pid_circuit_cuts_what_it_writes_and_not_the_text() {
    let (mut lt, _frame_tx, port_rx, text) = connected_at(Modulus::Mod128, false);
    let (attachment, circuit) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), attachment, None));
    let paclen = |n| Setting::Paclen(Bounded::new(n).unwrap());
    let set = asked_by(&mut lt, Writer::Client(ip()), Ask::Set(paclen(4)));
    assert_eq!(set, Some(paclen(4)));
    let read = [Writer::Client(ip()), Writer::Text]
        .map(|by| asked_by(&mut lt, by, Ask::Get(OptionName::Paclen)));
    assert_eq!(read, [Some(paclen(4)), Some(paclen(256))]);
    assert_eq!([&text, &circuit].map(|end| end.figures().paclen), [256, 4].map(Bounded::new));

    circuit.send(Pid::from(0xCC), Bytes::from_static(b"abcde")).unwrap();
    stepped(&mut lt, Instant::now());
    text.send(Pid::NoLayer3, Bytes::from_static(b"abcde")).unwrap();
    stepped(&mut lt, Instant::now());
    let sent = [
        segment(&[0x81, 0xCC], b"ab"),
        segment(&[0x00], b"cde"),
        (Pid::NoLayer3, Bytes::from_static(b"abcde")),
    ];
    assert_eq!(i_frames(&port_rx, Modulus::Mod128), sent);
}

#[test]
fn a_text_call_that_joins_a_link_has_its_own_paclen_and_not_that_of_the_text_before_it() {
    let (mut lt, _frame_tx, port_rx, _circuit) = link_with_a_pid_circuit();
    let (attachment, first) = session::attach();
    lt.serve(switch::Served::Session(attachment, NonZeroU16::new(2)));
    first.disconnect().unwrap();
    stepped(&mut lt, Instant::now());

    let (attachment, second) = session::attach();
    lt.serve(switch::Served::Session(attachment, NonZeroU16::new(3)));
    second.send(Pid::NoLayer3, Bytes::from_static(b"abcdefgh")).unwrap();
    stepped(&mut lt, Instant::now());
    let sent = [&b"abc"[..], b"def", b"gh"].map(|data| (Pid::NoLayer3, Bytes::from_static(data)));
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), sent);
    assert_eq!(second.figures().paclen, Bounded::new(3));
}

#[test]
fn everyone_on_a_link_has_what_the_link_has_now_when_the_peer_has_set_it_up_again() {
    let (mut lt, frame_tx, _port_rx, text) = connected_at(Modulus::Mod128, false);
    let (attachment, circuit) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), attachment, None));
    let (attachment, netrom) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Netrom, attachment));
    step_now(&mut lt);
    let link = |ends: [&session::Session; 3]| ends.map(|end| end.figures().link);
    let v22 = session::Effective {
        modulus: Modulus::Mod128,
        largest_packet: 32_639,
        segments: true,
        ..v20()
    };
    assert_eq!(link([&text, &circuit, &netrom]), [Some(v22); 3]);
    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert_eq!(link([&text, &circuit, &netrom]), [Some(v20()); 3]);
}

#[test]
fn on_a_v20_link_that_segments_only_text_is_held_to_n1() {
    let (mut lt, _frame_tx, _port_rx, mut text) =
        connected_with_session_speaking(segmenting_unnegotiated());
    assert_eq!(text.try_recv(), Some(segmenting_up()));
    let (attachment, mut circuit) = session::attach();
    lt.serve(switch::Served::Circuit(ip(), attachment, None));
    let longer = session::Effective { largest_packet: 32_639, segments: true, ..v20() };
    assert_eq!(circuit.try_recv(), Some(up_with(longer)));
    step_now(&mut lt);
    let largest = |end: &session::Session| end.figures().link.map(|link| link.largest_packet);
    assert_eq!([&text, &circuit].map(largest), [Some(256), Some(32_639)]);
}

#[test]
fn a_message_in_segments_the_old_link_took_is_put_together_though_a_sabm_ends_segmenting() {
    let (mut lt, frame_tx, _port_rx, mut session) = connected_at(Modulus::Mod128, false);
    let line = |n: usize| (Pid::NoLayer3, Bytes::from(vec![b'0' + n as u8]));
    let (data, segments) = segments_of(b'z');
    let frames: Vec<_> = (0..=UP_CAPACITY).map(line).chain(segments).collect();
    for frame in peer_i_frames(&frames, 0, Modulus::Mod128) {
        deliver(&mut lt, &frame_tx, &frame);
    }
    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert_eq!(rest(&mut session).len(), UP_CAPACITY);
    step_now(&mut lt);
    let (pid, last) = line(UP_CAPACITY);
    assert_eq!(
        rest(&mut session),
        [
            Received::Data { pid, data: last },
            Received::Data { pid, data },
            Received::Reset(Reset::Remote),
        ]
    );
}

#[test]
fn a_write_the_new_link_cannot_send_is_dropped_and_the_one_behind_it_goes_at_once() {
    let (mut lt, frame_tx, port_rx, _session) = connected_at(Modulus::Mod128, false);
    rose_calls_survive_resets_by_n7lem(&lt);
    let (attachment, _rose) = session::attach();
    lt.serve(switch::Served::Layer3(Owner::Rose, attachment));
    rose_writes(&mut lt, 700);
    rose_writes(&mut lt, 200);
    let lengths = |frames: Vec<(Pid, Bytes)>| -> Vec<usize> {
        frames.iter().map(|(_, info)| info.len()).collect()
    };
    assert_eq!(lengths(i_frames(&port_rx, Modulus::Mod128)), [256, 256, 192, 200]);
    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert_eq!(i_frames(&port_rx, Modulus::Mod8), [(Pid::X25Plp, Bytes::from(vec![0x20; 200]))]);
}

#[test]
fn a_peers_link_a_network_layer_uses_is_not_ended_by_the_quiet_time() {
    let (mut lt, frame_tx, port_rx) = peers_link();
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Rose, rose_tx);
    let t0 = lt.timing.now;
    let at = t0 + Duration::from_secs(100);
    hear_at(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, b"rose"), at);
    let rose = next_tapped(&rose_rx).session.expect("ROSE's end");
    assert!(!disc_by(&mut lt, &port_rx, t0 + Duration::from_secs(300)));
    assert!(!disc_by(&mut lt, &port_rx, t0 + Duration::from_secs(599)));

    rose.disconnect().unwrap();
    stepped(&mut lt, t0 + Duration::from_secs(600));
    assert!(controls(&port_rx).iter().any(is_disc));
}

fn text_beside_a_tap(
    owner: Owner,
    compression: bool,
) -> (Peer, session::Session, crossbeam_channel::Receiver<switch::FromLink>) {
    let mut peer = Peer::connected(compression);
    let (tap, tapped) = crossbeam_channel::unbounded();
    peer.lt.runs_with_tap(owner, tap);
    let (attachment, end) = session::attach();
    peer.lt.serve(switch::Served::Layer3(owner, attachment));
    (peer, end, tapped)
}

fn hangs_up(peer: &mut Peer) -> Vec<Received> {
    peer.session.disconnect().unwrap();
    peer.lt.process_requests();
    rest(&mut peer.session)
}

#[test]
fn a_text_circuit_that_ends_leaves_a_packet_arriving_in_segments_for_rose_whole() {
    let (mut peer, _rose, rose_rx) = text_beside_a_tap(Owner::Rose, false);
    let segments = segments_of_700_octets();
    assert_eq!(peer.sends(&segments[..2]), vec![]);
    assert_eq!(hangs_up(&mut peer), vec![Received::Closed(Closed::Local)]);
    peer.sends(&segments[2..]);
    let packet: Bytes = (0..700u32).map(|n| (n % 251) as u8).collect();
    assert_eq!(tapped(&rose_rx), vec![packet]);
}

#[test]
fn a_text_circuit_that_ends_leaves_a_compressed_batch_arriving_for_netrom_whole() {
    let (mut peer, _netrom, netrom_rx) = text_beside_a_tap(Owner::Netrom, true);
    let data = counted_lines(2_000);
    let batch = compressed_batch_under(Pid::NetRom, &data);
    assert_eq!(peer.sends(&batch[..1]), vec![]);
    assert_eq!(hangs_up(&mut peer), vec![Received::Closed(Closed::Local)]);
    peer.sends(&batch[1..]);
    assert_eq!(tapped(&netrom_rx), vec![data]);
}

#[test]
fn a_text_circuit_that_ends_part_way_through_a_message_of_its_own_is_told_it_is_lost() {
    let (mut peer, _rose, _rose_rx) = text_beside_a_tap(Owner::Rose, false);
    let (_, segments) = segments_of(b'z');
    assert_eq!(peer.sends(&segments[..1]), vec![]);
    let told = [Received::Lost(session::Loss::Reassembly), Received::Closed(Closed::Local)];
    assert_eq!(hangs_up(&mut peer), told);

    let (mut peer, _netrom, _netrom_rx) = text_beside_a_tap(Owner::Netrom, true);
    let batch = compressed_batch_under(Pid::NoLayer3, &counted_lines(2_000));
    assert_eq!(peer.sends(&batch[..1]), vec![]);
    let told = [Received::Lost(session::Loss::Interleaved), Received::Closed(Closed::Local)];
    assert_eq!(hangs_up(&mut peer), told);
}

#[test]
fn what_a_network_layer_hears_on_a_link_puts_off_the_end_of_a_quiet_text_circuit() {
    let (mut lt, frame_tx, _port_rx, mut text, _rose) = link_rose_and_text_use();
    let (rose_tx, _rose_rx) = crossbeam_channel::unbounded();
    lt.runs_with_tap(Owner::Rose, rose_tx);
    let up_at = lt.timing.last_data.expect("the link came up");
    let heard_at = up_at + Duration::from_secs(400);
    hear_at(&mut lt, &frame_tx, &i_frame_with(0, Pid::X25Plp, b"rose"), heard_at);
    lt.reap_if_idle_at(up_at + KILL_TIMEOUT);
    assert_eq!(text.try_recv(), None);
    lt.reap_if_idle_at(heard_at + KILL_TIMEOUT - Duration::from_secs(1));
    assert_eq!(text.try_recv(), None);
    lt.reap_if_idle_at(heard_at + KILL_TIMEOUT);
    assert_eq!(text.try_recv(), Some(Received::Closed(Closed::Idle)));
}

fn told_to_quiesce(lt: &mut LinkThread) {
    assert!(lt.step(Woke::Control(Ok(switch::Control::Quiesce)), Instant::now()));
}

#[test]
fn a_link_that_quiesces_disconnects_once_what_was_written_is_acknowledged_and_says_why() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    session.send(Pid::NoLayer3, Bytes::from_static(b"73")).unwrap();

    told_to_quiesce(&mut lt);
    assert_eq!(controls(&port_rx), vec![], "what the session wrote has not been read yet");
    let woke = lt.poll().expect("the session's write wakes the link");
    assert!(lt.step(woke, Instant::now()));
    assert_eq!(i_frame_info(&port_rx), b"73");
    assert_eq!(controls(&port_rx), vec![], "nor acknowledged");

    frame_tx.send(&peer_says(SupervisoryKind::Rr, 1)).unwrap();
    let woke = lt.poll().expect("the acknowledgment wakes the link");
    assert!(lt.step(woke, Instant::now()));
    assert_eq!(controls(&port_rx), vec![disc()]);
    assert!(lt.step(Woke::ChannelClear, Instant::now()));
    assert_eq!(controls(&port_rx), vec![], "the DISC is sent once");

    let ua = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Ua, Final::Final);
    frame_tx.send(&ua).unwrap();
    let woke = lt.poll().expect("the UA wakes the link");
    assert!(!lt.step(woke, Instant::now()), "the link is finished");
    assert_eq!(session.try_recv(), Some(Received::Closed(Closed::DaemonShutdown)));
}

fn answers(lt: &mut LinkThread, frame_tx: &FrameTx, kind: Unnumbered) {
    deliver(lt, frame_tx, &Frame::response_u(id("NJ7P"), id("N7LEM"), kind, Final::Final));
}

fn quiescing_with_text_out()
-> (LinkThread, FrameTx, crossbeam_channel::Receiver<crate::port::Leaving>, session::Session) {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    session.send(Pid::NoLayer3, Bytes::from_static(b"73")).unwrap();
    lt.process_requests();
    assert_eq!(i_frame_info(&port_rx), b"73");
    told_to_quiesce(&mut lt);
    assert_eq!(controls(&port_rx), vec![]);
    (lt, frame_tx, port_rx, session)
}

#[test]
fn a_link_the_far_end_never_answers_while_it_quiesces_says_packetd_is_stopping() {
    let (mut lt, _frame_tx, _port_rx, mut session) = quiescing_with_text_out();
    while let Some(at) = lt.timing.timers.at(TimerId::T1) {
        assert_eq!(rest(&mut session), vec![]);
        lt.fire_expired_timers_at(at);
    }
    assert_eq!(rest(&mut session), vec![Received::Closed(Closed::DaemonShutdown)]);
}

#[test]
fn a_link_hung_up_on_before_it_quiesced_says_packetd_is_stopping() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    session.disconnect().unwrap();
    lt.process_requests();
    assert_eq!(controls(&port_rx), vec![disc()]);

    told_to_quiesce(&mut lt);
    assert_eq!(controls(&port_rx), vec![], "the DISC is sent once");
    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(rest(&mut session), vec![Received::Closed(Closed::DaemonShutdown)]);
}

#[test]
fn a_link_being_disconnected_as_idle_when_it_quiesces_says_packetd_is_stopping() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    let up_at = lt.timing.last_data.expect("the link came up");
    lt.reap_if_idle_at(up_at + KILL_TIMEOUT);
    assert_eq!(controls(&port_rx), vec![disc()]);

    told_to_quiesce(&mut lt);
    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(rest(&mut session), vec![Received::Closed(Closed::DaemonShutdown)]);
}

#[test]
fn a_text_circuit_that_ends_before_its_link_while_the_link_quiesces_says_packetd_is_stopping() {
    let ends_as_idle = |link: &mut Layer3| link.lt.reap_if_idle_at(Instant::now() + KILL_TIMEOUT);
    let hangs_up = |link: &mut Layer3| {
        link.text.disconnect().unwrap();
        link.lt.process_requests();
        link.hears(&peer_says(SupervisoryKind::Rr, 1));
    };
    for ends in [ends_as_idle, hangs_up] {
        let mut link = Layer3::beside_text();
        link.writes(Owner::Rose, &Bytes::from_static(b"plp"));
        told_to_quiesce(&mut link.lt);
        ends(&mut link);
        assert_eq!(rest(&mut link.text), vec![Received::Closed(Closed::DaemonShutdown)]);
        assert_eq!(rest(&mut link.rose), vec![]);
    }
}

#[test]
fn a_link_the_far_end_ends_while_it_quiesces_says_what_the_far_end_did() {
    for (ends, why) in [
        (disc_frame(), Closed::Normal),
        (
            Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Dm, Final::NotFinal),
            Closed::NoLink,
        ),
    ] {
        let (mut lt, frame_tx, _port_rx, mut session) = quiescing_with_text_out();
        deliver(&mut lt, &frame_tx, &ends);
        assert_eq!(rest(&mut session), vec![Received::Closed(why)]);
    }
}

#[test]
fn a_link_that_fails_while_it_quiesces_is_a_link_failure() {
    let (mut lt, _frame_tx, _port_rx, mut session) = quiescing_with_text_out();
    lt.handle_indication(Indication::Error { code: ErrorCode::V });
    assert_eq!(rest(&mut session), vec![Received::Closed(Closed::LinkFailure)]);
}

#[test]
fn a_link_let_go_after_a_frmr_when_it_quiesces_is_not_asked_for_again() {
    let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
    assert_eq!(session.try_recv(), Some(up()));
    answers(&mut lt, &frame_tx, Unnumbered::Frmr);
    assert_eq!(controls(&port_rx), vec![disc()]);

    told_to_quiesce(&mut lt);
    answers(&mut lt, &frame_tx, Unnumbered::Ua);
    assert_eq!(controls(&port_rx), vec![]);
    assert_eq!(rest(&mut session), vec![Received::Closed(Closed::DaemonShutdown)]);
}

#[test]
fn a_link_with_no_session_that_quiesces_disconnects_at_once() {
    let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
    deliver(&mut lt, &frame_tx, &sabm_frame());
    assert!(is_ua(sent(&port_rx, "the UA").control()));
    told_to_quiesce(&mut lt);
    assert_eq!(controls(&port_rx), vec![disc()]);
}

#[test]
fn a_link_that_quiesces_does_not_wait_out_the_lifetime_of_a_call_given_up() {
    let key: LinkKey = LinkKey::between(port::num(1), "N7LEM", "NJ7P");
    let (attachment, _session) = session::attach();
    let frame_lifetime = Some(Duration::from_secs(60));
    let link_params = LinkParams { version: Version::V20, frame_lifetime, ..test_link_params() };
    let origin = switch::Origin {
        route: switch::Route::through(std::vec![]),
        opened: switch::Opened::Outbound,
    };
    let served = switch::Served::Session(attachment, None);
    let (mut lt, frame_tx, port_rx, _mgmt_rx) =
        link_thread_of(born(key, link_params, origin, served), Instant::now());
    port_rx.try_recv().expect("the SABM");
    let dm = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Dm, Final::Final);
    deliver(&mut lt, &frame_tx, &dm);
    assert!(!lt.finished(), "the link waits out the lifetime");
    assert!(!lt.step(Woke::Control(Ok(switch::Control::Quiesce)), Instant::now()));
    assert_eq!(controls(&port_rx), vec![]);
}

#[cfg(test)]
mod properties;
