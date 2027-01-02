// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use proptest::prelude::*;
use protocol::rose::state::Workarounds;
use strum::IntoEnumIterator;
use urf::ax25;
use urf::rose::Addresses;
use urf::rose::codec::facility::{Facilities, Failed, Party};
use urf::rose::codec::packet::{ResetCause, RestartCause};
use urf::rose::wire::Workaround;
use urf::station::testing::id;
use urf::station::wire::NeighborOptions;

use super::{Address, Cause, Dial, Lci, Packet, PacketBody, Picked, Setting, station};
use crate::neighbor::Linked as _;
use crate::served::Thread as _;

mod calls;
mod channels;
mod goodbyes;
mod neighbors;
mod routing;
mod stream;
mod switched;

const SWITCHED_AT: jiff::Timestamp = jiff::Timestamp::constant(1_766_400_000, 0);

/// What a ROSE thread for this node at `address`, with no neighbors,
/// is given, the switch it is on, and where its links send it ROSE.
fn switched_at() -> jiff::Timestamp {
    SWITCHED_AT
}

fn setup_at(
    address: &str,
) -> (super::Setup, crate::switch::Handle, crossbeam_channel::Sender<crate::switch::FromLink>) {
    let node = id("NJ7P-3");
    let (switch, _mgmt_rx) =
        crate::switch::Handle::new(std::sync::Arc::new(std::collections::BTreeMap::new()), node);
    let (tap_tx, tap) = crossbeam_channel::unbounded();
    let setup = super::Setup {
        switch: switch.clone(),
        address: address.parse::<Address>().expect("an address"),
        node,
        routes: protocol::rose::route::Routes::default(),
        far_ends: Default::default(),
        params: protocol::rose::state::Params::default(),
        out_of_order: crate::config::OUT_OF_ORDER,
        random: || 0xA5,
        clock: switched_at,
        coverage: vec![],
        user_port: None,
        user_link_resets: true,
        tap,
    };
    (setup, switch, tap_tx)
}

/// A ROSE thread for this node at `address`, with no neighbors.
fn rose_at(address: &str) -> (super::Rose, crate::switch::Handle) {
    let (setup, switch, _tap_tx) = setup_at(address);
    let (_handle, rose) = super::build(setup, std::time::Instant::now());
    (rose, switch)
}

/// A call to this node's own address is served here.
///
/// It used to go to `routes.neighbors_for`, which either found no
/// route or sent the call out to come straight back.
#[test]
fn a_call_to_our_own_address_is_served_over_the_loopback() {
    let here = "2043651001";
    let (mut rose, switch) = rose_at(here);
    let (_listener, calls) = switch.listeners().open(
        crate::listener::Kind::Rose,
        crate::listener::Address::Rose {
            address: here.parse::<Address>().expect("an address"),
            ax25: Some(id("NJ7P-3")),
        },
        crate::listener::Ports::Every,
    );

    let (attachment, mut caller) = crate::session::attach();
    let user = id("N7LEM");
    rose.connect(from(user), dial(here, id("NJ7P-3")), attachment);

    let crate::listener::Incoming::Rose { through, called, held, .. } =
        calls.try_take().expect("offered to the listener for our address")
    else {
        panic!("a ROSE call over the loopback is a Rose");
    };
    assert_eq!(through.port, crate::port::LOCAL, "it arrived on the loopback");
    assert_eq!(called, here.parse::<Address>().expect("an address"));

    // And the caller is connected, not refused.
    let _callee = held.answer().blocking_recv().expect("answered").expect("accepted");
    let connected = testkit::polled(std::time::Duration::from_secs(5), || caller.try_recv())
        .expect("nothing was said");
    assert_eq!(
        connected,
        crate::session::Received::Connected(crate::session::Established::Loopback)
    );
}

const HERE: &str = "2043651001";
/// VK2DOT's address: a neighbor's in the thread tests, beyond R in the
/// switching tests.
const THERE: &str = "2043651002";
const ELSEWHERE: &str = "2043651009";
const HEARD_WITHIN: Duration = Duration::from_secs(5);

fn from(ax25: station::Id) -> urf::rose::wire::Station {
    urf::rose::wire::Station { address: address(HERE), ax25 }
}

fn dial(to: &str, called: station::Id) -> Dial {
    Dial {
        destination: address(to),
        called: Some(called),
        via: urf::rose::wire::Digipeaters::DIRECT,
        options: urf::packet::wire::Settings::default(),
        user_data: Default::default(),
    }
}

fn address(digits: &str) -> Address {
    digits.parse().expect("an address")
}

fn far_end(prefix: &str, digits: u32, workarounds: Workarounds) -> protocol::rose::far_end::Table {
    [(address(prefix).prefix(digits), workarounds)].into_iter().collect()
}

fn lci(n: u16) -> Lci {
    Lci::try_from(n).expect("a channel")
}

fn cleared_here(lci: Lci, cause: Cause, diagnostic: u8, at: &Failed) -> Packet {
    let facilities = at.encode().into();
    Packet { lci, body: PacketBody::ClearRequest { cause, diagnostic, facilities } }
}

fn refused_here(lci: Lci, cause: Cause, at: &Failed) -> Packet {
    cleared_here(lci, cause, 0, at)
}

/// This node's callsign.
fn node() -> station::Id {
    id("NJ7P-3")
}

/// Where this node's refusals say the call failed.
fn here() -> Failed {
    Failed { call: node(), address: address(HERE) }
}

fn clear_request(cause: Cause) -> PacketBody {
    PacketBody::ClearRequest { cause, diagnostic: 0, facilities: bytes::Bytes::new() }
}

fn invalid_for_state_p1() -> PacketBody {
    PacketBody::ClearRequest {
        cause: Cause::LocalProcedure,
        diagnostic: 20,
        facilities: bytes::Bytes::new(),
    }
}

fn link_to(via: super::Via<crate::port::Num>) -> crate::switch::LinkKey {
    crate::switch::LinkKey { port: via.port, remote: via.id, local: node() }
}

/// A neighbor this node has a link with: where it is, and the far end
/// of that link, which reads what the ROSE thread sends it.
struct Neighbor {
    via: super::Via<crate::port::Num>,
    link: crate::session::Attachment,
}

impl Neighbor {
    /// `call` on port 1, and the thread's end of its link, which goes
    /// with the first frame off it.
    fn new(call: &str) -> (Self, crate::session::Session) {
        let via = super::Via {
            id: call.parse::<station::Id>().expect("a station"),
            port: crate::port::num(1),
        };
        let (link, session) = crate::session::attach();
        (Self { via, link }, session)
    }

    /// `call`'s link, adopted by `rose` with its first frame, a
    /// RESTART REQUEST, whose confirmation is read off.
    fn linked(rose: &mut super::Rose, call: &str) -> Self {
        let (neighbor, session) = Self::new(call);
        rose.on_tapped(neighbor.tapped(Some(session), &restart_request()));
        assert_eq!(neighbor.heard(), vec![restart_confirmation()]);
        neighbor
    }

    /// `packet` off this neighbor's link, with the link itself the
    /// first time.
    fn tapped(
        &self,
        session: Option<crate::session::Session>,
        packet: &Packet,
    ) -> crate::switch::Tapped {
        crate::switch::Tapped { key: link_to(self.via), data: packet.encode().into(), session }
    }

    fn sends_octets(&self, rose: &mut super::Rose, octets: &[u8]) {
        rose.on_tapped(crate::switch::Tapped {
            key: link_to(self.via),
            data: bytes::Bytes::copy_from_slice(octets),
            session: None,
        });
    }

    /// The neighbor sends `rose` `packet`.
    fn sends(&self, rose: &mut super::Rose, packet: &Packet) {
        rose.on_tapped(self.tapped(None, packet));
    }

    /// What the ROSE thread has sent this neighbor since last asked.
    fn heard(&self) -> Vec<Packet> {
        self.link
            .all_asked()
            .into_iter()
            .map(|request| {
                let crate::session::Request::Data { data, .. } = request else {
                    panic!("ROSE asked for {request:?}");
                };
                Packet::parse(&data).expect("ROSE's own packet")
            })
            .collect()
    }

    fn heard_octets(&self) -> Vec<Vec<u8>> {
        self.link
            .all_asked()
            .into_iter()
            .map(|request| {
                let crate::session::Request::Data { data, .. } = request else {
                    panic!("ROSE asked for {request:?}");
                };
                data.to_vec()
            })
            .collect()
    }

    /// The next packet a running ROSE thread sends this neighbor.
    fn next_heard(&self) -> Packet {
        match self.link.requests().recv_timeout(HEARD_WITHIN).map(crate::session::Request::from) {
            Ok(crate::session::Request::Data { data, .. }) => {
                Packet::parse(&data).expect("a ROSE packet")
            }
            other => panic!("expected a packet for {}, got {other:?}", self.via.id),
        }
    }
}

/// A neighbor's RESTART REQUEST on its link.
fn restart_request() -> Packet {
    Packet {
        lci: Lci::ZERO,
        body: PacketBody::RestartRequest { cause: RestartCause::DteOriginated, diagnostic: 0 },
    }
}

fn restart_confirmation() -> Packet {
    Packet { lci: Lci::ZERO, body: PacketBody::RestartConfirmation }
}

fn call_option(option: Workaround) -> NeighborOptions {
    NeighborOptions { call: BTreeSet::from([option]), ..NeighborOptions::default() }
}

fn no_diagnostics() -> NeighborOptions {
    NeighborOptions { no_diagnostics: true, ..NeighborOptions::default() }
}

// --- a running thread with one neighbor ---

/// A ROSE thread at [`HERE`], VK2DOT at [`THERE`] its neighbor: the
/// thread, where VK2DOT's link sends it ROSE, and VK2DOT.
struct Neighbored {
    rose: super::Handle,
    thread: std::thread::JoinHandle<()>,
    tap: crossbeam_channel::Sender<crate::switch::FromLink>,
    vk2dot: Neighbor,
}

impl Neighbored {
    /// VK2DOT calls NJ7P-3 at [`HERE`] on channel 1 and the call is
    /// taken: the session it was given to.
    fn call_taken() -> (Self, crate::session::Session) {
        let (neighbored, held) = Self::call_held();
        let session = held.answer().blocking_recv().expect("answered").expect("accepted");
        assert_eq!(
            neighbored.vk2dot.next_heard(),
            Packet { lci: lci(1), body: PacketBody::CallAccepted }
        );
        (neighbored, session)
    }

    /// VK2DOT calls NJ7P-3 at [`HERE`] on channel 1 and the call is
    /// offered held, unanswered.
    fn call_held() -> (Self, crate::served::Held<urf::rose::wire::Setting>) {
        Self::call_held_with(protocol::rose::state::Params::default())
    }

    fn call_held_with(
        params: protocol::rose::state::Params,
    ) -> (Self, crate::served::Held<urf::rose::wire::Setting>) {
        let (setup, _switch, tap) = setup_at(HERE);
        Self::call_held_by(super::Setup { params, ..setup }, tap)
    }

    fn call_held_through_vk2dot_with(
        options: NeighborOptions,
    ) -> (Self, crate::served::Held<urf::rose::wire::Setting>) {
        let (switch, _mgmt_rx) = switch_on_port_1();
        let vk2dot = crate::port::Neighbor {
            via: urf::ax25::wire::Path::DIRECT,
            mode: None,
            max_calls: None,
            options,
        };
        let mac = switch.mac(crate::port::num(1)).expect("port 1");
        mac.neighbors_are(std::collections::BTreeMap::from([(id("VK2DOT"), vk2dot)]));
        let (setup, _, tap) = setup_at(HERE);
        Self::call_held_by(super::Setup { switch, ..setup }, tap)
    }

    fn call_held_from_a_far_end_with(
        workarounds: Workarounds,
    ) -> (Self, crate::served::Held<urf::rose::wire::Setting>) {
        let (setup, _switch, tap) = setup_at(HERE);
        let far_ends = far_end(THERE, 10, workarounds);
        Self::call_held_by(super::Setup { far_ends, ..setup }, tap)
    }

    fn call_held_by(
        setup: super::Setup,
        tap: crossbeam_channel::Sender<crate::switch::FromLink>,
    ) -> (Self, crate::served::Held<urf::rose::wire::Setting>) {
        let (_listener, calls) = setup.switch.listeners().open(
            crate::listener::Kind::Rose,
            crate::listener::Address::Rose { address: address(HERE), ax25: Some(id("NJ7P-3")) },
            crate::listener::Ports::Every,
        );
        let (rose, thread) = super::start(setup).expect("the ROSE thread");
        let (vk2dot, link_session) = Neighbor::new("VK2DOT");
        let neighbored = Self { rose, thread, tap, vk2dot };
        neighbored.tapped(Some(link_session), &restart_request());
        assert_eq!(neighbored.vk2dot.next_heard(), restart_confirmation());
        let party = |at: &str, call: &str| Party {
            address: address(at),
            call: Some(call.parse::<station::Id>().expect("a station")),
            digis: vec![],
        };
        let facilities = Facilities {
            called: party(HERE, "NJ7P-3"),
            calling: party(THERE, "VK2DOT"),
            rand: None,
            failed: None,
        };
        neighbored.vk2dot_sends(PacketBody::CallRequest {
            dest: address(HERE),
            src: address(THERE),
            facilities: bytes::Bytes::from(facilities.encode()),
        });
        let deadline = std::time::Instant::now() + HEARD_WITHIN;
        let held = loop {
            if let Some(crate::listener::Incoming::Rose { held, .. }) = calls.try_take() {
                break held;
            }
            assert!(std::time::Instant::now() < deadline, "the call was not offered held");
            std::thread::yield_now();
        };
        assert_eq!(neighbored.vk2dot.heard(), vec![], "nothing answers a held call");
        (neighbored, held)
    }

    /// `body` on channel 1 off VK2DOT's link.
    fn vk2dot_sends(&self, body: PacketBody) {
        self.tapped(None, &Packet { lci: lci(1), body });
    }

    /// `packet` off VK2DOT's link to the running thread, with the link
    /// itself the first time.
    fn tapped(&self, session: Option<crate::session::Session>, packet: &Packet) {
        let tapped = crate::switch::FromLink::Frame(self.vk2dot.tapped(session, packet));
        self.tap.send(tapped).expect("the ROSE thread is running");
    }

    /// Stop the thread and wait for it to finish: VK2DOT's end of its
    /// link.
    fn stop(self) -> crate::session::Attachment {
        self.rose.shutdown();
        self.thread.join().expect("the ROSE thread ends cleanly");
        self.vk2dot.link
    }
}

/// A session that goes without hanging up clears its call, and
/// VK2DOT's confirmation ends it.  VK2DOT's next data on the channel
/// comes after the confirmation, so its answer is heard only once the
/// thread has taken the confirmation.
#[test]
fn a_session_that_goes_clears_its_call_and_the_confirmation_ends_it() {
    let (neighbored, session) = Neighbored::call_taken();
    drop(session);
    assert_eq!(
        neighbored.vk2dot.next_heard(),
        Packet { lci: lci(1), body: clear_request(Cause::DteOriginated) }
    );
    neighbored.vk2dot_sends(PacketBody::ClearConfirmation);
    neighbored.vk2dot_sends(data(0, 0, b"73"));
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), invalid_for_state_p1()));
    let link = neighbored.stop();
    assert_eq!(
        link.asked(),
        Err(crossbeam_channel::TryRecvError::Disconnected),
        "no call was left to clear at shutdown"
    );
}

fn vk2dot_calls_again(neighbored: &Neighbored) {
    let Packet { body, .. } = call_for(THERE, HERE, "NJ7P-3");
    neighbored.vk2dot_sends(body);
}

#[test]
fn a_call_request_on_the_channel_of_a_call_up_clears_it_with_diagnostic_23() {
    let (neighbored, session) = Neighbored::call_taken();
    let (mut reader, _writer) = session.split();
    vk2dot_calls_again(&neighbored);
    let clear = neighbored.vk2dot.next_heard();
    assert_eq!(clear, cleared_here(lci(1), Cause::LocalProcedure, 23, &here()));
    assert_eq!(clear.encode()[..5], [0x10, 0x01, 0x13, 0x13, 0x17]);
    let closed = testkit::polled(HEARD_WITHIN, || {
        let received = reader.try_recv().ok().flatten();
        received.filter(|received| matches!(received, crate::session::Received::Closed(_)))
    })
    .expect("the session is told");
    let cleared = crate::session::Closed::Cleared {
        cause: Cause::RemoteProcedure,
        diagnostic: 23,
        failed_at: None,
        local: false,
    };
    assert_eq!(closed, crate::session::Received::Closed(cleared));
    neighbored.stop();
}

fn is_told_the_call_was_cleared_for(diagnostic: u8, reader: &mut crate::session::Reader) {
    let cleared = crate::session::Closed::Cleared {
        cause: Cause::RemoteProcedure,
        diagnostic,
        failed_at: None,
        local: false,
    };
    assert_eq!(told(reader).last(), Some(&crate::session::Received::Closed(cleared)));
}

#[test]
fn data_on_a_call_not_yet_accepted_clears_it_with_diagnostic_22_and_its_channel_waits() {
    let (mut rose, _l, r) = switching();
    let (mut reader, _writer) = place_call(&mut rose);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"73")));
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::LocalProcedure, 22, &here())]);
    is_told_the_call_was_cleared_for(22, &mut reader);

    let (_reader, _writer) = place_call(&mut rose);
    assert_eq!(r.heard()[0].lci, lci(2), "R has not confirmed the clear");
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(r.heard(), vec![]);
    let (_reader, _writer) = place_call(&mut rose);
    assert_eq!(r.heard()[0].lci, lci(1));
}

#[test]
fn a_clear_confirmation_on_a_call_up_clears_it_with_diagnostic_23() {
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::LocalProcedure, 23, &here())]);
    is_told_the_call_was_cleared_for(23, &mut reader);
}

#[test]
fn a_call_request_on_the_channel_of_a_call_not_yet_answered_clears_it_with_diagnostic_21() {
    let (neighbored, _held) = Neighbored::call_held();
    vk2dot_calls_again(&neighbored);
    let clear = neighbored.vk2dot.next_heard();
    assert_eq!(clear, cleared_here(lci(1), Cause::LocalProcedure, 21, &here()));
    assert_eq!(clear.encode()[..5], [0x10, 0x01, 0x13, 0x13, 0x15]);
    neighbored.stop();
}

#[test]
fn a_call_request_on_the_channel_of_a_call_this_node_is_clearing_is_discarded() {
    let (neighbored, session) = Neighbored::call_taken();
    drop(session);
    assert_eq!(
        neighbored.vk2dot.next_heard(),
        Packet { lci: lci(1), body: clear_request(Cause::DteOriginated) }
    );
    vk2dot_calls_again(&neighbored);
    neighbored.vk2dot_sends(PacketBody::ClearConfirmation);
    neighbored.vk2dot_sends(data(0, 0, b"73"));
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), invalid_for_state_p1()));
    neighbored.stop();
}

/// Shutdown clears a call that is up with VK2DOT and tells its
/// session packetd is shutting down.
#[test]
fn shutdown_clears_a_call_and_tells_its_session() {
    let (neighbored, session) = Neighbored::call_taken();
    let vk2dot = neighbored.vk2dot.via;
    let link = neighbored.stop();
    assert_eq!(
        link.asked(),
        Ok(crate::session::Request::Data {
            pid: urf_protocol::ax25::Pid::X25Plp,
            data: bytes::Bytes::from(
                Packet { lci: lci(1), body: clear_request(Cause::DteOriginated) }.encode()
            ),
        })
    );
    let (mut reader, _writer) = session.split();
    assert_eq!(reader.try_recv(), Ok(Some(call_up(vk2dot))));
    assert_eq!(
        reader.try_recv(),
        Ok(Some(crate::session::Received::Closed(crate::session::Closed::DaemonShutdown)))
    );
}

// --- switching between two neighbors, driven step by step ---

/// A ROSE thread at `HERE` with neighbors L and R linked, `THERE`
/// routed through R and then L.
fn switching() -> (super::Rose, Neighbor, Neighbor) {
    let (mut rose, _switch) = rose_at(HERE);
    let l = Neighbor::linked(&mut rose, "N0L");
    let r = Neighbor::linked(&mut rose, "N0R");
    rose.routes.add(address(THERE).prefix(10), r.via);
    rose.routes.add(address(THERE).prefix(10), l.via);
    (rose, l, r)
}

/// A CALL REQUEST on `on` from `user` at `from` to VK2DOT at `THERE`.
fn call_request(on: Lci, from: &str, user: &str) -> Packet {
    let facilities = Facilities {
        called: Party { address: address(THERE), call: Some(id("VK2DOT")), digis: vec![] },
        calling: Party {
            address: address(from),
            call: Some(user.parse::<station::Id>().expect("a station")),
            digis: vec![],
        },
        rand: None,
        failed: None,
    };
    Packet {
        lci: on,
        body: PacketBody::CallRequest {
            dest: address(THERE),
            src: address(from),
            facilities: facilities.encode().into(),
        },
    }
}

/// `packet` again on channel `on`, as a switched call's packets go.
fn switched(packet: &Packet, on: Lci) -> Packet {
    Packet { lci: on, body: packet.body.clone() }
}

/// A channel whose other side's link went is held until the neighbor
/// confirms the CLEAR REQUEST this node sent it, as Linux holds the
/// half route: a call switched onto it before then would be ended by
/// that confirmation.
#[test]
fn a_channel_cleared_for_a_lost_link_is_not_reused_until_confirmed() {
    let (mut rose, l, r) = switching();
    let first = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &first);
    assert_eq!(r.heard(), vec![switched(&first, lci(1))]);

    rose.link_lost(l.via);
    assert_eq!(r.heard(), vec![refused_here(lci(1), Cause::OutOfOrder, &here())]);

    let l = Neighbor::linked(&mut rose, "N0L");
    let second = call_request(lci(7), "2080123456", "KE7XO");
    l.sends(&mut rose, &second);
    assert_eq!(r.heard(), vec![switched(&second, lci(2))]);

    r.sends(&mut rose, &Packet { lci: lci(1), body: PacketBody::ClearConfirmation });
    assert_eq!(l.heard(), vec![], "the confirmation ends nothing live");
    let third = call_request(lci(6), "2080123456", "W1AW");
    l.sends(&mut rose, &third);
    assert_eq!(r.heard(), vec![switched(&third, lci(1))], "the confirmed channel is free again");
}

/// A channel this node refused a call on is held until the neighbor
/// confirms the refusal, as a channel cleared for a lost link is.
#[test]
fn a_channel_a_call_was_refused_on_is_not_reused_until_confirmed() {
    let (mut rose, l, r) = switching();
    r.sends(
        &mut rose,
        &Packet {
            lci: lci(1),
            body: PacketBody::CallRequest {
                dest: address(THERE),
                src: address("2080123456"),
                facilities: bytes::Bytes::from_static(&[0x01]),
            },
        },
    );
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::LocalProcedure, 38, &here())]);

    let first = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &first);
    assert_eq!(r.heard(), vec![switched(&first, lci(2))]);

    r.sends(&mut rose, &Packet { lci: lci(1), body: PacketBody::ClearConfirmation });
    assert_eq!(l.heard(), vec![]);
    let second = call_request(lci(6), "2080123456", "KE7XO");
    l.sends(&mut rose, &second);
    assert_eq!(r.heard(), vec![switched(&second, lci(1))]);
}

/// A switched call whose clear is out when a link goes is not sent a
/// second: the channel is held for the one out, and one confirmation
/// frees it.
#[test]
fn a_clear_already_out_is_not_sent_again_when_the_link_goes() {
    let (mut rose, l, r) = switching();
    let first = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &first);
    assert_eq!(r.heard(), vec![switched(&first, lci(1))]);
    let clear = Packet { lci: lci(7), body: clear_request(Cause::DteOriginated) };
    l.sends(&mut rose, &clear);
    assert_eq!(r.heard(), vec![switched(&clear, lci(1))]);

    rose.link_lost(l.via);
    assert_eq!(r.heard(), vec![], "a clear is out already");

    let l = Neighbor::linked(&mut rose, "N0L");
    let second = call_request(lci(7), "2080123456", "KE7XO");
    l.sends(&mut rose, &second);
    assert_eq!(r.heard(), vec![switched(&second, lci(2))]);
    r.sends(&mut rose, &Packet { lci: lci(1), body: PacketBody::ClearConfirmation });
    let third = call_request(lci(6), "2080123456", "W1AW");
    l.sends(&mut rose, &third);
    assert_eq!(r.heard(), vec![switched(&third, lci(1))]);
}

#[test]
fn a_packet_on_a_free_channel_is_cleared_as_invalid_for_state_p1() {
    let nr = urf_protocol::seq::Seq::zero(urf_protocol::seq::Mod8);
    for body in [
        PacketBody::CallAccepted,
        PacketBody::ClearConfirmation,
        data(0, 0, b"73"),
        PacketBody::Rr { nr },
        PacketBody::Rnr { nr },
        PacketBody::Rej { nr },
        PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 },
        PacketBody::ResetConfirmation,
        PacketBody::Interrupt { data: interrupt_data(b"\x07") },
        PacketBody::InterruptConfirmation,
    ] {
        let (mut rose, _l, r) = switching();
        r.sends(&mut rose, &on(lci(9), body));
        let [answer] = &r.heard()[..] else {
            panic!("one CLEAR REQUEST");
        };
        assert_eq!(*answer, on(lci(9), invalid_for_state_p1()));
        assert_eq!(answer.encode(), [0x10, 0x09, 0x13, 0x13, 0x14]);

        r.sends(&mut rose, &on(lci(9), data(1, 0, b"73")));
        assert_eq!(r.heard(), vec![], "one clear is out already");
        r.sends(&mut rose, &on(lci(9), PacketBody::ClearConfirmation));
        assert_eq!(r.heard(), vec![]);
        assert_eq!(rose.pairings(), 0);
    }
}

#[test]
fn a_clear_on_a_free_channel_is_confirmed_and_leaves_the_channel_free() {
    let (mut rose, l, r) = switching();
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x17]]);
    assert_eq!(rose.pairings(), 0);
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);
}

#[test]
fn a_clear_on_a_channel_of_a_link_not_yet_restarted_asks_for_a_restart() {
    let (mut rose, _switch) = rose_at(HERE);
    let (r, session) = Neighbor::new("N0R");
    rose.on_tapped(r.tapped(Some(session), &on(lci(9), clear_request(Cause::DteOriginated))));
    assert_eq!(r.heard(), vec![restart_request()]);
}

#[test]
fn a_neighbor_that_answers_every_packet_with_a_clear_is_answered_once() {
    let (mut rose, _l, r) = switching();
    r.sends(&mut rose, &on(lci(9), data(0, 0, b"73")));
    let mut answers = 0;
    for _ in 0..10 {
        for _ in r.heard() {
            answers += 1;
            r.sends(&mut rose, &on(lci(9), clear_request(Cause::NotObtainable)));
        }
    }
    assert_eq!(answers, 1, "the clear, which the neighbor's crossed");
}

#[test]
fn a_neighbor_that_answers_each_confirmation_with_a_clear_is_sent_two_and_the_channel_is_free() {
    let (mut rose, l, r) = switching();
    let clear = on(lci(1), clear_request(Cause::NotObtainable));
    r.sends(&mut rose, &clear);
    let mut answers = Vec::new();
    for _ in 0..10 {
        for answer in r.heard_octets() {
            answers.push(answer);
            r.sends(&mut rose, &clear);
        }
    }
    assert_eq!(answers, vec![vec![0x10, 0x01, 0x17], vec![0x10, 0x01, 0x17]]);
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);
}

#[test]
fn a_clear_on_a_free_channel_is_confirmed_again_once_another_packet_has_come_on_the_channel() {
    let (mut rose, _l, r) = switching();
    let clear = on(lci(9), clear_request(Cause::NotObtainable));
    for _ in 0..3 {
        r.sends(&mut rose, &clear);
    }
    let confirmation = on(lci(9), PacketBody::ClearConfirmation);
    assert_eq!(r.heard(), vec![confirmation.clone(), confirmation.clone()]);
    r.sends(&mut rose, &on(lci(9), data(0, 0, b"73")));
    assert_eq!(r.heard(), vec![on(lci(9), invalid_for_state_p1())]);
    r.sends(&mut rose, &confirmation);
    r.sends(&mut rose, &clear);
    assert_eq!(r.heard(), vec![confirmation]);
}

#[test]
fn a_clear_on_a_free_channel_is_confirmed_again_once_a_packet_with_no_type_has_come_there() {
    let (mut rose, _l, r) = switching();
    let clear = on(lci(9), clear_request(Cause::NotObtainable));
    for _ in 0..3 {
        r.sends(&mut rose, &clear);
    }
    let confirmation = on(lci(9), PacketBody::ClearConfirmation);
    assert_eq!(r.heard(), vec![confirmation.clone(), confirmation.clone()]);
    r.sends_octets(&mut rose, &[0x10, 0x09]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x09, 0x13, 0x13, 38]]);
    r.sends(&mut rose, &confirmation);
    r.sends(&mut rose, &clear);
    assert_eq!(r.heard(), vec![confirmation]);
}

#[test]
fn a_packet_for_a_call_before_the_link_is_restarted_asks_for_a_restart() {
    let (mut rose, _switch) = rose_at(HERE);
    let (r, session) = Neighbor::new("N0R");
    rose.on_tapped(r.tapped(Some(session), &on(lci(9), data(0, 0, b"73"))));
    assert_eq!(r.heard(), vec![restart_request()]);
    r.sends(&mut rose, &Packet { lci: Lci::ZERO, body: PacketBody::RestartConfirmation });
    assert_eq!(r.heard(), vec![]);
    assert_eq!(rose.pairings(), 0);
}

#[test]
fn a_call_before_the_link_is_restarted_is_discarded_and_taken_once_it_is() {
    let (mut rose, _switch) = rose_at(HERE);
    let r = Neighbor::linked(&mut rose, "N0R");
    rose.routes.add(address(THERE).prefix(10), r.via);
    let (l, session) = Neighbor::new("N0L");
    let call = call_request(lci(7), "2080123456", "N7LEM");
    rose.on_tapped(l.tapped(Some(session), &call));
    assert_eq!(l.heard(), vec![restart_request()]);
    assert_eq!(r.heard(), vec![]);
    assert_eq!(rose.pairings(), 0);

    l.sends(&mut rose, &restart_confirmation());
    l.sends(&mut rose, &call);
    assert_eq!(l.heard(), vec![]);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);
}

fn switching_between_neighbors_that_confirm_collisions() -> (super::Rose, Neighbor, Neighbor) {
    switching_between_with(&call_option(Workaround::ConfirmsCollisions))
}

#[test]
fn a_clear_crossing_ours_on_a_channel_no_call_is_left_on_frees_it_with_nothing_sent() {
    let (mut rose, l, r) = switching();
    is_refused_on_channel_1(&mut rose, &r);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![]);
    assert_eq!(rose.calls.len(), 0);
    assert_eq!(rose.deadline(), None);
    is_switched_onto(&mut rose, &l, &r, "N7LEM", 7, 1);
}

#[test]
fn a_confirmation_on_a_refused_calls_channel_whose_clears_crossed_is_cleared_with_diagnostic_20() {
    let (mut rose, _l, r) = switching();
    is_refused_on_channel_1(&mut rose, &r);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![]);
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x13, 0x13, 0x14]]);
}

#[test]
fn a_clear_crossing_ours_on_a_channel_no_call_is_left_on_is_not_confirmed() {
    let (mut rose, l, r) = switching_between_neighbors_that_confirm_collisions();
    let first = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &first);
    assert_eq!(r.heard(), vec![switched(&first, lci(1))]);
    rose.link_lost(l.via);
    assert_eq!(r.heard(), vec![refused_here(lci(1), Cause::OutOfOrder, &here())]);

    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![]);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);

    let l = Neighbor::linked(&mut rose, "N0L");
    let second = call_request(lci(7), "2080123456", "KE7XO");
    l.sends(&mut rose, &second);
    assert_eq!(r.heard(), vec![switched(&second, lci(2))], "R may yet confirm our clear");
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    let third = call_request(lci(6), "2080123456", "W1AW");
    l.sends(&mut rose, &third);
    assert_eq!(r.heard(), vec![switched(&third, lci(1))]);
}

#[test]
fn a_call_of_ours_whose_clears_cross_frees_its_channel_at_once() {
    let (mut rose, _l, r) = switching();
    let call = place_call(&mut rose);
    assert_eq!(called_on(&r), lci(1));
    drop(call);
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NumberBusy)));
    assert_eq!(r.heard(), vec![]);
    assert_eq!(rose.pairings(), 0);

    let _call = place_call(&mut rose);
    assert_eq!(called_on(&r), lci(1));
}

fn called_on(neighbor: &Neighbor) -> Lci {
    let [Packet { lci, body: PacketBody::CallRequest { .. } }] = neighbor.heard()[..] else {
        panic!("one CALL REQUEST");
    };
    lci
}

fn a_reset_of_ours_crosses_the_neighbors(rose: &mut super::Rose, r: &Neighbor) {
    r.sends_octets(rose, &[0x10, 0x01, 0xA1]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x05, 0x02]]);
    r.sends_octets(rose, &[0x10, 0x01, 0x1B, 0x00, 0x00]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_reset_confirmation_after_resets_that_crossed_is_reset_with_diagnostic_27() {
    let (mut rose, r, _reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    a_reset_of_ours_crosses_the_neighbors(&mut rose, &r);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x1F]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x05, 0x1B]]);
}

#[test]
fn a_neighbor_with_confirms_collisions_may_confirm_a_reset_that_crossed_ours_once() {
    let (mut rose, r, _reader) =
        call_accepted_through_n0r_with(call_option(Workaround::ConfirmsCollisions));
    a_reset_of_ours_crosses_the_neighbors(&mut rose, &r);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x1F]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x1F]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x05, 0x1B]]);
}

#[test]
fn a_call_of_ours_whose_clears_cross_leaves_its_channel_until_the_neighbor_confirms() {
    let (mut rose, _l, r) = switching_between_neighbors_that_confirm_collisions();
    let channel_called = |rose: &mut super::Rose| {
        let call = place_call(rose);
        let heard = r.heard();
        assert!(matches!(heard[..], [Packet { body: PacketBody::CallRequest { .. }, .. }]));
        (heard[0].lci, call)
    };
    let (first, call) = channel_called(&mut rose);
    assert_eq!(first, lci(1));
    drop(call);
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(first, clear_request(Cause::DteOriginated))]);
    r.sends(&mut rose, &on(first, clear_request(Cause::NumberBusy)));
    assert_eq!(r.heard(), vec![]);
    assert_eq!(rose.pairings(), 1, "nobody is left on the channel");

    let (second, _call) = channel_called(&mut rose);
    assert_eq!(second, lci(2), "R may yet confirm our clear");
    r.sends(&mut rose, &on(first, PacketBody::ClearConfirmation));
    let (third, _call) = channel_called(&mut rose);
    assert_eq!(third, first);
}

#[test]
fn data_on_a_channel_whose_clears_crossed_is_cleared_as_invalid_for_state_p1() {
    let (mut rose, _l, r) = switching_between_neighbors_that_confirm_collisions();
    is_refused_on_channel_1(&mut rose, &r);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![]);
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"73")));
    assert_eq!(r.heard(), vec![on(lci(1), invalid_for_state_p1())]);
}

#[test]
fn a_call_on_a_channel_whose_clears_crossed_is_taken() {
    let (mut rose, l, r) = switching_between_neighbors_that_confirm_collisions();
    rose.routes.add(address("2080123456").prefix(10), l.via);
    r.sends(&mut rose, &on(lci(9), data(0, 0, b"73")));
    assert_eq!(r.heard(), vec![on(lci(9), invalid_for_state_p1())]);
    r.sends(&mut rose, &on(lci(9), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![]);

    let PacketBody::CallRequest { facilities, .. } = call_request(lci(9), THERE, "VK2DOT").body
    else {
        panic!("a CALL REQUEST");
    };
    let call =
        PacketBody::CallRequest { dest: address("2080123456"), src: address(THERE), facilities };
    r.sends(&mut rose, &on(lci(9), call.clone()));
    assert_eq!(r.heard(), vec![]);
    assert_eq!(l.heard(), vec![on(lci(1), call)]);
}

const T3: Duration = Duration::from_secs(180);

const MOMENT: Duration = Duration::from_millis(1);

fn is_refused_on_channel_1(rose: &mut super::Rose, r: &Neighbor) {
    let call = PacketBody::CallRequest {
        dest: address(THERE),
        src: address("2080123456"),
        facilities: bytes::Bytes::from_static(&[0x01]),
    };
    r.sends(rose, &on(lci(1), call));
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::LocalProcedure, 38, &here())]);
}

fn is_switched_onto(
    rose: &mut super::Rose,
    l: &Neighbor,
    r: &Neighbor,
    caller: &str,
    from: u16,
    to: u16,
) {
    let call = call_request(lci(from), "2080123456", caller);
    l.sends(rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(to))]);
    r.sends(rose, &on(lci(to), PacketBody::CallAccepted));
    assert_eq!(l.heard(), vec![on(lci(from), PacketBody::CallAccepted)]);
}

#[test]
fn a_channel_whose_clear_is_never_confirmed_is_free_when_t3_runs_out_and_the_clear_is_not_repeated()
{
    let (mut rose, l, r) = switching();
    let cleared = rose.now;
    is_refused_on_channel_1(&mut rose, &r);
    assert_eq!(rose.deadline(), Some(cleared + T3));

    step_at(&mut rose, cleared + T3 - MOMENT);
    is_switched_onto(&mut rose, &l, &r, "N7LEM", 7, 2);
    step_at(&mut rose, cleared + T3);
    assert_eq!(r.heard(), vec![]);
    is_switched_onto(&mut rose, &l, &r, "W7LEM", 6, 1);
}

#[test]
fn a_held_channel_is_freed_by_the_t3_the_node_is_configured_with() {
    let (mut rose, l, r) = switching();
    rose.params.t3 = Duration::from_secs(30);
    let cleared = rose.now;
    is_refused_on_channel_1(&mut rose, &r);
    step_at(&mut rose, cleared + Duration::from_secs(30));
    is_switched_onto(&mut rose, &l, &r, "N7LEM", 7, 1);
}

#[test]
fn a_confirmation_stops_t3_and_the_next_clear_on_the_channel_starts_it_afresh() {
    let (mut rose, l, r) = switching();
    let first = rose.now;
    is_refused_on_channel_1(&mut rose, &r);
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(rose.deadline(), None);

    let second = first + Duration::from_secs(100);
    step_at(&mut rose, second);
    is_refused_on_channel_1(&mut rose, &r);
    step_at(&mut rose, first + T3);
    is_switched_onto(&mut rose, &l, &r, "N7LEM", 7, 2);
    step_at(&mut rose, second + T3);
    is_switched_onto(&mut rose, &l, &r, "W7LEM", 6, 1);
}

#[test]
fn a_neighbors_restart_stops_t3_on_its_held_channels() {
    let (mut rose, _l, r) = switching();
    is_refused_on_channel_1(&mut rose, &r);
    r.sends(&mut rose, &restart_request());
    assert_eq!(r.heard(), vec![restart_confirmation()]);
    assert_eq!(rose.deadline(), None);
}

#[test]
fn a_clear_crossing_ours_on_a_held_channel_leaves_t3_running() {
    let (mut rose, l, r) = switching_between_neighbors_that_confirm_collisions();
    let cleared = rose.now;
    is_refused_on_channel_1(&mut rose, &r);
    step_at(&mut rose, cleared + Duration::from_secs(60));
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![]);

    step_at(&mut rose, cleared + T3 - MOMENT);
    is_switched_onto(&mut rose, &l, &r, "N7LEM", 7, 2);
    step_at(&mut rose, cleared + T3);
    is_switched_onto(&mut rose, &l, &r, "W7LEM", 6, 1);
}

#[test]
fn a_call_of_ours_whose_clears_cross_leaves_its_channel_until_t3_runs_out() {
    let (mut rose, l, r) = switching_between_neighbors_that_confirm_collisions();
    let call = place_call(&mut rose);
    let [Packet { lci: channel, body: PacketBody::CallRequest { .. } }] = r.heard()[..] else {
        panic!("one CALL REQUEST");
    };
    assert_eq!(channel, lci(1));
    drop(call);
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
    let crossed = rose.now;
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NumberBusy)));
    assert_eq!(r.heard(), vec![]);

    step_at(&mut rose, crossed + T3 - MOMENT);
    is_switched_onto(&mut rose, &l, &r, "N7LEM", 7, 2);
    step_at(&mut rose, crossed + T3);
    is_switched_onto(&mut rose, &l, &r, "W7LEM", 6, 1);
}

fn l_clears_an_accepted_call(rose: &mut super::Rose, l: &Neighbor, r: &Neighbor) {
    accepted_from_l_to_r(rose, l, r);
    l.sends(rose, &on(lci(7), clear_request(Cause::DteOriginated)));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::ClearConfirmation)]);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
}

#[test]
fn a_switched_call_whose_clear_is_never_confirmed_ends_when_t3_runs_out() {
    let (mut rose, l, r) = switching();
    let cleared = rose.now;
    l_clears_an_accepted_call(&mut rose, &l, &r);
    assert_eq!(rose.deadline(), Some(cleared + T3));

    step_at(&mut rose, cleared + T3 - MOMENT);
    is_switched_onto(&mut rose, &l, &r, "KE7XO", 6, 2);

    step_at(&mut rose, cleared + T3);
    assert_eq!(l.heard(), vec![]);
    assert_eq!(r.heard(), vec![], "the clear is not repeated");
    assert_eq!(rose.deadline(), None);
    is_switched_onto(&mut rose, &l, &r, "W7LEM", 7, 1);
}

#[test]
fn a_switched_call_the_called_side_clears_ends_when_t3_runs_out_at_the_caller() {
    let (mut rose, l, r) = switching();
    let cleared = rose.now;
    accepted_from_l_to_r(&mut rose, &l, &r);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);
    assert_eq!(l.heard(), vec![on(lci(7), clear_request(Cause::DteOriginated))]);
    assert_eq!(rose.pairings(), 1);

    step_at(&mut rose, cleared + T3);
    assert_eq!(r.heard(), vec![]);
    assert_eq!(l.heard(), vec![], "the clear is not repeated");
    assert_eq!(rose.pairings(), 0);
}

#[test]
fn a_switched_call_is_cleared_by_the_t3_the_node_is_configured_with() {
    let (mut rose, l, r) = switching();
    rose.params.t3 = Duration::from_secs(30);
    let cleared = rose.now;
    l_clears_an_accepted_call(&mut rose, &l, &r);
    step_at(&mut rose, cleared + Duration::from_secs(30) - MOMENT);
    assert_eq!(rose.pairings(), 1);
    step_at(&mut rose, cleared + Duration::from_secs(30));
    assert_eq!(rose.pairings(), 0);
}

#[test]
fn a_confirmation_of_a_switched_calls_clear_stops_t3_and_goes_no_further() {
    let (mut rose, l, r) = switching();
    l_clears_an_accepted_call(&mut rose, &l, &r);
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(l.heard(), vec![]);
    assert_eq!(rose.deadline(), None);
    assert_eq!(rose.pairings(), 0);
}

#[test]
fn a_neighbors_restart_stops_t3_on_its_channel_of_a_switched_call() {
    let (mut rose, l, r) = switching();
    let cleared = rose.now;
    l_clears_an_accepted_call(&mut rose, &l, &r);
    step_at(&mut rose, cleared + Duration::from_secs(60));
    r.sends(&mut rose, &restart_request());
    assert_eq!(r.heard(), vec![restart_confirmation()]);
    assert_eq!(l.heard(), vec![]);
    assert_eq!(rose.deadline(), None);
}

#[test]
fn t3_keeps_the_time_of_the_clear_when_the_link_of_the_side_that_cleared_goes() {
    let (mut rose, l, r) = switching();
    let cleared = rose.now;
    l_clears_an_accepted_call(&mut rose, &l, &r);
    step_at(&mut rose, cleared + Duration::from_secs(60));
    rose.link_lost(l.via);
    let l = Neighbor::linked(&mut rose, "N0L");

    step_at(&mut rose, cleared + T3 - MOMENT);
    is_switched_onto(&mut rose, &l, &r, "KE7XO", 6, 2);
    step_at(&mut rose, cleared + T3);
    assert_eq!(r.heard(), vec![]);
    is_switched_onto(&mut rose, &l, &r, "W7LEM", 7, 1);
}

#[test]
fn a_switched_call_whose_clears_cross_is_over_at_once() {
    let (mut rose, l, r) = switching();
    l_clears_an_accepted_call(&mut rose, &l, &r);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NumberBusy)));
    assert_eq!(l.heard(), vec![]);
    assert_eq!(r.heard(), vec![]);
    assert_eq!(rose.pairings(), 0);
    assert_eq!(rose.deadline(), None);
}

#[test]
fn a_confirmation_after_t3_ran_out_finds_the_channel_free() {
    let (mut rose, l, r) = switching();
    let cleared = rose.now;
    l_clears_an_accepted_call(&mut rose, &l, &r);
    step_at(&mut rose, cleared + T3);

    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(r.heard(), vec![on(lci(1), invalid_for_state_p1())]);
    assert_eq!(l.heard(), vec![]);
}

#[test]
fn a_confirmation_after_t3_ran_out_clears_the_next_call_on_the_channel_with_diagnostic_22() {
    let (mut rose, l, r) = switching();
    let cleared = rose.now;
    l_clears_an_accepted_call(&mut rose, &l, &r);
    step_at(&mut rose, cleared + T3);
    let next = call_request(lci(7), "2080123456", "KE7XO");
    l.sends(&mut rose, &next);
    assert_eq!(r.heard(), vec![switched(&next, lci(1))]);

    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::LocalProcedure, 22, &here())]);
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::RemoteProcedure, 22, &here())]);
}

#[test]
fn a_call_back_on_its_own_channel_is_refused_as_a_loop_and_the_first_moves_to_another() {
    let (mut rose, l, r) = switching();
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);

    r.sends(&mut rose, &switched(&call, lci(1)));
    let refusal = cleared_here(lci(1), Cause::NotObtainable, 120, &here());
    assert_eq!(r.heard(), vec![switched(&call, lci(2)), refusal]);
    assert_eq!(l.heard(), vec![], "not switched again");

    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    r.sends(&mut rose, &on(lci(2), PacketBody::CallAccepted));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::CallAccepted)]);
    assert_eq!(r.heard(), vec![]);
}

#[test]
fn a_call_that_looped_goes_to_the_next_alternative_once_it_is_refused() {
    let (mut rose, l, r, m) = switching_three();
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);

    r.sends(&mut rose, &switched(&call, lci(9)));
    assert_eq!(r.heard(), vec![cleared_here(lci(9), Cause::NotObtainable, 120, &here())]);
    r.sends(&mut rose, &on(lci(9), PacketBody::ClearConfirmation));
    assert_eq!(m.heard(), vec![]);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NotObtainable)));
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);
    assert_eq!(m.heard(), vec![switched(&call, lci(1))]);
    assert_eq!(l.heard(), vec![]);
}

#[test]
fn a_call_repeated_by_the_caller_on_its_channel_clears_both_halves_with_diagnostic_23() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);

    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::LocalProcedure, 23, &here())]);
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::RemoteProcedure, 23, &here())]);
}

fn switched_from_l_to_r(rose: &mut super::Rose, l: &Neighbor, r: &Neighbor) {
    let first = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(rose, &first);
    assert_eq!(r.heard(), vec![switched(&first, lci(1))]);
}

fn accepted_from_l_to_r(rose: &mut super::Rose, l: &Neighbor, r: &Neighbor) {
    switched_from_l_to_r(rose, l, r);
    r.sends(rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = l.heard();
}

#[test]
fn a_new_call_on_the_callers_channel_once_accepted_clears_both_halves_with_diagnostic_23() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "KE7XO"));
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::LocalProcedure, 23, &here())]);
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::RemoteProcedure, 23, &here())]);
    assert_eq!(
        cleared_here(lci(7), Cause::LocalProcedure, 23, &here()).encode()[..5],
        [0x10, 0x07, 0x13, 0x13, 0x17]
    );
    assert_eq!(
        cleared_here(lci(1), Cause::RemoteProcedure, 23, &here()).encode()[..5],
        [0x10, 0x01, 0x13, 0x11, 0x17]
    );
}

#[test]
fn a_new_call_on_the_called_channel_once_accepted_clears_both_halves_with_diagnostic_23() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    r.sends(&mut rose, &call_request(lci(1), "3100777777", "W1AW"));
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::LocalProcedure, 23, &here())]);
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::RemoteProcedure, 23, &here())]);
}

#[test]
fn a_new_call_on_the_callers_channel_before_acceptance_clears_both_halves_with_diagnostic_21() {
    let (mut rose, l, r) = switching();
    switched_from_l_to_r(&mut rose, &l, &r);
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "KE7XO"));
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::LocalProcedure, 21, &here())]);
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::RemoteProcedure, 21, &here())]);
}

#[test]
fn a_caller_that_calls_again_is_switched_while_the_old_calls_other_half_is_cleared() {
    let (mut rose, l, r) = switching();
    l_clears_an_accepted_call(&mut rose, &l, &r);
    let again = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &again);
    assert_eq!(l.heard(), vec![]);
    assert_eq!(r.heard(), vec![switched(&again, lci(2))]);
}

#[test]
fn a_new_call_on_a_called_channel_not_yet_accepted_moves_the_old_call_to_another_channel() {
    let (mut rose, l, r, m) = switching_three();
    let first = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &first);
    assert_eq!(r.heard(), vec![switched(&first, lci(1))]);

    let other = call_request(lci(1), "3100777777", "W1AW");
    r.sends(&mut rose, &other);
    assert_eq!(r.heard(), vec![switched(&first, lci(2))]);
    assert_eq!(m.heard(), vec![switched(&other, lci(1))]);
    assert_eq!(l.heard(), vec![]);

    r.sends(&mut rose, &on(lci(2), PacketBody::CallAccepted));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::CallAccepted)]);
}

#[test]
fn a_new_call_on_a_called_channel_with_no_other_to_move_to_clears_the_old_call() {
    let (mut rose, l, r) = switching_one_call_at_a_time();
    rose.routes.add(address(ELSEWHERE).prefix(10), l.via);
    switched_from_l_to_r(&mut rose, &l, &r);

    r.sends(&mut rose, &call_for(THERE, ELSEWHERE, "W1AW"));
    assert_eq!(r.heard(), vec![]);
    let [cleared, called] = &l.heard()[..] else {
        panic!("a CLEAR REQUEST and a CALL REQUEST");
    };
    assert_eq!(*cleared, cleared_here(lci(7), Cause::NetworkCongestion, 71, &here()));
    assert_eq!(called.lci, lci(1));
    assert!(matches!(called.body, PacketBody::CallRequest { .. }));
}

#[test]
fn a_malformed_call_request_on_a_switched_calls_channel_clears_both_halves() {
    let cut_short = |on: u8| [0x10, on, 0x0B, 0xAA, 0x20];
    let (mut rose, l, r) = switching();
    switched_from_l_to_r(&mut rose, &l, &r);
    r.sends_octets(&mut rose, &cut_short(1));
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::LocalProcedure, 38, &here())]);
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::RemoteProcedure, 38, &here())]);

    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    l.sends_octets(&mut rose, &cut_short(7));
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::LocalProcedure, 23, &here())]);
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::RemoteProcedure, 23, &here())]);
}

/// Place a call from this node to VK2DOT at `THERE`, through R; the
/// session's two ends.
fn linked(via: super::Via<crate::port::Num>) -> crate::session::Received {
    crate::session::Received::Progress(crate::session::Progress::Linked(link_to(via)))
}

fn requested(via: super::Via<crate::port::Num>) -> crate::session::Received {
    requested_on(via, 1, 0x00A5)
}

fn requested_on(
    via: super::Via<crate::port::Num>,
    on: u16,
    random_number: u16,
) -> crate::session::Received {
    crate::session::Received::Progress(crate::session::Progress::Requested {
        through: link_to(via),
        lci: lci(on),
        random_number: Some(random_number),
    })
}

fn call_up(through: super::Via<crate::port::Num>) -> crate::session::Received {
    crate::session::Received::Connected(crate::session::Established::Rose {
        lci: lci(1),
        through: link_to(through),
        largest_packet: 32_639,
    })
}

fn link_up() -> crate::session::Received {
    crate::session::Received::Connected(crate::session::Established::Loopback)
}

fn place_call(rose: &mut super::Rose) -> (crate::session::Reader, crate::session::Writer) {
    let (attachment, session) = crate::session::attach();
    rose.connect(from(id("N7LEM")), dial(THERE, id("VK2DOT")), attachment);
    session.split()
}

/// Every call this node places names itself with a call id, the
/// calls placed so far over a random byte, which a switch the call
/// loops back through tells apart from another call between the same
/// two stations (W2VY, "The ROSE X.25 Packet Switch", 1989, Routing).
#[test]
fn each_call_placed_has_its_own_call_id() {
    let (mut rose, _l, r) = switching();
    let _first = place_call(&mut rose);
    let _second = place_call(&mut rose);
    let ids: Vec<Option<u16>> = r
        .heard()
        .iter()
        .map(|packet| {
            let PacketBody::CallRequest { facilities, .. } = &packet.body else {
                panic!("a CALL REQUEST, not {packet:?}");
            };
            Facilities::parse(facilities).expect("our own facilities").0.rand
        })
        .collect();
    assert_eq!(ids, vec![Some(0x00A5), Some(0x01A5)]);
}

/// What the session has been told since last asked.
fn told(reader: &mut crate::session::Reader) -> Vec<crate::session::Received> {
    std::iter::from_fn(|| reader.try_recv().ok().flatten()).collect()
}

#[test]
fn a_call_cleared_while_data_is_kept_hands_it_out_before_closed() {
    let (mut rose, _l, r) = switching();
    let (mut reader, _writer) = place_call(&mut rose);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let pieces: [&'static [u8]; 9] = [b"0", b"1", b"2", b"3", b"4", b"5", b"6", b"7", b"8"];
    for (n, piece) in pieces.iter().enumerate() {
        r.sends(&mut rose, &on(lci(1), data((n % 8) as u8, 0, piece)));
    }
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NumberBusy)));

    let mut heard = Vec::new();
    for _ in 0..4 {
        rose.tend();
        heard.extend(told(&mut reader));
    }
    let mut wanted = vec![requested(r.via), linked(r.via), call_up(r.via)];
    wanted.extend(pieces.iter().map(|piece| crate::session::Received::Data {
        pid: urf_protocol::ax25::Pid::NoLayer3,
        data: bytes::Bytes::from_static(piece),
    }));
    wanted.push(crate::session::Received::Closed(crate::session::Closed::Cleared {
        cause: Cause::NumberBusy,
        diagnostic: 0,
        failed_at: None,
        local: false,
    }));
    assert_eq!(heard, wanted);
}

/// A neighbor that restarts its live interface has cleared every call
/// on it, as X.25 has it: a call of ours on it is over, as a link
/// failure, and nothing more is said to the neighbor of it.
#[test]
fn a_neighbors_restart_ends_our_calls_on_it() {
    let (mut rose, _l, r) = switching();
    let (mut reader, _writer) = place_call(&mut rose);
    let [request] = &r.heard()[..] else {
        panic!("one CALL REQUEST");
    };
    assert_eq!(request.lci, lci(1));
    r.sends(&mut rose, &Packet { lci: lci(1), body: PacketBody::CallAccepted });

    r.sends(&mut rose, &restart_request());
    assert_eq!(r.heard(), vec![restart_confirmation()]);
    assert_eq!(
        told(&mut reader),
        vec![
            requested(r.via),
            linked(r.via),
            call_up(r.via),
            crate::session::Received::Closed(crate::session::Closed::LinkFailure),
        ]
    );
}

/// A neighbor's restart ends the calls switched across it, the other
/// side of each cleared as out of order, and frees its channels,
/// those held for a clear confirmation included.
#[test]
fn a_neighbors_restart_clears_its_switched_calls_and_frees_its_channels() {
    let (mut rose, l, r) = switching();
    let first = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &first);
    assert_eq!(r.heard(), vec![switched(&first, lci(1))]);
    r.sends(
        &mut rose,
        &Packet {
            lci: lci(2),
            body: PacketBody::CallRequest {
                dest: address(THERE),
                src: address("2080123456"),
                facilities: bytes::Bytes::from_static(&[0x01]),
            },
        },
    );
    assert_eq!(r.heard(), vec![cleared_here(lci(2), Cause::LocalProcedure, 38, &here())]);

    r.sends(&mut rose, &restart_request());
    assert_eq!(r.heard(), vec![restart_confirmation()]);
    assert_eq!(l.heard(), vec![refused_here(lci(7), Cause::OutOfOrder, &here())]);

    let second = call_request(lci(6), "2080123456", "KE7XO");
    l.sends(&mut rose, &second);
    let third = call_request(lci(5), "2080123456", "W1AW");
    l.sends(&mut rose, &third);
    assert_eq!(r.heard(), vec![switched(&second, lci(1)), switched(&third, lci(2))]);
}

/// The neighbor's first restart of a link, answering or crossing
/// ours, clears nothing: the calls that waited for it go.
#[test]
fn a_first_restart_leaves_the_calls_that_waited_for_it() {
    let (mut rose, _switch) = rose_at(HERE);
    let (r, session) = Neighbor::new("N0R");
    rose.on_tapped(
        r.tapped(Some(session), &Packet { lci: lci(9), body: PacketBody::ClearConfirmation }),
    );
    rose.routes.add(address(THERE).prefix(10), r.via);

    let (mut reader, _writer) = place_call(&mut rose);
    assert_eq!(r.heard(), vec![restart_request()], "ours, asked for the call");
    r.sends(&mut rose, &restart_request());
    let heard = r.heard();
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert_eq!(heard[0], restart_confirmation());
    assert!(matches!(heard[1].body, PacketBody::CallRequest { .. }), "{heard:?}");
    assert_eq!(heard[1].lci, lci(4095));
    assert_eq!(told(&mut reader), vec![requested_on(r.via, 4095, 0x00A5), linked(r.via)]);
}

#[test]
fn a_clear_before_the_link_is_restarted_leaves_the_call_that_waits_for_the_restart() {
    let (mut rose, _switch) = rose_at(HERE);
    let (r, session) = Neighbor::new("N0R");
    let stale = on(lci(4095), clear_request(Cause::DteOriginated));
    rose.on_tapped(r.tapped(Some(session), &stale));
    rose.routes.add(address(THERE).prefix(10), r.via);
    let (mut reader, _writer) = place_call(&mut rose);
    assert_eq!(r.heard(), vec![restart_request()]);

    r.sends(&mut rose, &stale);
    assert_eq!(r.heard(), vec![]);
    r.sends(&mut rose, &restart_confirmation());
    let heard = r.heard();
    let [Packet { lci: channel, body: PacketBody::CallRequest { .. } }] = &heard[..] else {
        panic!("one CALL REQUEST: {heard:?}");
    };
    assert_eq!(*channel, lci(4095));
    assert_eq!(told(&mut reader), vec![requested_on(r.via, 4095, 0x00A5), linked(r.via)]);
}

// --- alternative routes ---

/// A ROSE thread at `HERE` with neighbors L, R and M linked, `THERE`
/// routed through R, then M, then L.
fn switching_three() -> (super::Rose, Neighbor, Neighbor, Neighbor) {
    let (mut rose, l, r) = switching();
    let m = Neighbor::linked(&mut rose, "N0M");
    rose.routes = protocol::rose::route::Routes::default();
    rose.routes.add(address(THERE).prefix(10), r.via);
    rose.routes.add(address(THERE).prefix(10), m.via);
    rose.routes.add(address(THERE).prefix(10), l.via);
    (rose, l, r, m)
}

fn on(lci_: Lci, body: PacketBody) -> Packet {
    Packet { lci: lci_, body }
}

/// A switched call the next switch refuses not obtainable or out of
/// order before accepting it goes to the next alternative, the
/// refusal confirmed there and the caller's pairing moved to the new
/// channel (W2VY, "The ROSE X.25 Packet Switch", 1989, Routing).
#[test]
fn a_switched_call_refused_by_the_network_goes_to_the_next_alternative() {
    let (mut rose, l, r, m) = switching_three();
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);

    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NotObtainable)));
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);
    assert_eq!(m.heard(), vec![switched(&call, lci(1))]);
    assert_eq!(l.heard(), vec![], "the caller hears nothing of it");

    m.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::CallAccepted)]);
    let data = on(
        lci(7),
        PacketBody::Data {
            ns: urf_protocol::seq::Seq::zero(urf_protocol::seq::Mod8),
            nr: urf_protocol::seq::Seq::zero(urf_protocol::seq::Mod8),
            q: false,
            more: false,
            data: bytes::Bytes::from_static(b"73"),
        },
    );
    l.sends(&mut rose, &data);
    assert_eq!(m.heard(), vec![switched(&data, lci(1))]);
    assert_eq!(r.heard(), vec![]);
}

/// Once the alternatives run out, the last refusal goes back to the
/// caller out of order, saying where it failed.
#[test]
fn the_last_alternatives_refusal_goes_back_to_the_caller() {
    let (mut rose, l, r, m) = switching_three();
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::OutOfOrder)));
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);
    assert_eq!(m.heard(), vec![switched(&call, lci(1))]);

    let at = Failed { call: id("N0M"), address: address("2043651003") };
    let refusal = refused_here(lci(1), Cause::NotObtainable, &at);
    m.sends(&mut rose, &refusal);
    assert_eq!(l.heard(), vec![refused_here(lci(7), Cause::OutOfOrder, &at)]);
    assert_eq!(m.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);
    assert_eq!(r.heard(), vec![]);

    l.sends(&mut rose, &on(lci(7), PacketBody::ClearConfirmation));
    assert_eq!(m.heard(), vec![]);
}

/// Only a network-level refusal before CALL ACCEPTED is tried
/// elsewhere: a busy number, or a clear once the call is up, goes back
/// to the caller.
#[test]
fn a_busy_number_or_a_clear_after_acceptance_goes_back_to_the_caller() {
    let (mut rose, l, r, m) = switching_three();
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NumberBusy)));
    assert_eq!(l.heard(), vec![on(lci(7), clear_request(Cause::NumberBusy))]);
    let confirmed = || vec![on(lci(1), PacketBody::ClearConfirmation)];
    assert_eq!((r.heard(), m.heard()), (confirmed(), vec![]));

    let second = call_request(lci(6), "2080123456", "KE7XO");
    l.sends(&mut rose, &second);
    assert_eq!(r.heard(), vec![switched(&second, lci(1))]);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(l.heard(), vec![on(lci(6), PacketBody::CallAccepted)]);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::OutOfOrder)));
    assert_eq!(l.heard(), vec![on(lci(6), clear_request(Cause::OutOfOrder))]);
    assert_eq!((r.heard(), m.heard()), (confirmed(), vec![]));
}

/// A call this node places is tried on the next alternative as a
/// switched one is, and its session hears only how it ended: up on
/// the next, or out of order once none is left.
#[test]
fn a_call_placed_here_goes_to_the_next_alternative_when_refused() {
    let (mut rose, l, r, m) = switching_three();
    let (mut reader, _writer) = place_call(&mut rose);
    let [request] = &r.heard()[..] else {
        panic!("one CALL REQUEST");
    };
    assert_eq!(request.lci, lci(1));

    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NotObtainable)));
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);
    assert_eq!(m.heard(), vec![switched(request, lci(1))]);
    assert_eq!(
        told(&mut reader),
        vec![requested(r.via), linked(r.via), requested(m.via), linked(m.via)]
    );

    m.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(told(&mut reader), vec![call_up(m.via)]);

    let (mut reader, _writer) = place_call(&mut rose);
    let refuse = |by: &Neighbor, rose: &mut super::Rose, cause: Cause| {
        let [request] = &by.heard()[..] else {
            panic!("one CALL REQUEST for {}", by.via.id);
        };
        by.sends(rose, &on(request.lci, clear_request(cause)));
    };
    refuse(&r, &mut rose, Cause::NotObtainable);
    refuse(&m, &mut rose, Cause::OutOfOrder);
    refuse(&l, &mut rose, Cause::NotObtainable);
    assert_eq!(
        told(&mut reader),
        vec![
            requested_on(r.via, 1, 0x01A5),
            linked(r.via),
            requested_on(m.via, 2, 0x01A5),
            linked(m.via),
            requested_on(l.via, 1, 0x01A5),
            linked(l.via),
            crate::session::Received::Closed(crate::session::Closed::Cleared {
                cause: Cause::OutOfOrder,
                diagnostic: 0,
                failed_at: None,
                local: false,
            }),
        ]
    );
}

/// A switched call whose next switch's link goes before it accepts the
/// call goes to the next alternative, as a refusal out of order does:
/// that switch has not established network-level communications
/// (W2VY, "The ROSE X.25 Packet Switch", 1989, Routing).
#[test]
fn a_switched_call_whose_link_goes_before_acceptance_goes_to_the_next_alternative() {
    let (mut rose, l, r, m) = switching_three();
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);

    rose.link_lost(r.via);
    assert_eq!(m.heard(), vec![switched(&call, lci(1))]);
    assert_eq!(l.heard(), vec![], "the caller hears nothing of it");

    m.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::CallAccepted)]);
}

/// A neighbor that restarts its interface before accepting a switched
/// call sends the call to the next alternative as a lost link does,
/// and hears nothing of it but the restart's confirmation.
#[test]
fn a_switched_call_whose_neighbor_restarts_before_acceptance_goes_to_the_next_alternative() {
    let (mut rose, l, r, m) = switching_three();
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);

    r.sends(&mut rose, &restart_request());
    assert_eq!(r.heard(), vec![restart_confirmation()]);
    assert_eq!(m.heard(), vec![switched(&call, lci(1))]);
    assert_eq!(l.heard(), vec![]);
}

/// A switched call already accepted is not tried elsewhere when its
/// link goes: the caller is told it is out of order.
#[test]
fn a_switched_call_accepted_is_cleared_when_its_link_goes() {
    let (mut rose, l, r, m) = switching_three();
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::CallAccepted)]);

    rose.link_lost(r.via);
    assert_eq!(l.heard(), vec![refused_here(lci(7), Cause::OutOfOrder, &here())]);
    assert_eq!(m.heard(), vec![]);
}

/// A call placed here whose neighbor's link goes before it accepts the
/// call goes to the next alternative, and its session hears only that
/// it is up there.
#[test]
fn a_call_placed_here_goes_to_the_next_alternative_when_its_link_goes() {
    let (mut rose, _l, r, m) = switching_three();
    let (mut reader, _writer) = place_call(&mut rose);
    let [request] = &r.heard()[..] else {
        panic!("one CALL REQUEST");
    };

    rose.link_lost(r.via);
    assert_eq!(m.heard(), vec![switched(request, lci(1))]);
    assert_eq!(
        told(&mut reader),
        vec![requested(r.via), linked(r.via), requested(m.via), linked(m.via)]
    );

    m.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(told(&mut reader), vec![call_up(m.via)]);
}

/// A refusal that crosses the caller's own clear is not tried
/// elsewhere: the call is going anyway.
#[test]
fn a_refusal_crossing_the_callers_clear_is_not_tried_elsewhere() {
    let (mut rose, l, r, m) = switching_three();
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    let _ = r.heard();
    l.sends(&mut rose, &on(lci(7), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NotObtainable)));
    assert_eq!(m.heard(), vec![]);
    assert_eq!(r.heard(), vec![]);
}

// --- neighbors out of order ---

#[test]
fn a_neighbor_that_answers_out_of_order_is_not_marked() {
    let (mut rose, l, r, m) = switching_three();
    let first = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &first);
    assert_eq!(r.heard(), vec![switched(&first, lci(1))]);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::OutOfOrder)));
    assert_eq!(m.heard(), vec![switched(&first, lci(1))]);
    assert!(rose.out_of_order.is_empty());

    let second = call_request(lci(6), "2080123456", "KE7XO");
    l.sends(&mut rose, &second);
    assert_eq!(
        r.heard(),
        vec![on(lci(1), PacketBody::ClearConfirmation), switched(&second, lci(1))]
    );
}

/// A neighbor whose link cannot be placed is marked out of order, and
/// the call goes to the next.
#[test]
fn a_neighbor_whose_link_cannot_be_placed_is_marked_out_of_order() {
    let (mut rose, l, r, _m) = switching_three();
    let unlinked = super::Via { id: id("N0X"), port: crate::port::num(1) };
    rose.routes = protocol::rose::route::Routes::default();
    rose.routes.add(address(THERE).prefix(10), unlinked);
    rose.routes.add(address(THERE).prefix(10), r.via);
    let call = call_request(lci(7), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);
    assert_eq!(rose.out_of_order.keys().copied().collect::<Vec<_>>(), vec![unlinked]);
}

/// The thread reckons time from the step it is given, not the clock: a
/// neighbor marked out of order is passed over at every step before
/// the period has passed from the step that marked it, and taken again
/// at the step when it has.
#[test]
fn an_out_of_order_mark_is_reckoned_from_the_step_time() {
    let (mut rose, l, r, _m) = switching_three();
    let unlinked = super::Via { id: id("N0X"), port: crate::port::num(1) };
    rose.routes = protocol::rose::route::Routes::default();
    rose.routes.add(address(THERE).prefix(10), unlinked);
    rose.routes.add(address(THERE).prefix(10), r.via);
    let marked = rose.now;
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    assert!(rose.is_out_of_order(unlinked));

    assert!(rose.step(
        crate::served::Picked::Nothing,
        marked + crate::config::OUT_OF_ORDER - Duration::from_millis(1)
    ));
    assert!(rose.is_out_of_order(unlinked));
    assert!(rose.step(crate::served::Picked::Nothing, marked + crate::config::OUT_OF_ORDER));
    assert!(!rose.is_out_of_order(unlinked));
}

// --- users calling through this switch ---

/// Step `rose` at its own time on what its sessions ask, until they
/// ask nothing more: its tap and commands have nobody behind them here.
fn settle(rose: &mut super::Rose) {
    use crate::served::Serving;
    loop {
        rose.tend();
        let asked: Vec<_> = rose
            .requests(|_| true)
            .into_iter()
            .filter_map(|(key, rx)| match rx.try_recv() {
                Ok(request) => Some((key, Ok(request))),
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    Some((key, Err(crate::session::Gone)))
                }
                Err(crossbeam_channel::TryRecvError::Empty) => None,
            })
            .collect();
        if asked.is_empty() {
            return;
        }
        for (key, request) in asked {
            let now = rose.now;
            rose.step(
                crate::served::Picked::Session(key, request.map(crate::session::Request::from)),
                now,
            );
        }
    }
}

/// W1AW's link to VE7APU through this switch, asking for `fields`
/// after the switch's hop, handed to `rose`: the link thread's end of
/// the user's link.
fn user_calls(rose: &mut super::Rose, fields: &[&str]) -> crate::session::Attachment {
    let (link, session) = crate::session::attach();
    let fields: Vec<station::Id> =
        fields.iter().map(|field| field.parse::<station::Id>().expect("a field")).collect();
    rose.on_user(crate::switch::UserLink {
        key: crate::switch::LinkKey::between(crate::port::num(1), "W1AW", "VE7APU"),
        access: protocol::rose::access::Access::parse(&fields).expect("an address"),
        digis: vec![id("W1XX")],
        session,
    });
    settle(rose);
    link
}

/// What the ROSE thread asked of the user's link since last asked.
fn asked_of_the_link(link: &crate::session::Attachment) -> Vec<crate::session::Request> {
    link.all_asked()
}

fn text(data: &str) -> crate::session::Request {
    crate::session::Request::Data {
        pid: urf_protocol::ax25::Pid::NoLayer3,
        data: bytes::Bytes::copy_from_slice(data.as_bytes()),
    }
}

fn data(ns: u8, nr: u8, piece: &'static [u8]) -> PacketBody {
    let seq = |n| urf_protocol::seq::Seq::new(n, urf_protocol::seq::Mod8).expect("a number");
    PacketBody::Data {
        ns: seq(ns),
        nr: seq(nr),
        q: false,
        more: false,
        data: bytes::Bytes::from_static(piece),
    }
}

/// A user's link through this switch places the call it asks for, as
/// the user at this node's address, the called station at the
/// address named, each with the digipeaters on its side; what either
/// end says goes to the other.
#[test]
fn a_users_link_is_spliced_to_the_call_it_asks_for() {
    let (mut rose, _l, r) = switching();
    let link = user_calls(&mut rose, &["651002"]);
    let facilities = Facilities {
        called: Party { address: address(THERE), call: Some(id("VE7APU")), digis: vec![] },
        calling: Party { address: address(HERE), call: Some(id("W1AW")), digis: vec![id("W1XX")] },
        rand: Some(0x00A5),
        failed: None,
    };
    assert_eq!(
        r.heard(),
        vec![on(
            lci(1),
            PacketBody::CallRequest {
                dest: address(THERE),
                src: address(HERE),
                facilities: facilities.encode().into(),
            }
        )]
    );

    link.say(link_up());
    link.say(crate::session::Received::Data {
        pid: urf_protocol::ax25::Pid::NoLayer3,
        data: bytes::Bytes::from_static(b"hi"),
    });
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), data(0, 0, b"hi"))]);

    r.sends(&mut rose, &on(lci(1), data(0, 1, b"73")));
    settle(&mut rose);
    assert_eq!(asked_of_the_link(&link), vec![text("73")]);
}

fn qualified(ns: u8, more: bool, piece: &'static [u8]) -> PacketBody {
    let PacketBody::Data { ns, nr, data, .. } = data(ns, 0, piece) else {
        unreachable!("data is a DATA packet");
    };
    PacketBody::Data { ns, nr, q: true, more, data }
}

fn from_the_user(pid: urf_protocol::ax25::Pid, data: &'static [u8]) -> crate::session::Received {
    crate::session::Received::Data { pid, data: bytes::Bytes::from_static(data) }
}

fn to_the_user(pid: urf_protocol::ax25::Pid, data: &'static [u8]) -> crate::session::Request {
    crate::session::Request::Data { pid, data: bytes::Bytes::from_static(data) }
}

fn user_connected_through_r() -> (super::Rose, Neighbor, crate::session::Attachment) {
    let (mut rose, _l, r) = switching();
    let link = user_connected_through(&mut rose, &r);
    (rose, r, link)
}

fn user_connected_through(rose: &mut super::Rose, r: &Neighbor) -> crate::session::Attachment {
    let link = user_calls(rose, &["651002"]);
    link.say(link_up());
    r.sends(rose, &on(lci(1), PacketBody::CallAccepted));
    settle(rose);
    let _ = r.heard();
    link
}

#[test]
fn a_users_frame_of_another_pid_crosses_the_call_as_qualified_data_that_carries_the_pid() {
    let (mut rose, r, link) = user_connected_through_r();
    link.say(from_the_user(urf_protocol::ax25::Pid::NetRom, b"nodes"));
    link.say(from_the_user(urf_protocol::ax25::Pid::NoLayer3, b"hi"));
    settle(&mut rose);
    assert_eq!(
        r.heard_octets(),
        vec![b"\x90\x01\x00\x7F\xCFnodes".to_vec(), b"\x10\x01\x02hi".to_vec()]
    );
}

#[test]
fn a_users_frame_of_another_pid_with_no_data_crosses_the_call_as_its_pid_alone() {
    let (mut rose, r, link) = user_connected_through_r();
    link.say(from_the_user(urf_protocol::ax25::Pid::ArpaInternet, b""));
    settle(&mut rose);
    assert_eq!(r.heard_octets(), vec![b"\x90\x01\x00\x7F\xCC".to_vec()]);
}

#[test]
fn a_users_longest_frame_of_another_pid_crosses_in_two_packets_the_first_with_the_pid() {
    let (mut rose, r, link) = user_connected_through_r();
    link.say(from_the_user(urf_protocol::ax25::Pid::ArpaInternet, &[b'i'; 256]));
    settle(&mut rose);
    let first = [&b"\x90\x01\x10\x7F\xCC"[..], &[b'i'; 251]].concat();
    let second = [&b"\x90\x01\x02"[..], &[b'i'; 5]].concat();
    assert_eq!(r.heard_octets(), vec![first, second]);
}

#[test]
fn qualified_data_that_carries_a_pid_goes_to_the_user_under_that_pid() {
    let (mut rose, r, link) = user_connected_through_r();
    r.sends(&mut rose, &on(lci(1), qualified(0, false, b"\x7F\xCFnodes")));
    r.sends(&mut rose, &on(lci(1), data(1, 0, b"73")));
    settle(&mut rose);
    assert_eq!(
        asked_of_the_link(&link),
        vec![to_the_user(urf_protocol::ax25::Pid::NetRom, b"nodes"), text("73")]
    );
}

#[test]
fn a_pid_carried_in_the_first_of_several_qualified_packets_is_the_whole_frames() {
    let (mut rose, r, link) = user_connected_through_r();
    r.sends(&mut rose, &on(lci(1), qualified(0, true, b"\x7F\xCFno")));
    settle(&mut rose);
    assert_eq!(asked_of_the_link(&link), vec![]);
    r.sends(&mut rose, &on(lci(1), qualified(1, false, b"\x7Fdes")));
    settle(&mut rose);
    assert_eq!(
        asked_of_the_link(&link),
        vec![to_the_user(urf_protocol::ax25::Pid::NetRom, b"no\x7Fdes")]
    );
}

fn is_not_given_to_the_user(unknown: &'static [u8]) {
    let (mut rose, r, link) = user_connected_through_r();
    r.sends(&mut rose, &on(lci(1), qualified(0, false, unknown)));
    r.sends(&mut rose, &on(lci(1), data(1, 0, b"73")));
    settle(&mut rose);
    assert_eq!(asked_of_the_link(&link), vec![text("73")]);
}

#[test]
fn qualified_data_of_another_kind_is_not_given_to_the_user() {
    is_not_given_to_the_user(b"\x01\xCFnodes");
}

#[test]
fn qualified_data_too_short_to_hold_a_pid_is_not_given_to_the_user() {
    is_not_given_to_the_user(b"\x7F");
}

#[test]
fn a_call_put_through_to_a_user_carries_the_pid_of_each_frame_both_ways() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    r.sends(&mut rose, &call_for_a_user(THERE, HERE));
    settle(&mut rose);
    let (_, _, link) = link_to_the_user(&mgmt_rx);
    link.say(link_up());
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::CallAccepted)]);

    link.say(from_the_user(urf_protocol::ax25::Pid::ArpaInternet, b"ip"));
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), qualified(0, false, b"\x7F\xCCip"))]);
    r.sends(&mut rose, &on(lci(1), qualified(0, false, b"\x7F\xCDarp")));
    settle(&mut rose);
    assert_eq!(
        asked_of_the_link(&link),
        vec![to_the_user(urf_protocol::ax25::Pid::ArpaAddress, b"arp")]
    );
}

#[test]
fn a_client_calling_a_user_here_reads_the_pid_as_qualified_data() {
    let (mut rose, _r, mgmt_rx) = user_port_switch();
    let mut caller = connected_here(&mut rose, HERE);
    let (_, _, link) = link_to_the_user(&mgmt_rx);
    link.say(link_up());
    assert_eq!(says(&mut rose, &mut caller), Some(link_up()));
    link.say(from_the_user(urf_protocol::ax25::Pid::NetRom, b"nodes"));
    assert_eq!(
        says(&mut rose, &mut caller),
        Some(crate::session::Received::Qualified(bytes::Bytes::from_static(b"\x7F\xCFnodes")))
    );
}

/// A user whose call is refused is told why, naming the station it
/// called, and then its link is let go.
#[test]
fn a_user_whose_call_is_refused_is_told_why_before_its_link_goes() {
    let (mut rose, _l, r) = switching();
    let link = user_calls(&mut rose, &["651002"]);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NumberBusy)));
    settle(&mut rose);
    assert_eq!(
        asked_of_the_link(&link),
        vec![
            text("*** Failure with VE7APU: number busy\r"),
            crate::session::Request::Disconnect(None)
        ]
    );
}

fn told_before_let_go(rose: &mut super::Rose, link: &crate::session::Attachment, why: &str) {
    let mut asked = Vec::new();
    let over = testkit::polled(HEARD_WITHIN, || {
        settle(rose);
        asked.extend(asked_of_the_link(link));
        matches!(asked.last(), Some(crate::session::Request::Disconnect(None))).then_some(())
    });
    assert_eq!(over, Some(()));
    let line = format!("*** Failure with VE7APU: {why}\r");
    assert_eq!(asked, vec![text(&line), crate::session::Request::Disconnect(None)]);
}

#[test]
fn a_user_whose_call_is_for_this_node_and_not_taken_is_told_why() {
    let (mut rose, _l, _r) = switching();
    let link = user_calls(&mut rose, &["651001"]);
    told_before_let_go(&mut rose, &link, "not obtainable");

    let (mut rose, switch) = rose_at(HERE);
    let (_listener, calls) = switch.listeners().open(
        crate::listener::Kind::Rose,
        crate::listener::Address::Rose { address: address(HERE), ax25: Some(id("VE7APU")) },
        crate::listener::Ports::Every,
    );
    let link = user_calls(&mut rose, &["651001"]);
    drop(calls.try_take().expect("offered"));
    told_before_let_go(&mut rose, &link, "network congestion");

    let (mut rose, _r, mgmt_rx) = user_port_switch();
    let link = user_calls(&mut rose, &["651001"]);
    let (_, _, called) = link_to_the_user(&mgmt_rx);
    called.send_closed(crate::session::Closed::Normal);
    told_before_let_go(&mut rose, &link, "number busy");
}

#[test]
fn a_user_whose_call_is_lost_with_the_link_it_went_on_is_told_so() {
    let (mut rose, l, r) = switching();
    let link = user_calls(&mut rose, &["651002"]);
    assert_eq!(r.heard().len(), 1);
    rose.link_lost(l.via);
    rose.link_lost(r.via);
    told_before_let_go(&mut rose, &link, "out of order");
}

/// A user asking for an address no route reaches is told so at once.
#[test]
fn a_user_calling_an_address_no_route_reaches_is_told_so() {
    let (mut rose, _l, r) = switching();
    let link = user_calls(&mut rose, &["3100", "555001"]);
    assert_eq!(r.heard(), vec![]);
    assert_eq!(
        asked_of_the_link(&link),
        vec![
            text("*** Failure with VE7APU: not obtainable\r"),
            crate::session::Request::Disconnect(None)
        ]
    );
}
/// A user that hangs up with nothing written has its call cleared at
/// once, accepted or not.
#[test]
fn a_user_that_hangs_up_has_its_call_cleared() {
    let (mut rose, _l, r) = switching();
    let link = user_calls(&mut rose, &["651002"]);
    let _ = r.heard();
    link.send_closed(crate::session::Closed::Normal);
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
}

/// A user that hangs up having written something has its call cleared
/// only once the far end has taken what it wrote.
#[test]
fn a_user_that_hangs_up_is_cleared_after_what_it_wrote() {
    let (mut rose, _l, r) = switching();
    let link = user_calls(&mut rose, &["651002"]);
    let _ = r.heard();
    link.say(crate::session::Received::Data {
        pid: urf_protocol::ax25::Pid::NoLayer3,
        data: bytes::Bytes::from_static(b"hi"),
    });
    link.send_closed(crate::session::Closed::Normal);
    settle(&mut rose);
    assert_eq!(r.heard(), vec![], "the goodbye waits for CALL ACCEPTED");
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), data(0, 0, b"hi"))]);
    r.sends(
        &mut rose,
        &on(
            lci(1),
            PacketBody::Rr { nr: urf_protocol::seq::Seq::new(1, urf_protocol::seq::Mod8).unwrap() },
        ),
    );
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
}

const STARTED_OVER: PacketBody =
    PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };

#[test]
fn a_users_link_that_starts_over_or_loses_data_resets_the_call_where_the_data_was_lost() {
    use crate::session::{Loss, Received, Reset};
    let faulty = PacketBody::ResetRequest { cause: ResetCause::RemoteProcedure, diagnostic: 0 };
    for (lost, reset) in [
        (Received::Reset(Reset::Remote), STARTED_OVER),
        (Received::Reset(Reset::FrameReject), faulty.clone()),
        (Received::Lost(Loss::Reassembly), faulty.clone()),
        (Received::Dropped { count: 1 }, faulty),
    ] {
        let (mut rose, r, link) = user_connected_through_r();
        let _ = asked_of_the_link(&link);
        link.say(from_the_user(urf_protocol::ax25::Pid::NoLayer3, b"before"));
        link.say(lost);
        link.say(from_the_user(urf_protocol::ax25::Pid::NoLayer3, b"after"));
        settle(&mut rose);
        assert_eq!(r.heard(), vec![on(lci(1), data(0, 0, b"before")), on(lci(1), reset)]);
        r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
        settle(&mut rose);
        assert_eq!(r.heard(), vec![on(lci(1), data(0, 0, b"after"))]);
        assert_eq!(asked_of_the_link(&link), vec![], "the user's link is not reset in turn");
    }
}

#[test]
fn a_message_cut_short_by_a_reset_the_user_asked_for_is_not_joined_to_the_next() {
    let (mut rose, r, link) = user_connected_through_r();
    let _ = asked_of_the_link(&link);
    let begun = PacketBody::Data {
        ns: urf_protocol::seq::Seq::new(0, urf_protocol::seq::Mod8).unwrap(),
        nr: urf_protocol::seq::Seq::new(0, urf_protocol::seq::Mod8).unwrap(),
        q: false,
        more: true,
        data: bytes::Bytes::from_static(b"begun"),
    };
    r.sends(&mut rose, &on(lci(1), begun));
    link.say(crate::session::Received::Reset(crate::session::Reset::Remote));
    settle(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"whole")));
    settle(&mut rose);
    assert_eq!(asked_of_the_link(&link), vec![text("whole")]);
}

#[test]
fn a_call_that_is_reset_resets_the_link_to_its_user_in_order_and_the_call_only_once() {
    let (mut rose, r, link) = user_connected_through_r();
    let _ = asked_of_the_link(&link);
    let (cause, diagnostic) = (ResetCause::NetworkCongestion, 9);
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"before")));
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetRequest { cause, diagnostic }));
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"after")));
    settle(&mut rose);
    assert_eq!(
        asked_of_the_link(&link),
        vec![text("before"), crate::session::Request::reset(cause, diagnostic), text("after")]
    );
    let resets =
        r.heard().into_iter().filter(|sent| matches!(sent.body, PacketBody::ResetRequest { .. }));
    assert_eq!(resets.count(), 0);
}

#[test]
fn with_user_link_resets_off_a_reset_of_the_call_is_not_passed_to_the_users_link() {
    let (mut rose, _l, r) = switching();
    rose.user_link_resets = false;
    let link = user_connected_through(&mut rose, &r);
    let _ = asked_of_the_link(&link);
    let (cause, diagnostic) = (ResetCause::NetworkCongestion, 9);
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"before")));
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetRequest { cause, diagnostic }));
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"after")));
    settle(&mut rose);
    assert_eq!(asked_of_the_link(&link), vec![text("before"), text("after")]);
}

#[test]
fn with_user_link_resets_off_a_users_link_that_starts_over_still_resets_the_call() {
    let (mut rose, _l, r) = switching();
    rose.user_link_resets = false;
    let link = user_connected_through(&mut rose, &r);
    link.say(crate::session::Received::Reset(crate::session::Reset::Remote));
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), STARTED_OVER)]);
}

#[test]
fn an_interrupt_for_a_user_is_confirmed_and_neither_reaches_the_link_nor_resets_either_side() {
    let (mut rose, r, link) = user_connected_through_r();
    let _ = asked_of_the_link(&link);
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"before")));
    let interrupt = PacketBody::Interrupt { data: interrupt_data(b"\x07") };
    r.sends(&mut rose, &on(lci(1), interrupt));
    r.sends(&mut rose, &on(lci(1), data(1, 0, b"after")));
    settle(&mut rose);
    assert_eq!(asked_of_the_link(&link), vec![text("before"), text("after")]);
    let said = r.heard().into_iter().filter(|sent| !matches!(sent.body, PacketBody::Rr { .. }));
    assert_eq!(said.collect::<Vec<_>>(), vec![on(lci(1), PacketBody::InterruptConfirmation)]);
}

#[test]
fn a_users_link_that_starts_over_before_the_call_is_accepted_leaves_what_it_wrote_out_of_the_call()
{
    let (mut rose, _l, r) = switching();
    let link = user_calls(&mut rose, &["651002"]);
    link.say(link_up());
    link.say(from_the_user(urf_protocol::ax25::Pid::NoLayer3, b"before"));
    link.say(crate::session::Received::Reset(crate::session::Reset::Remote));
    link.say(from_the_user(urf_protocol::ax25::Pid::NoLayer3, b"after"));
    settle(&mut rose);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), data(0, 0, b"after"))]);
}

#[test]
fn a_reset_crosses_a_call_from_this_node_to_the_user_on_the_user_port_either_way() {
    use crate::session::{Received, Request, Reset};
    let (mut rose, _r, mgmt_rx) = user_port_switch();
    let mut caller = connected_here(&mut rose, HERE);
    let (_, _, link) = link_to_the_user(&mgmt_rx);
    link.say(link_up());
    assert_eq!(says(&mut rose, &mut caller), Some(link_up()));

    link.say(Received::Reset(Reset::Remote));
    let started_over = Reset::Rose { cause: ResetCause::DteOriginated, diagnostic: 0 };
    assert_eq!(says(&mut rose, &mut caller), Some(Received::Reset(started_over)));

    let asked = || Request::reset(ResetCause::NetworkCongestion, 9);
    caller.try_ask(asked()).unwrap();
    let heard = testkit::polled(HEARD_WITHIN, || {
        settle(&mut rose);
        link.requests().try_recv().ok().map(Request::from)
    });
    assert_eq!(heard, Some(asked()));
}

#[test]
fn with_user_link_resets_off_a_reset_of_a_call_to_the_user_port_is_not_passed_to_the_users_link() {
    use crate::session::Request;
    let (mut rose, _r, mgmt_rx) = user_port_switch();
    rose.user_link_resets = false;
    let mut caller = connected_here(&mut rose, HERE);
    let (_, _, link) = link_to_the_user(&mgmt_rx);
    link.say(link_up());
    assert_eq!(says(&mut rose, &mut caller), Some(link_up()));

    let (cause, diagnostic) = (ResetCause::NetworkCongestion, 9);
    caller.try_ask(Request::reset(cause, diagnostic)).unwrap();
    caller.try_ask(text("after")).unwrap();
    let heard = testkit::polled(HEARD_WITHIN, || {
        settle(&mut rose);
        link.requests().try_recv().ok().map(Request::from)
    });
    assert_eq!(heard, Some(text("after")));
}

#[test]
fn a_user_that_hangs_up_with_its_calls_queue_full_does_not_stop_the_thread_and_is_cleared_last() {
    let (mut rose, r, link) = user_connected_through_r();
    let pieces: [&'static [u8]; crate::session::DOWN_CAPACITY] =
        [b"0", b"1", b"2", b"3", b"4", b"5", b"6", b"7"];
    for piece in pieces {
        link.say(from_the_user(urf_protocol::ax25::Pid::NoLayer3, piece));
    }
    rose.tend();
    link.send_closed(crate::session::Closed::Normal);
    let tending = std::thread::spawn(move || {
        rose.tend();
        rose
    });
    testkit::polled(HEARD_WITHIN, || tending.is_finished().then_some(()))
        .expect("the ROSE thread does not wait for room in a queue it empties");
    let mut rose = tending.join().unwrap();

    let cleared = on(lci(1), clear_request(Cause::DteOriginated));
    let mut heard = Vec::new();
    for _ in 0..=pieces.len() {
        settle(&mut rose);
        heard.extend(r.heard());
        if heard.last() == Some(&cleared) {
            break;
        }
        let nr = urf_protocol::seq::Seq::new((heard.len() % 8) as u8, urf_protocol::seq::Mod8);
        r.sends(&mut rose, &on(lci(1), PacketBody::Rr { nr: nr.unwrap() }));
    }
    let mut expected: Vec<Packet> =
        (0..).zip(pieces).map(|(ns, piece)| on(lci(1), data(ns, 0, piece))).collect();
    expected.push(cleared);
    assert_eq!(heard, expected);
}

// --- calls put through to users on the user port ---

/// A ROSE thread at [`HERE`], NJ7P-3 on its one port, which is its
/// user port, with neighbor R linked: the thread, R, and management's
/// commands, where the links it places to users are asked for.
fn user_port_switch() -> (super::Rose, Neighbor, crossbeam_channel::Receiver<crate::switch::Command>)
{
    let (switch, mgmt_rx) = switch_on_port_1();
    let (setup, _, _) = setup_at(HERE);
    let setup = super::Setup { switch, user_port: Some(crate::port::num(1)), ..setup };
    let (_handle, mut rose) = super::build(setup, std::time::Instant::now());
    let r = Neighbor::linked(&mut rose, "N0R");
    (rose, r, mgmt_rx)
}

fn switch_on_port_1() -> (crate::switch::Handle, crossbeam_channel::Receiver<crate::switch::Command>)
{
    let (switch, mgmt_rx) = switch_waiting_on_port_1();
    switch.start_ports();
    (switch, mgmt_rx)
}

fn switch_waiting_on_port_1()
-> (crate::switch::Handle, crossbeam_channel::Receiver<crate::switch::Command>) {
    let (port_tx, _port_rx) = crossbeam_channel::unbounded();
    let mac = crate::port::Mac::for_tests("vhf", node(), port_tx);
    let (switch, mgmt_rx) = crate::switch::Handle::waiting(
        std::sync::Arc::new(std::collections::BTreeMap::from([(
            crate::port::num(1),
            std::sync::Arc::new(mac),
        )])),
        node(),
    );
    (switch, mgmt_rx)
}

fn one_neighbor_is_limited(switch: &crate::switch::Handle, call: &str, max_calls: u32) {
    let max_calls = urf::rose::MaxCalls::try_from(max_calls).expect("a limit");
    let limited = crate::port::Neighbor {
        via: urf::ax25::wire::Path::DIRECT,
        mode: None,
        max_calls: Some(max_calls),
        options: NeighborOptions::default(),
    };
    let mac = switch.mac(crate::port::num(1)).expect("port 1");
    mac.neighbors_are(std::collections::BTreeMap::from([(id(call), limited)]));
}

/// VK2DOT at `from` calls W1AW at `to`, on channel 1.
fn call_for_a_user(from: &str, to: &str) -> Packet {
    call_for(from, to, "W1AW")
}

fn call_for(from: &str, to: &str, user: &str) -> Packet {
    call_through(from, to, user, &[])
}

fn call_through(from: &str, to: &str, user: &str, digis: &[&str]) -> Packet {
    let facilities = Facilities {
        called: Party { address: address(to), call: Some(id(user)), digis: vec![] },
        calling: Party { address: address(from), call: Some(id("VK2DOT")), digis: ids(digis) },
        rand: None,
        failed: None,
    };
    on(
        lci(1),
        PacketBody::CallRequest {
            dest: address(to),
            src: address(from),
            facilities: facilities.encode().into(),
        },
    )
}

/// The link management was asked to build for the user: its origin,
/// and the link thread's end of its session.
fn link_to_the_user(
    mgmt_rx: &crossbeam_channel::Receiver<crate::switch::Command>,
) -> (crate::switch::LinkKey, crate::switch::Origin, crate::session::Attachment) {
    let born = new_link(mgmt_rx).expect("a link to the user");
    match *born.served {
        crate::switch::Served::Session(attachment, _) => (born.key, born.origin, attachment),
        _ => panic!("a link for a session"),
    }
}

fn ids(calls: &[&str]) -> Vec<station::Id> {
    calls.iter().map(|call| call.parse::<station::Id>().expect("a station")).collect()
}

/// A call for this switch no listener takes is held unanswered while
/// a link is placed to the station called on the user port, from the
/// caller as though through the calling address and this switch; the
/// call is accepted once the link is up, and what the user says goes
/// to the far end (W2VY, USERPORT).
#[test]
fn a_call_no_listener_takes_is_put_through_to_the_user_on_the_user_port() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    r.sends(&mut rose, &call_for_a_user(THERE, HERE));
    settle(&mut rose);
    assert_eq!(r.heard(), vec![], "held until the user answers");
    let (key, origin, link) = link_to_the_user(&mgmt_rx);
    assert_eq!((key.remote, key.local), (id("W1AW"), id("VK2DOT")));
    assert_eq!(
        origin,
        crate::switch::Origin {
            route: crate::switch::Route::along(ids(&["651002", "NJ7P-3"]), vec![]),
            opened: crate::switch::Opened::Outbound
        }
    );

    link.say(link_up());
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::CallAccepted)]);
    link.say(crate::session::Received::Data {
        pid: urf_protocol::ax25::Pid::NoLayer3,
        data: bytes::Bytes::from_static(b"hi"),
    });
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), data(0, 0, b"hi"))]);
}

/// A caller from another network is put through as though through its
/// DNIC as well, so the user can call it back (W2VY, Addressing).
#[test]
fn a_caller_from_another_dnic_is_put_through_with_its_dnic() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    r.sends(&mut rose, &call_for_a_user("3020617385", HERE));
    settle(&mut rose);
    let (_, origin, _link) = link_to_the_user(&mgmt_rx);
    assert_eq!(
        origin,
        crate::switch::Origin {
            route: crate::switch::Route::along(ids(&["617385", "3020", "NJ7P-3"]), vec![]),
            opened: crate::switch::Opened::Outbound
        }
    );
}

/// A user that refuses the link has the call cleared number busy, and
/// one that never answers, ship absent: neither is a network-level
/// cause, so no switch before this one tries another route.
#[test]
fn a_call_the_user_does_not_answer_is_cleared_busy_or_absent() {
    for (why, cause) in [
        (crate::session::Closed::Normal, Cause::NumberBusy),
        (crate::session::Closed::Timeout, Cause::ShipAbsent),
        (crate::session::Closed::NoRoute, Cause::ShipAbsent),
    ] {
        let (mut rose, r, mgmt_rx) = user_port_switch();
        r.sends(&mut rose, &call_for_a_user(THERE, HERE));
        settle(&mut rose);
        let (_, _, link) = link_to_the_user(&mgmt_rx);
        link.send_closed(why);
        settle(&mut rose);
        assert_eq!(r.heard(), vec![on(lci(1), clear_request(cause))], "a link closed {why:?}");
    }
}

#[test]
fn the_end_of_a_link_to_a_user_leaves_the_next_call_on_its_callers_channel_alone() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    r.sends(&mut rose, &call_for(THERE, HERE, "W1AW"));
    settle(&mut rose);
    let (_, _, to_w1aw) = link_to_the_user(&mgmt_rx);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);

    r.sends(&mut rose, &call_for(THERE, HERE, "K1ABC"));
    settle(&mut rose);
    let (key, _, to_k1abc) = link_to_the_user(&mgmt_rx);
    assert_eq!(key.remote, id("K1ABC"));
    to_w1aw.send_closed(crate::session::Closed::Normal);
    settle(&mut rose);
    assert_eq!(r.heard(), vec![], "the second call is still held");

    to_k1abc.say(link_up());
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::CallAccepted)]);
}

/// A link to the user that comes up and ends before the switch next
/// looks has ended all the same: the call is cleared as for a link that
/// never came up, and never accepted with no link to splice it to
/// (`rose_splice.tla`, AcceptedOnlyWithALink).
#[test]
fn a_call_whose_link_ends_as_it_comes_up_is_cleared_not_accepted() {
    for (why, cause) in [
        (crate::session::Closed::Normal, Cause::NumberBusy),
        (crate::session::Closed::LinkFailure, Cause::ShipAbsent),
    ] {
        let (mut rose, r, mgmt_rx) = user_port_switch();
        r.sends(&mut rose, &call_for_a_user(THERE, HERE));
        settle(&mut rose);
        let (_, _, link) = link_to_the_user(&mgmt_rx);
        link.say(link_up());
        link.send_closed(why);
        settle(&mut rose);
        assert_eq!(
            r.heard(),
            vec![on(lci(1), clear_request(cause))],
            "a link up and closed {why:?}"
        );
    }
}

/// An address this switch covers is taken as its own: a call for it is
/// put through to the user, not switched on.
#[test]
fn a_call_for_an_address_this_switch_covers_is_its_own() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    rose.addresses = Addresses::new(address(HERE), vec![address("2043651009")]);
    rose.routes.add(address("2043000000").prefix(4), r.via);
    r.sends(&mut rose, &call_for_a_user(THERE, "2043651009"));
    settle(&mut rose);
    assert_eq!(r.heard(), vec![], "not switched back");
    let (key, _, _link) = link_to_the_user(&mgmt_rx);
    assert_eq!(key.remote, id("W1AW"));
}

fn connected_here(rose: &mut super::Rose, to: &str) -> crate::session::Session {
    let (attachment, caller) = crate::session::attach();
    rose.connect(from(id("VK2DOT")), dial(to, id("W1AW")), attachment);
    caller
}

fn says(
    rose: &mut super::Rose,
    caller: &mut crate::session::Session,
) -> Option<crate::session::Received> {
    testkit::polled(HEARD_WITHIN, || {
        settle(rose);
        caller.try_recv()
    })
}

#[test]
fn a_call_from_this_node_to_its_own_address_is_put_through_to_the_user_on_the_user_port() {
    use crate::session::{Closed, Received, Request};
    let covered = "2043651009";
    for to in [HERE, covered] {
        let (mut rose, r, mgmt_rx) = user_port_switch();
        rose.addresses = Addresses::new(address(HERE), vec![address(covered)]);
        rose.routes.add(address("2043000000").prefix(4), r.via);
        let mut caller = connected_here(&mut rose, to);
        let (key, origin, link) = link_to_the_user(&mgmt_rx);
        assert_eq!((key.remote, key.local), (id("W1AW"), id("VK2DOT")));
        let route = crate::switch::Route::along(ids(&["651001", "NJ7P-3"]), vec![]);
        assert_eq!(
            origin,
            crate::switch::Origin { route, opened: crate::switch::Opened::Outbound }
        );
        settle(&mut rose);
        assert_eq!(caller.try_recv(), None, "unanswered until the user answers");

        link.say(link_up());
        assert_eq!(says(&mut rose, &mut caller), Some(link_up()));
        let pid = urf_protocol::ax25::Pid::NoLayer3;
        let (hello, hi) = (bytes::Bytes::from_static(b"hello"), bytes::Bytes::from_static(b"hi"));
        link.say(Received::Data { pid, data: hello.clone() });
        assert_eq!(says(&mut rose, &mut caller), Some(Received::Data { pid, data: hello }));
        caller.send(pid, hi.clone()).unwrap();
        let asked = testkit::polled(HEARD_WITHIN, || {
            settle(&mut rose);
            link.requests().try_recv().ok().map(Request::from)
        });
        assert!(
            matches!(&asked, Some(Request::Data { data, .. }) if *data == hi),
            "the user hears hi, not {asked:?}"
        );
        link.send_closed(Closed::Normal);
        assert_eq!(says(&mut rose, &mut caller), Some(Received::Closed(Closed::Normal)));
        assert_eq!(r.heard(), vec![], "nothing goes to a neighbor");
    }
}

#[test]
fn a_call_from_this_node_the_user_does_not_answer_is_cleared_busy_or_absent() {
    use crate::session::{Closed, Received};
    for (why, cause) in [(Closed::Normal, Cause::NumberBusy), (Closed::Timeout, Cause::ShipAbsent)]
    {
        let (mut rose, _r, mgmt_rx) = user_port_switch();
        let mut caller = connected_here(&mut rose, HERE);
        let (_, _, link) = link_to_the_user(&mgmt_rx);
        link.send_closed(why);
        let cleared = Closed::Cleared { cause, diagnostic: 0, failed_at: None, local: false };
        assert_eq!(says(&mut rose, &mut caller), Some(Received::Closed(cleared)));
    }
}

#[test]
fn a_caller_at_this_node_that_gives_up_takes_the_link_to_the_user_down() {
    let (mut rose, _r, mgmt_rx) = user_port_switch();
    let caller = connected_here(&mut rose, HERE);
    let (_, _, link) = link_to_the_user(&mgmt_rx);
    drop(caller);
    let asked = testkit::polled(HEARD_WITHIN, || {
        settle(&mut rose);
        link.requests().try_recv().ok().map(crate::session::Request::from)
    });
    assert!(matches!(asked, Some(crate::session::Request::Disconnect(_))), "{asked:?}");
}

/// With no user port, a call no listener takes is refused.
#[test]
fn with_no_user_port_a_call_no_listener_takes_is_refused() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    rose.user_port = None;
    r.sends(&mut rose, &call_for_a_user(THERE, HERE));
    settle(&mut rose);
    let refused = cleared_here(lci(1), Cause::NetworkCongestion, 120, &here());
    assert_eq!(r.heard(), vec![refused]);
    assert!(mgmt_rx.try_recv().is_err(), "no link placed");
}

#[test]
fn a_call_to_an_address_nobody_listens_on_yet_is_dropped_and_its_channel_freed_by_a_clear() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    let bound = rose.switch.listeners().bind(
        crate::listener::Kind::Rose,
        crate::listener::Address::Rose { address: address(HERE), ax25: Some(id("W1AW")) },
        crate::listener::Ports::Every,
        crate::listener::Takes::Rest,
    );
    r.sends(&mut rose, &call_for_a_user(THERE, HERE));
    settle(&mut rose);
    assert_eq!(r.heard(), vec![], "nothing is sent in reply");
    assert!(mgmt_rx.try_recv().is_err(), "and the user is not called");
    assert_eq!(rose.pairings(), 1, "the neighbor has the channel in use");
    let t3_later = rose.now + T3;
    step_at(&mut rose, t3_later);
    assert_eq!(rose.pairings(), 1, "no clear is out, so T3 does not run");

    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);
    assert_eq!(rose.pairings(), 0);

    let calls = rose.switch.listeners().listen(bound).expect("nobody listens on it yet");
    r.sends(&mut rose, &call_for_a_user(THERE, HERE));
    assert!(calls.try_take().is_some(), "the call made again is offered");
}

fn unanswered_from_r() -> (super::Rose, Neighbor) {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    rose.switch.listeners().bind(
        crate::listener::Kind::Rose,
        crate::listener::Address::Rose { address: address(HERE), ax25: Some(id("W1AW")) },
        crate::listener::Ports::Every,
        crate::listener::Takes::Rest,
    );
    r.sends(&mut rose, &call_for_a_user(THERE, HERE));
    assert_eq!(r.heard(), vec![]);
    (rose, r)
}

#[test]
fn a_call_request_on_the_channel_of_a_call_nobody_listens_for_yet_clears_it_with_diagnostic_21() {
    let (mut rose, r) = unanswered_from_r();
    r.sends(&mut rose, &call_for_a_user(THERE, HERE));
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::LocalProcedure, 21, &here())]);
}

#[test]
fn a_rose_switch_that_quiesces_clears_a_call_nobody_listens_for_yet() {
    let (mut rose, r) = unanswered_from_r();
    let down = quiesced(&mut rose);
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
    assert_eq!(down.try_recv(), Err(crossbeam_channel::TryRecvError::Empty));
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    settle(&mut rose);
    assert_eq!(down.try_recv(), Ok(()));
}

impl super::Rose {
    /// Calls switched through this node, and channels held for a
    /// clear's confirmation.
    pub(crate) fn pairings(&self) -> usize {
        self.calls.values().filter(|served| served.session().is_none()).count()
    }
}

/// A held call refused is cleared, the network congested, and nothing was
/// accepted first.
#[test]
fn a_held_call_refused_is_cleared_as_one_nobody_listens_for() {
    let (neighbored, held) = Neighbored::call_held();
    drop(held);
    assert_eq!(
        neighbored.vk2dot.next_heard(),
        Packet {
            lci: lci(1),
            body: PacketBody::ClearRequest {
                cause: Cause::NetworkCongestion,
                diagnostic: 120,
                facilities: bytes::Bytes::new(),
            },
        }
    );
    neighbored.stop();
}

#[test]
fn a_held_call_refused_with_a_cause_is_cleared_with_it() {
    let (neighbored, held) = Neighbored::call_held();
    held.refuse(Some(crate::session::Clear { cause: Cause::NumberBusy, diagnostic: 7 }));
    assert_eq!(
        neighbored.vk2dot.next_heard(),
        Packet {
            lci: lci(1),
            body: PacketBody::ClearRequest {
                cause: Cause::NumberBusy,
                diagnostic: 7,
                facilities: bytes::Bytes::new(),
            },
        }
    );
    neighbored.stop();
}

#[test]
fn a_call_over_the_loopback_refused_is_cleared_as_one_off_the_air_is() {
    let (mut rose, switch) = rose_at(HERE);
    let (_listener, calls) = switch.listeners().open(
        crate::listener::Kind::Rose,
        crate::listener::Address::Rose { address: address(HERE), ax25: Some(id("NJ7P-3")) },
        crate::listener::Ports::Every,
    );
    let (attachment, mut caller) = crate::session::attach();
    rose.connect(from(id("N7LEM")), dial(HERE, id("NJ7P-3")), attachment);
    drop(calls.try_take().expect("offered"));
    assert_eq!(
        testkit::polled(HEARD_WITHIN, || caller.try_recv()),
        Some(crate::session::Received::Closed(crate::session::Closed::Cleared {
            cause: Cause::NetworkCongestion,
            diagnostic: 120,
            failed_at: None,
            local: false,
        }))
    );
}

#[tokio::test]
async fn a_caller_that_clears_a_held_call_abandons_it_with_its_cause() {
    let (neighbored, mut held) = Neighbored::call_held();
    neighbored.vk2dot_sends(PacketBody::ClearRequest {
        cause: Cause::OutOfOrder,
        diagnostic: 0x42,
        facilities: bytes::Bytes::new(),
    });
    assert_eq!(
        held.abandoned().await,
        crate::session::Closed::Cleared {
            cause: Cause::OutOfOrder,
            diagnostic: 0x42,
            failed_at: None,
            local: false,
        }
    );
    drop(held);
    neighbored.stop();
}

#[test]
fn a_name_bound_at_a_covered_address_is_called_there() {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    rose.addresses = Addresses::new(address(HERE), vec![address(ELSEWHERE)]);
    let bound =
        crate::listener::Address::Rose { address: address(ELSEWHERE), ax25: Some(id("NJ7P-5")) };
    let (_listener, calls) = rose.switch.listeners().open(
        crate::listener::Kind::Rose,
        bound,
        crate::listener::Ports::Every,
    );
    r.sends(&mut rose, &call_through(THERE, ELSEWHERE, "NJ7P-5", &["W7AAA", "W7BBB"]));
    let Some(crate::listener::Incoming::Rose { called, ax25, via, through, .. }) = calls.try_take()
    else {
        panic!("the call is offered");
    };
    assert_eq!((called, ax25), (address(ELSEWHERE), Some(id("NJ7P-5"))));
    assert_eq!((via, through), (ids(&["W7BBB", "W7AAA"]), link_to(r.via)));
}

fn address_alone(at: &str) -> crate::listener::Address {
    crate::listener::Address::Rose { address: address(at), ax25: None }
}

#[test]
fn an_endpoint_naming_an_address_alone_is_offered_a_call_to_any_callsign_there() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    let every = crate::listener::Ports::Every;
    let (_here, here) =
        rose.switch.listeners().open(crate::listener::Kind::Rose, address_alone(HERE), every);
    r.sends(&mut rose, &call_for(THERE, HERE, "N0CALL-7"));
    let Some(crate::listener::Incoming::Rose { called, ax25, .. }) = here.try_take() else {
        panic!("the call is offered");
    };
    assert_eq!((called, ax25), (address(HERE), Some(id("N0CALL-7"))));
    assert!(mgmt_rx.try_recv().is_err(), "the user is not called");
}

fn call_without(called: Option<&str>, calling: Option<&str>) -> Packet {
    let party =
        |at, call: Option<&str>| Party { address: address(at), call: call.map(id), digis: vec![] };
    let facilities = Facilities {
        called: party(HERE, called),
        calling: party(THERE, calling),
        rand: None,
        failed: None,
    };
    let facilities = facilities.encode().into();
    on(lci(1), PacketBody::CallRequest { dest: address(HERE), src: address(THERE), facilities })
}

fn answering(rose: &super::Rose, at: crate::listener::Address) -> crate::listener::Arrivals {
    let every = crate::listener::Ports::Every;
    rose.switch.listeners().open(crate::listener::Kind::Rose, at, every).1
}

#[test]
fn a_call_that_gives_no_called_callsign_rings_the_endpoint_naming_the_address_alone() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    let named = crate::listener::Address::Rose { address: address(HERE), ax25: Some(id("KZ2X-7")) };
    let named = answering(&rose, named);
    let every = answering(&rose, address_alone(HERE));
    r.sends(&mut rose, &call_without(None, Some("VK2DOT")));
    let Some(crate::listener::Incoming::Rose { called, ax25, user, held: _ringing, .. }) =
        every.try_take()
    else {
        panic!("the call is offered");
    };
    assert_eq!((called, ax25, user), (address(HERE), None, Some(id("VK2DOT"))));
    assert!(named.try_take().is_none());
    assert_eq!(r.heard(), vec![]);
    assert!(mgmt_rx.try_recv().is_err(), "the user is not called");
}

#[test]
fn a_call_that_gives_no_calling_callsign_rings_and_says_so() {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    let named = crate::listener::Address::Rose { address: address(HERE), ax25: Some(id("KZ2X-7")) };
    let named = answering(&rose, named);
    r.sends(&mut rose, &call_without(Some("KZ2X-7"), None));
    let Some(crate::listener::Incoming::Rose { ax25, calling, user, held: _ringing, .. }) =
        named.try_take()
    else {
        panic!("the call is offered");
    };
    assert_eq!((ax25, calling, user), (Some(id("KZ2X-7")), address(THERE), None));
}

#[test]
fn a_call_that_gives_no_called_callsign_is_refused_where_every_endpoint_names_one() {
    let (mut rose, _switch) = rose_at(HERE);
    let r = Neighbor::linked(&mut rose, "N0R");
    let named = crate::listener::Address::Rose { address: address(HERE), ax25: Some(id("KZ2X-7")) };
    let named = answering(&rose, named);
    r.sends(&mut rose, &call_without(None, Some("VK2DOT")));
    assert_eq!(r.heard_octets(), vec![refused_at_this_node(1, 0x05, 120)]);
    assert!(named.try_take().is_none());
}

#[test]
fn a_call_that_gives_only_one_callsign_is_not_put_through_to_a_user() {
    for (called, calling) in [(None, Some("VK2DOT")), (Some("W1AW"), None)] {
        let (mut rose, r, mgmt_rx) = user_port_switch();
        r.sends(&mut rose, &call_without(called, calling));
        settle(&mut rose);
        assert_eq!(r.heard_octets(), vec![refused_at_this_node(1, 0x05, 120)]);
        assert!(mgmt_rx.try_recv().is_err(), "no link placed");
    }
}

#[test]
fn an_endpoint_naming_a_covered_address_alone_takes_its_calls_and_leaves_this_nodes_unanswered() {
    let (mut rose, r, mgmt_rx) = user_port_switch();
    rose.addresses = Addresses::new(address(HERE), vec![address(ELSEWHERE)]);
    rose.user_port = None;
    let every = crate::listener::Ports::Every;
    let (_elsewhere, elsewhere) =
        rose.switch.listeners().open(crate::listener::Kind::Rose, address_alone(ELSEWHERE), every);
    r.sends(&mut rose, &call_for(THERE, ELSEWHERE, "N0CALL-7"));
    let Some(crate::listener::Incoming::Rose { called, ax25, held: _ringing, .. }) =
        elsewhere.try_take()
    else {
        panic!("the call is offered");
    };
    assert_eq!((called, ax25), (address(ELSEWHERE), Some(id("N0CALL-7"))));

    r.sends(&mut rose, &Packet { lci: lci(2), ..call_for_a_user(THERE, HERE) });
    settle(&mut rose);
    let refused = cleared_here(lci(2), Cause::NetworkCongestion, 120, &here());
    assert_eq!(r.heard(), vec![refused]);
    assert!(mgmt_rx.try_recv().is_err(), "no link placed");
}

#[test]
fn a_call_to_an_address_not_this_nodes_is_switched_on_though_a_listener_names_it() {
    let (mut rose, l, r) = switching();
    let calls = answering(&rose, address_alone(THERE));
    l.sends(&mut rose, &call_for(ELSEWHERE, THERE, "VK2DOT"));
    let heard = r.heard();
    let [Packet { body: PacketBody::CallRequest { dest, .. }, .. }] = &heard[..] else {
        panic!("a CALL REQUEST, not {heard:?}");
    };
    assert_eq!(*dest, address(THERE));
    assert!(calls.try_take().is_none());
}

#[test]
fn a_call_from_this_node_to_an_address_not_its_own_goes_out_though_a_listener_names_it() {
    let (mut rose, _l, r) = switching();
    let calls = answering(&rose, address_alone(THERE));
    let (attachment, _session) = crate::session::attach();
    rose.connect(from(id("N7LEM")), dial(THERE, id("VK2DOT")), attachment);
    let heard = r.heard();
    let [Packet { body: PacketBody::CallRequest { dest, .. }, .. }] = &heard[..] else {
        panic!("a CALL REQUEST, not {heard:?}");
    };
    assert_eq!(*dest, address(THERE));
    assert!(calls.try_take().is_none());
}

/// A call the far end clears tells its session the clear's own cause
/// and diagnostic, whatever they mean to the switch.
#[test]
fn a_call_the_far_end_clears_tells_its_session_the_cause_and_diagnostic() {
    let (neighbored, session) = Neighbored::call_taken();
    let (mut reader, _writer) = session.split();
    neighbored.vk2dot_sends(PacketBody::ClearRequest {
        cause: Cause::OutOfOrder,
        diagnostic: 0x42,
        facilities: bytes::Bytes::new(),
    });
    let closed = testkit::polled(HEARD_WITHIN, || match reader.try_recv() {
        Ok(Some(crate::session::Received::Closed(why))) => Some(why),
        _ => None,
    });
    assert_eq!(
        closed,
        Some(crate::session::Closed::Cleared {
            cause: Cause::OutOfOrder,
            diagnostic: 0x42,
            failed_at: None,
            local: false,
        })
    );
    neighbored.stop();
}

#[test]
fn a_clear_that_says_where_the_call_failed_tells_its_session() {
    let (mut rose, _l, r) = switching();
    let (mut reader, _writer) = place_call(&mut rose);
    let at = Failed { call: id("VE7APU"), address: address(ELSEWHERE) };
    let body = PacketBody::ClearRequest {
        cause: Cause::NumberBusy,
        diagnostic: 0x42,
        facilities: at.encode().into(),
    };
    r.sends(&mut rose, &on(lci(1), body));
    assert_eq!(
        told(&mut reader),
        vec![
            requested(r.via),
            linked(r.via),
            crate::session::Received::Closed(crate::session::Closed::Cleared {
                cause: Cause::NumberBusy,
                diagnostic: 0x42,
                failed_at: Some(at),
                local: false,
            }),
        ]
    );
}

#[test]
fn a_call_waiting_on_its_neighbors_link_is_told_when_the_link_comes_up() {
    let (mut rose, _r, _mgmt_rx) = user_port_switch();
    let via = super::Via { id: id("N0L"), port: crate::port::num(1) };
    rose.routes.add(address(THERE).prefix(10), via);
    let (mut reader, _writer) = place_call(&mut rose);
    assert_eq!(told(&mut reader), vec![requested_on(via, 4095, 0x00A5)]);
    rose.link_up(via);
    assert_eq!(told(&mut reader), vec![linked(via)]);
}

fn asked_for() -> urf::packet::wire::Settings<Setting> {
    let settings = vec![
        Setting::T1(Duration::from_secs(10)),
        Setting::T2(Duration::from_secs(20)),
        Setting::T3(Duration::from_secs(30)),
        Setting::Idle(Some(Duration::from_secs(60))),
        Setting::Paclen(urf::packet::wire::Bounded::new(4).unwrap()),
        Setting::HoldBack(Duration::from_secs(7)),
    ];
    urf::packet::wire::Settings::new(settings).unwrap()
}

fn dialed(rose: &mut super::Rose, dial: Dial) -> (crate::session::Reader, crate::session::Writer) {
    let (attachment, session) = crate::session::attach();
    rose.connect(from(id("N7LEM")), dial, attachment);
    session.split()
}

#[test]
fn a_call_names_its_digipeaters_and_calls_its_own_user_when_it_names_nobody() {
    let (mut rose, _l, r) = switching();
    let digis = ids(&["W7AAA", "W7BBB"]);
    let via = urf::rose::wire::Path::new(digis.clone()).unwrap();
    let via = urf::rose::wire::Digipeaters::called_side(via);
    let call = Dial { called: None, via, ..dial(THERE, id("VK2DOT")) };
    let _session = dialed(&mut rose, call);
    let heard = r.heard();
    let [Packet { body: PacketBody::CallRequest { dest, src, facilities }, .. }] = &heard[..]
    else {
        panic!("a CALL REQUEST, not {heard:?}");
    };
    assert_eq!((*dest, *src), (address(THERE), address(HERE)));
    let (facilities, _) = Facilities::parse(facilities).expect("our own facilities");
    let called = Party { address: address(THERE), call: Some(id("N7LEM")), digis };
    assert_eq!(facilities.called, called);
    let calling = Party { address: address(HERE), call: Some(id("N7LEM")), digis: vec![] };
    assert_eq!(facilities.calling, calling);
}

fn through(called: &[&str], calling: &[&str]) -> urf::rose::wire::Digipeaters {
    let path = |hops| urf::rose::wire::Path::new(ids(hops)).unwrap();
    urf::rose::wire::Digipeaters::called_side(path(called))
        .with_calling_side(path(calling))
        .expect("six at most")
}

#[test]
fn a_call_request_lists_the_callers_digipeaters_marked_and_then_those_of_the_station_called() {
    let (mut rose, _l, r) = switching();
    let via = through(&["W7CCC"], &["W7AAA", "W7BBB"]);
    let _session = dialed(&mut rose, Dial { via, ..dial(THERE, id("VK2DOT")) });
    let expected = [
        &[0x10, 0x01, 0x0B, 0xAA, 0x20, 0x43, 0x65, 0x10, 0x02, 0x20, 0x43, 0x65, 0x10, 0x01][..],
        &[0x57, 0x00, 0x00, 0x7F, 0x00, 0xA5],
        &[0xEF, 0x15],
        &[0xAE, 0x6E, 0x82, 0x82, 0x82, 0x40, 0xE0],
        &[0xAE, 0x6E, 0x84, 0x84, 0x84, 0x40, 0xE0],
        &[0xAE, 0x6E, 0x86, 0x86, 0x86, 0x40, 0x60],
        &[0xEB, 0x07, 0xAE, 0x6E, 0x82, 0x82, 0x82, 0x40, 0x60],
        &[0xE9, 0x07, 0xAE, 0x6E, 0x86, 0x86, 0x86, 0x40, 0x60],
        &[0x00, 0x0F],
        &[0xC9, 0x12, 0x22, 0x47, 0x00, 0x11, 0x0A, 0x20, 0x43, 0x65, 0x10, 0x02],
        b"VK2DOT-0",
        &[0xCB, 0x11, 0x20, 0x47, 0x00, 0x11, 0x0A, 0x20, 0x43, 0x65, 0x10, 0x01],
        b"N7LEM-0",
    ];
    assert_eq!(r.heard_octets(), vec![expected.concat()]);
}

#[test]
fn a_call_over_the_loopback_rings_with_the_reply_path_and_the_called_sides_digipeaters() {
    let (mut rose, _switch) = rose_at(HERE);
    let calls = answering(&rose, address_alone(HERE));
    let via = through(&["W7CCC", "W7DDD"], &["W7AAA", "W7BBB"]);
    let _session = dialed(&mut rose, Dial { via, ..dial(HERE, id("NJ7P-3")) });
    let Some(crate::listener::Incoming::Rose { via, called_via, held: _ringing, .. }) =
        calls.try_take()
    else {
        panic!("the call is offered");
    };
    assert_eq!((via, called_via), (ids(&["W7BBB", "W7AAA"]), ids(&["W7CCC", "W7DDD"])));
}

#[test]
fn a_neighbors_call_rings_with_the_reply_path_and_the_called_sides_digipeaters_as_listed() {
    let (mut rose, r, _mgmt) = user_port_switch();
    let calls = answering(&rose, address_alone(HERE));
    let facilities = Facilities {
        called: Party {
            address: address(HERE),
            call: Some(id("KZ2X-7")),
            digis: ids(&["W7CCC", "W7DDD"]),
        },
        calling: Party {
            address: address(THERE),
            call: Some(id("VK2DOT")),
            digis: ids(&["W7AAA", "W7BBB"]),
        },
        rand: None,
        failed: None,
    };
    r.sends(
        &mut rose,
        &on(
            lci(1),
            PacketBody::CallRequest {
                dest: address(HERE),
                src: address(THERE),
                facilities: facilities.encode().into(),
            },
        ),
    );
    let Some(crate::listener::Incoming::Rose { via, called_via, held: _ringing, .. }) =
        calls.try_take()
    else {
        panic!("the call is offered");
    };
    assert_eq!((via, called_via), (ids(&["W7BBB", "W7AAA"]), ids(&["W7CCC", "W7DDD"])));
}

#[test]
fn a_call_says_the_address_it_is_placed_from() {
    let (mut rose, _l, r) = switching();
    let (attachment, _session) = crate::session::attach();
    let covered = urf::rose::wire::Station { address: address(ELSEWHERE), ax25: id("N7LEM") };
    rose.connect(covered, dial(THERE, id("VK2DOT")), attachment);
    let heard = r.heard();
    let [Packet { body: PacketBody::CallRequest { src, facilities, .. }, .. }] = &heard[..] else {
        panic!("a CALL REQUEST, not {heard:?}");
    };
    assert_eq!(*src, address(ELSEWHERE));
    let (facilities, _) = Facilities::parse(facilities).expect("our own facilities");
    let calling = Party { address: address(ELSEWHERE), call: Some(id("N7LEM")), digis: vec![] };
    assert_eq!(facilities.calling, calling);
}

#[test]
fn a_call_is_run_by_the_options_it_is_asked_for_with() {
    let usual = protocol::rose::state::Params::default();
    let expected = protocol::rose::state::Params {
        t1: Duration::from_secs(10),
        t2: Duration::from_secs(20),
        t3: Duration::from_secs(30),
        idle: Some(Duration::from_secs(60)),
        hold_back: Duration::from_secs(7),
        client_paclen: NonZeroUsize::new(4),
        ..usual
    };
    assert_eq!(super::tuned(usual, &asked_for()), expected);
    let long = Setting::Paclen(urf::packet::wire::Bounded::new(1000).unwrap());
    let held = protocol::rose::state::Params { client_paclen: NonZeroUsize::new(253), ..usual };
    assert_eq!(super::tuned(usual, &[long]), held);
}

#[test]
fn a_call_nobody_answers_within_the_t1_it_asks_for_is_cleared() {
    let (mut rose, _l, r) = switching();
    let call = Dial { options: asked_for(), ..dial(THERE, id("VK2DOT")) };
    let _session = dialed(&mut rose, call);
    assert_eq!(r.heard().len(), 1);
    rose.now += Duration::from_secs(10);
    rose.fire_timers();
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
}

#[test]
fn data_is_acknowledged_once_the_hold_back_the_call_asks_for_has_passed() {
    let (mut rose, _l, r) = switching();
    let call = Dial { options: asked_for(), ..dial(THERE, id("VK2DOT")) };
    let _session = dialed(&mut rose, call);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"CQ")));
    rose.now += Duration::from_secs(6);
    rose.fire_timers();
    assert_eq!(r.heard(), vec![]);
    rose.now += Duration::from_secs(1);
    rose.fire_timers();
    let nr = urf_protocol::seq::Seq::new(1, urf_protocol::seq::Mod8).unwrap();
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::Rr { nr })]);
}

#[test]
fn an_idle_call_is_cleared_and_its_session_told_it_was_idle() {
    let (mut rose, _l, r) = switching();
    let call = Dial { options: asked_for(), ..dial(THERE, id("VK2DOT")) };
    let (mut reader, _writer) = dialed(&mut rose, call);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = told(&mut reader);
    rose.now += Duration::from_secs(60);
    rose.fire_timers();
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    rose.tend();
    let closed = crate::session::Received::Closed(crate::session::Closed::Idle);
    assert_eq!(told(&mut reader), vec![closed]);
}

#[test]
fn a_call_given_up_is_cleared_with_the_cause_its_session_gives() {
    let (mut rose, _l, r) = switching();
    let (_reader, writer) = place_call(&mut rose);
    let _ = r.heard();
    writer.clear(crate::session::Clear { cause: Cause::RemoteProcedure, diagnostic: 3 }).unwrap();
    let (key, now) = ((r.via, lci(1)), rose.now);
    let asked = rose.calls[&key]
        .session()
        .and_then(crate::served::Served::attachment)
        .expect("served")
        .asked()
        .unwrap();
    assert!(rose.step(Picked::Session(key, Ok(asked)), now));
    let cause = Cause::RemoteProcedure;
    let clear = PacketBody::ClearRequest { cause, diagnostic: 3, facilities: bytes::Bytes::new() };
    assert_eq!(r.heard(), vec![on(lci(1), clear)]);
}

#[test]
fn a_call_reads_whole_packets_with_their_q_bit_and_a_reset_with_its_cause() {
    use crate::session::{Loss, Received, Reset};
    let (mut rose, _l, r) = switching();
    let (mut reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = told(&mut reader);
    let piece = |ns: u8, q, more, data: &'static [u8]| {
        let zero = urf_protocol::seq::Seq::zero(urf_protocol::seq::Mod8);
        let ns = (0..ns).fold(zero, |seq, _| seq.next());
        let data = bytes::Bytes::from_static(data);
        on(lci(1), PacketBody::Data { ns, nr: zero, q, more, data })
    };
    r.sends(&mut rose, &piece(0, true, true, b"qual"));
    assert_eq!(told(&mut reader), vec![]);
    r.sends(&mut rose, &piece(1, true, false, b"ified"));
    let qualified = Received::Qualified(bytes::Bytes::from_static(b"qualified"));
    assert_eq!(told(&mut reader), vec![qualified]);

    r.sends(&mut rose, &piece(2, false, true, b"cut "));
    let (cause, diagnostic) = (ResetCause::NetworkCongestion, 7);
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetRequest { cause, diagnostic }));
    let reset = Reset::Rose { cause, diagnostic };
    assert_eq!(told(&mut reader), vec![Received::Lost(Loss::Reassembly), Received::Reset(reset)]);
    r.sends(&mut rose, &piece(0, false, false, b"next"));
    let next = bytes::Bytes::from_static(b"next");
    assert_eq!(told(&mut reader), vec![data_received(next)]);
}

fn data_received(data: bytes::Bytes) -> crate::session::Received {
    crate::session::Received::Data { pid: urf_protocol::ax25::Pid::NoLayer3, data }
}

#[test]
fn qualified_data_goes_with_the_q_bit_on_every_piece() {
    let (mut rose, _l, r) = switching();
    let (_reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = r.heard();
    let data = bytes::Bytes::from(vec![b'q'; 254]);
    let (key, now) = ((r.via, lci(1)), rose.now);
    let asks = crate::session::Request::Qualified(data);
    assert!(rose.step(Picked::Session(key, Ok(asks)), now));
    let sent: Vec<(bool, bool, usize)> = r
        .heard()
        .into_iter()
        .map(|packet| match packet.body {
            PacketBody::Data { q, more, data, .. } => (q, more, data.len()),
            other => panic!("data, not {other:?}"),
        })
        .collect();
    assert_eq!(sent, vec![(true, true, 253), (true, false, 1)]);
}

#[test]
fn a_call_this_end_clears_says_so_with_the_cause_it_gave() {
    let (mut rose, _l, r) = switching();
    let (mut reader, writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = told(&mut reader);
    writer.clear(crate::session::Clear { cause: Cause::RemoteProcedure, diagnostic: 3 }).unwrap();
    let (key, now) = ((r.via, lci(1)), rose.now);
    let asked = rose.calls[&key]
        .session()
        .and_then(crate::served::Served::attachment)
        .expect("served")
        .asked()
        .unwrap();
    assert!(rose.step(Picked::Session(key, Ok(asked)), now));
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    let closed = crate::session::Closed::Cleared {
        cause: Cause::RemoteProcedure,
        diagnostic: 3,
        failed_at: None,
        local: true,
    };
    assert_eq!(told(&mut reader), vec![crate::session::Received::Closed(closed)]);
}

#[test]
fn a_session_that_aborts_its_call_is_closed_at_once_and_the_call_cleared_as_it_asks() {
    let (mut rose, _l, r) = switching();
    let (mut reader, writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = (told(&mut reader), r.heard());
    writer.abort(Some(crate::session::Clear { cause: Cause::RemoteProcedure, diagnostic: 3 }));
    let now = rose.now;
    assert!(rose.step(Picked::Nothing, now));
    let closed = crate::session::Received::Closed(crate::session::Closed::Local);
    assert_eq!(told(&mut reader), vec![closed]);
    let cause = Cause::RemoteProcedure;
    let clear = PacketBody::ClearRequest { cause, diagnostic: 3, facilities: bytes::Bytes::new() };
    assert_eq!(r.heard(), vec![on(lci(1), clear)]);
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert!(rose.calls.is_empty());
}

#[test]
fn a_held_call_is_answered_with_the_options_its_answer_gives() {
    let (neighbored, held) = Neighbored::call_held();
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let session = runtime.block_on(held.accept(asked_for())).expect("accepted");
    assert_eq!(
        neighbored.vk2dot.next_heard(),
        Packet { lci: lci(1), body: PacketBody::CallAccepted }
    );
    let (_reader, writer) = session.split();
    writer.send(urf_protocol::ax25::Pid::NoLayer3, bytes::Bytes::from_static(b"CQ CQ")).unwrap();
    let PacketBody::Data { ns, nr, q, data: first, .. } = data(0, 0, b"CQ C") else {
        unreachable!("DATA");
    };
    let first = PacketBody::Data { ns, nr, q, more: true, data: first };
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), first));
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), data(1, 0, b"Q")));
    neighbored.stop();
}

#[test]
fn an_option_set_on_a_call_is_answered_with_what_is_in_effect() {
    use crate::session::{Ask, Request, Tuning};
    let (mut rose, _l, r) = switching();
    let (_reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let secs = Duration::from_secs;
    let paclen = |n| Setting::Paclen(urf::packet::wire::Bounded::new(n).unwrap());
    for (asked, in_effect) in [
        (Setting::T2(secs(20)), Setting::T2(secs(20))),
        (Setting::T3(secs(30)), Setting::T3(secs(30))),
        (Setting::HoldBack(secs(7)), Setting::HoldBack(secs(7))),
        (Setting::Idle(Some(secs(60))), Setting::Idle(Some(secs(60)))),
        (paclen(4), paclen(4)),
        (paclen(1000), paclen(253)),
        (paclen(32_639), paclen(253)),
    ] {
        let name = urf::packet::wire::Setting::name(&asked);
        for ask in [Ask::Set(asked), Ask::Get(name)] {
            let (tuning, mut replied) = Tuning::new(ask);
            let now = rose.now;
            rose.step(Picked::Session((r.via, lci(1)), Ok(Request::Rose(tuning))), now);
            assert_eq!(replied.try_recv(), Ok(Some(in_effect.clone())));
        }
    }
}

#[test]
fn a_session_is_given_the_figures_of_its_call() {
    use urf::packet::calls::SequenceNumbers;

    use crate::session::{Figures, Frames, Request, Sending};
    let nr = urf_protocol::seq::Seq::zero(urf_protocol::seq::Mod8);
    let (mut rose, _l, r) = switching();
    let (reader, _writer) = place_call(&mut rose);
    let start = rose.now;
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let text = |text| bytes::Bytes::from_static(text);
    let written = [
        Request::Data { pid: urf_protocol::ax25::Pid::NoLayer3, data: text(b"one") },
        Request::Qualified(text(b"two")),
        Request::Qualified(text(b"three")),
    ];
    for request in written {
        assert!(rose.step(Picked::Session((r.via, lci(1)), Ok(request)), start));
    }
    let quiet = crate::session::Call::Rose(crate::session::RoseCall {
        state: urf::rose::wire::CallState::DataTransfer,
        timer: None,
        idle: None,
    });
    let all_out = Figures {
        taken: 3,
        acknowledged: 0,
        link: None,
        paclen: None,
        effective_packet_size: None,
        call: Some(quiet),
        through: None,
        resets: 0,
        closed: None,
        frames: Frames { sent: 4, again: 0, received: 1, rejects: 0, heard: Some(start) },
        sending: Sending {
            round_trip: None,
            window: std::num::NonZeroU8::new(7),
            unsent: 0,
            unacknowledged: 3,
            sequence: SequenceNumbers { send: 3, receive: 0, acknowledged: 0 },
        },
    };
    assert_eq!(reader.figures(), all_out);

    rose.now = start + Duration::from_secs(4);
    r.sends(&mut rose, &on(lci(1), PacketBody::Rej { nr }));
    let frames = Frames { sent: 7, again: 3, received: 2, rejects: 0, heard: Some(rose.now) };
    assert_eq!(reader.figures(), Figures { frames, ..all_out });

    r.sends(&mut rose, &on(lci(1), data(0, 2, b"four")));
    let numbers = SequenceNumbers { send: 3, receive: 1, acknowledged: 2 };
    assert_eq!(reader.figures().sending.sequence, numbers);
}

#[test]
fn a_link_no_route_names_is_let_go_once_quiet_unless_a_call_is_on_it() {
    let (mut rose, l, r) = switching();
    let _call = place_call(&mut rose);
    rose.routes = protocol::rose::route::Routes::default();
    let start = rose.now;
    let quiet = start + Duration::from_secs(300);
    let lets_go = |link: &Neighbor| {
        link.link.all_asked().contains(&crate::session::Request::Disconnect(None))
    };
    assert!(rose.step(Picked::Nothing, start));
    let _ = r.heard();
    assert!(rose.step(Picked::Nothing, quiet));
    assert!(lets_go(&l));
    assert!(!lets_go(&r));

    l.link.send_closed(crate::session::Closed::Normal);
    assert!(rose.step(Picked::Nothing, quiet));
    assert!(!rose.links.is_up(l.via));
    assert!(!rose.out_of_order.contains_key(&l.via));
}

#[test]
fn the_end_of_a_link_let_go_frees_the_channels_whose_clears_were_never_confirmed() {
    let (mut rose, l, _r) = switching();
    rose.params.t3 = Duration::from_secs(600);
    let start = rose.now;
    l.sends(
        &mut rose,
        &on(
            lci(4),
            PacketBody::CallRequest {
                dest: address(ELSEWHERE),
                src: address(HERE),
                facilities: bytes::Bytes::new(),
            },
        ),
    );
    assert_eq!(rose.calls.len(), 1, "the refusal's clear is out");
    assert!(rose.step(Picked::Nothing, start));
    assert!(rose.step(Picked::Nothing, start + Duration::from_secs(300)));
    l.link.send_closed(crate::session::Closed::Normal);
    assert!(rose.step(Picked::Nothing, start + Duration::from_secs(300)));
    assert!(rose.calls.is_empty());
}

fn call_on_with_user_data(channel: u16, user_data: &[u8]) -> Packet {
    let Packet { body: PacketBody::CallRequest { dest, src, facilities }, .. } =
        call_for(THERE, HERE, "IP")
    else {
        panic!("a CALL REQUEST");
    };
    let facilities = [facilities.to_vec(), user_data.to_vec()].concat().into();
    on(lci(channel), PacketBody::CallRequest { dest, src, facilities })
}

fn rose_endpoint(rose: &super::Rose, identifiers: &[u8]) -> crate::listener::Arrivals {
    let takes = match identifiers {
        [] => crate::listener::Takes::Rest,
        listed => crate::listener::Takes::Only(crate::listener::Listing {
            octets: listed.iter().copied().collect(),
            peers: vec![],
        }),
    };
    let at = crate::listener::Address::Rose { address: address(HERE), ax25: Some(id("IP")) };
    let every = crate::listener::Ports::Every;
    rose.switch.listeners().open_taking(crate::listener::Kind::Rose, at, every, takes).1
}

fn rung_with(calls: &crate::listener::Arrivals) -> Option<Vec<u8>> {
    match calls.try_take()? {
        crate::listener::Incoming::Rose { user_data, .. } => Some(user_data.to_vec()),
        _ => panic!("a ROSE call"),
    }
}

#[test]
fn a_call_whose_user_data_begins_with_a_listed_identifier_rings_that_endpoint() {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    let ip = rose_endpoint(&rose, &[0xCC]);
    let text = rose_endpoint(&rose, &[]);
    r.sends(&mut rose, &call_on_with_user_data(1, &[0xCC]));
    settle(&mut rose);
    assert_eq!(rung_with(&ip), Some(vec![0xCC]));
    assert_eq!(rung_with(&text), None);
}

#[test]
fn a_call_with_no_user_data_or_another_first_octet_rings_the_endpoint_that_lists_none() {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    let ip = rose_endpoint(&rose, &[0xCC]);
    let text = rose_endpoint(&rose, &[]);
    r.sends(&mut rose, &call_on_with_user_data(1, &[]));
    r.sends(&mut rose, &call_on_with_user_data(2, &[0xCD, 1]));
    settle(&mut rose);
    assert_eq!(rung_with(&text), Some(vec![]));
    assert_eq!(rung_with(&text), Some(vec![0xCD, 1]));
    assert_eq!(rung_with(&ip), None);
}

#[test]
fn a_dialed_call_sends_its_user_data() {
    let (mut rose, _l, r) = switching();
    let user_data = urf::rose::wire::UserData::new(bytes::Bytes::from_static(&[0xCC])).unwrap();
    let _session = dialed(&mut rose, Dial { user_data, ..dial(THERE, id("VK2DOT")) });
    let heard = r.heard();
    let [Packet { body: PacketBody::CallRequest { facilities, .. }, .. }] = &heard[..] else {
        panic!("a CALL REQUEST, not {heard:?}");
    };
    let (_, user_data) = Facilities::parse(facilities).expect("our own facilities");
    assert_eq!(user_data, [0xCC]);
}

#[test]
fn a_call_with_more_than_sixteen_octets_of_user_data_is_cleared() {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    let text = rose_endpoint(&rose, &[]);
    r.sends(&mut rose, &call_on_with_user_data(1, &[0xCC; 17]));
    settle(&mut rose);
    let heard = r.heard();
    let [Packet { body: PacketBody::ClearRequest { cause, diagnostic, .. }, .. }] = &heard[..]
    else {
        panic!("a CLEAR REQUEST, not {heard:?}");
    };
    assert_eq!((*cause, *diagnostic), (Cause::LocalProcedure, 39));
    assert!(text.try_take().is_none());
}

fn counted(length: usize) -> bytes::Bytes {
    (0..length).map(|n| (n % 251) as u8).collect::<Vec<u8>>().into()
}

fn data_of(ns: u8, more: bool, data: bytes::Bytes) -> PacketBody {
    let seq = |n| urf_protocol::seq::Seq::new(n, urf_protocol::seq::Mod8).expect("a number");
    PacketBody::Data { ns: seq(ns), nr: seq(0), q: false, more, data }
}

fn paclen(n: u32) -> Setting {
    Setting::Paclen(urf::packet::wire::Bounded::new(n).unwrap())
}

fn accepted_call_with(rose: &mut super::Rose, r: &Neighbor, options: Vec<Setting>) {
    let options = urf::packet::wire::Settings::new(options).unwrap();
    let call = Dial { options, ..dial(THERE, id("VK2DOT")) };
    let (_reader, _writer) = dialed(rose, call);
    let _ = r.heard();
    r.sends(rose, &on(lci(1), PacketBody::CallAccepted));
}

fn writes(rose: &mut super::Rose, r: &Neighbor, data: bytes::Bytes) {
    let request = crate::session::Request::Data { pid: urf_protocol::ax25::Pid::NoLayer3, data };
    let now = rose.now;
    assert!(rose.step(Picked::Session((r.via, lci(1)), Ok(request)), now));
}

fn in_pieces_of_253(message: &bytes::Bytes) -> Vec<Packet> {
    in_pieces_of_253_on(lci(1), message)
}

fn in_pieces_of_253_on(channel: Lci, message: &bytes::Bytes) -> Vec<Packet> {
    vec![
        on(channel, data_of(0, true, message.slice(..253))),
        on(channel, data_of(1, true, message.slice(253..506))),
        on(channel, data_of(2, false, message.slice(506..))),
    ]
}

#[test]
fn a_message_longer_than_the_default_paclen_goes_in_pieces_marked_m_but_for_the_last() {
    let (mut rose, _l, r) = switching();
    accepted_call_with(&mut rose, &r, vec![]);
    let message = counted(700);
    writes(&mut rose, &r, message.clone());
    assert_eq!(r.heard(), in_pieces_of_253(&message));
}

#[test]
fn a_call_placed_with_a_paclen_longer_than_the_configured_one_is_cut_at_the_configured_one() {
    let (mut rose, _l, r) = switching();
    accepted_call_with(&mut rose, &r, vec![paclen(1000)]);
    let message = counted(700);
    writes(&mut rose, &r, message.clone());
    assert_eq!(r.heard(), in_pieces_of_253(&message));
}

#[test]
fn a_call_answered_with_a_paclen_longer_than_the_configured_one_is_cut_at_the_configured_one() {
    let (neighbored, held) = Neighbored::call_held();
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let options = urf::packet::wire::Settings::new(vec![paclen(1000)]).unwrap();
    let session = runtime.block_on(held.accept(options)).expect("accepted");
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), PacketBody::CallAccepted));
    let (_reader, writer) = session.split();
    let message = counted(700);
    writer.send(urf_protocol::ax25::Pid::NoLayer3, message.clone()).unwrap();
    for piece in in_pieces_of_253(&message) {
        assert_eq!(neighbored.vk2dot.next_heard(), piece);
    }
    neighbored.stop();
}

#[test]
fn the_configured_paclen_is_a_placed_calls_when_its_client_sets_none_and_a_shorter_one_wins() {
    let message = counted(700);
    let (mut rose, _l, r) = switching();
    rose.params.paclen = NonZeroUsize::new(1000).unwrap();
    accepted_call_with(&mut rose, &r, vec![]);
    writes(&mut rose, &r, message.clone());
    assert_eq!(r.heard(), vec![on(lci(1), data_of(0, false, message.clone()))]);

    let (mut rose, _l, r) = switching();
    rose.params.paclen = NonZeroUsize::new(1000).unwrap();
    accepted_call_with(&mut rose, &r, vec![paclen(253)]);
    writes(&mut rose, &r, message.clone());
    assert_eq!(r.heard(), in_pieces_of_253(&message));
}

#[test]
fn the_configured_paclen_is_an_answered_calls_when_its_client_sets_none() {
    let long = protocol::rose::state::Params {
        paclen: NonZeroUsize::new(1000).unwrap(),
        ..protocol::rose::state::Params::default()
    };
    let (neighbored, held) = Neighbored::call_held_with(long);
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let session =
        runtime.block_on(held.accept(urf::packet::wire::Settings::default())).expect("accepted");
    assert_eq!(
        neighbored.vk2dot.next_heard(),
        Packet { lci: lci(1), body: PacketBody::CallAccepted }
    );
    let (_reader, writer) = session.split();
    let message = counted(700);
    writer.send(urf_protocol::ax25::Pid::NoLayer3, message.clone()).unwrap();
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), data_of(0, false, message)));
    neighbored.stop();
}

#[test]
fn a_data_packet_longer_than_paclen_with_no_m_reaches_the_session_whole_with_long_data_packets() {
    let (mut rose, _l, r) = switching_through_n0r_with(call_option(Workaround::LongDataPackets));
    let (mut reader, _writer) = place_call(&mut rose);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = told(&mut reader);
    let message = counted(700);
    r.sends(&mut rose, &on(lci(1), data_of(0, false, message.clone())));
    rose.tend();
    assert_eq!(
        told(&mut reader),
        vec![crate::session::Received::Data {
            pid: urf_protocol::ax25::Pid::NoLayer3,
            data: message
        }]
    );
}

#[test]
fn a_switched_call_from_a_neighbor_with_long_data_packets_cuts_a_long_data_packet() {
    let (mut rose, l, r) = switched_and_accepted(&call_option(Workaround::LongDataPackets));
    cuts_a_long_data_packet(&mut rose, (&l, lci(7)), (&r, lci(1)));
}

#[test]
fn a_long_data_packet_marked_m_is_cut_into_pieces_all_marked_m() {
    let (mut rose, l, r) = switched_and_accepted(&call_option(Workaround::LongDataPackets));
    let message = counted(400);
    l.sends(&mut rose, &on(lci(7), data_of(0, true, message.clone())));
    let pieces = vec![
        on(lci(1), data_of(0, true, message.slice(..253))),
        on(lci(1), data_of(1, true, message.slice(253..))),
    ];
    assert_eq!(r.heard(), pieces);
}

const CALLER: &str = "2080123456";

fn switching_with_a_far_end(
    prefix: &str,
    digits: u32,
    workarounds: Workarounds,
) -> (super::Rose, Neighbor, Neighbor) {
    let (mut rose, l, r) = switching();
    rose.far_ends = far_end(prefix, digits, workarounds);
    (rose, l, r)
}

fn cuts_a_long_data_packet(
    rose: &mut super::Rose,
    (from, on_from): (&Neighbor, Lci),
    (to, on_to): (&Neighbor, Lci),
) {
    let message = counted(700);
    from.sends(rose, &on(on_from, data_of(0, false, message.clone())));
    assert_eq!(to.heard(), in_pieces_of_253_on(on_to, &message));
    assert_eq!(from.heard(), vec![]);
}

fn is_reset_for_a_long_data_packet(
    rose: &mut super::Rose,
    (from, on_from): (&Neighbor, Lci),
    (to, on_to): (&Neighbor, Lci),
) {
    from.sends(rose, &on(on_from, data_of(0, false, counted(700))));
    let reset = |cause| PacketBody::ResetRequest { cause, diagnostic: 39 };
    assert_eq!(from.heard(), vec![on(on_from, reset(ResetCause::LocalProcedure))]);
    assert_eq!(to.heard(), vec![on(on_to, reset(ResetCause::RemoteProcedure))]);
}

#[test]
fn a_switched_call_takes_a_long_data_packet_only_from_a_caller_with_long_data_packets() {
    let (mut rose, l, r) =
        switching_with_a_far_end("2080000000", 4, Workarounds::LONG_DATA_PACKETS);
    accepted_from_l_to_r(&mut rose, &l, &r);
    cuts_a_long_data_packet(&mut rose, (&l, lci(7)), (&r, lci(1)));
    is_reset_for_a_long_data_packet(&mut rose, (&r, lci(1)), (&l, lci(7)));
}

#[test]
fn a_switched_call_takes_a_long_data_packet_only_from_a_called_end_with_long_data_packets() {
    let (mut rose, l, r) = switching_with_a_far_end(THERE, 10, Workarounds::LONG_DATA_PACKETS);
    accepted_from_l_to_r(&mut rose, &l, &r);
    cuts_a_long_data_packet(&mut rose, (&r, lci(1)), (&l, lci(7)));
    is_reset_for_a_long_data_packet(&mut rose, (&l, lci(7)), (&r, lci(1)));
}

#[test]
fn a_switched_call_keeps_the_options_it_was_switched_with_when_the_far_ends_change() {
    let (mut rose, l, r) =
        switching_with_a_far_end("2080000000", 4, Workarounds::LONG_DATA_PACKETS);
    accepted_from_l_to_r(&mut rose, &l, &r);
    rose.far_ends = far_end(THERE, 10, Workarounds::LONG_DATA_PACKETS);
    cuts_a_long_data_packet(&mut rose, (&l, lci(7)), (&r, lci(1)));
    is_reset_for_a_long_data_packet(&mut rose, (&r, lci(1)), (&l, lci(7)));
}

#[test]
fn a_switched_call_sent_to_the_next_alternative_keeps_its_far_ends_options() {
    let (mut rose, l, r, m) = switching_three();
    rose.far_ends = far_end(THERE, 10, Workarounds::LONG_DATA_PACKETS);
    moved_from_r_to_m(&mut rose, &l, &r, &m);
    cuts_a_long_data_packet(&mut rose, (&m, lci(1)), (&l, lci(7)));
}

#[test]
fn a_switched_call_sent_to_the_next_alternative_leaves_the_first_neighbors_options_behind() {
    let (mut rose, l, r) = switching_through_n0r_with(call_option(Workaround::LongDataPackets));
    let m = Neighbor::linked(&mut rose, "N0M");
    rose.routes.add(address(THERE).prefix(10), m.via);
    moved_from_r_to_m(&mut rose, &l, &r, &m);
    is_reset_for_a_long_data_packet(&mut rose, (&m, lci(1)), (&l, lci(7)));
}

fn moved_from_r_to_m(rose: &mut super::Rose, l: &Neighbor, r: &Neighbor, m: &Neighbor) {
    let call = call_request(lci(7), CALLER, "N7LEM");
    l.sends(rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);
    r.sends(rose, &on(lci(1), clear_request(Cause::NotObtainable)));
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ClearConfirmation)]);
    assert_eq!(m.heard(), vec![switched(&call, lci(1))]);
    m.sends(rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::CallAccepted)]);
}

#[derive(Debug, PartialEq)]
struct AcceptedOverVhf {
    told: Vec<crate::session::Received>,
    paclen_in_force: Setting,
}

fn over_vhf() -> (super::Rose, Neighbor) {
    let (mut rose, r) = over_vhf_not_yet_reported();
    link_reports(&mut rose, &r, true, 256);
    (rose, r)
}

fn over_vhf_with_paclen(configured: usize) -> (super::Rose, Neighbor) {
    let (mut rose, r) = over_vhf();
    rose.params.paclen = NonZeroUsize::new(configured).unwrap();
    (rose, r)
}

fn over_vhf_not_yet_reported() -> (super::Rose, Neighbor) {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    rose.routes.add(address(THERE).prefix(10), r.via);
    (rose, r)
}

fn not_yet_reported_with_paclen(configured: usize) -> (super::Rose, Neighbor) {
    let (mut rose, r) = over_vhf_not_yet_reported();
    rose.params.paclen = NonZeroUsize::new(configured).unwrap();
    (rose, r)
}

fn link_reports(rose: &mut super::Rose, r: &Neighbor, segments: bool, n1: u16) {
    link_reports_paclen(rose, r, segments, (n1, n1));
}

fn carrying(segments: bool, n1: u16, paclen: u16) -> crate::session::Effective {
    crate::session::Effective {
        modulus: urf_protocol::ax25::Modulus::Mod8,
        window: 4,
        n1,
        paclen,
        compression: false,
        largest_packet: usize::from(n1),
        segments,
    }
}

fn link_reports_paclen(
    rose: &mut super::Rose,
    r: &Neighbor,
    segments: bool,
    (n1, paclen): (u16, u16),
) {
    let up = crate::session::Received::Connected(crate::session::Established::Ax25(carrying(
        segments, n1, paclen,
    )));
    r.link.room().unwrap().expect("room").send(up);
    let now = rose.now;
    assert!(rose.step(Picked::Nothing, now));
    let _ = r.heard();
}

fn accepted_over_vhf(rose: &mut super::Rose, r: &Neighbor, asked: u32) -> AcceptedOverVhf {
    let options = urf::packet::wire::Settings::new(vec![paclen(asked)]).unwrap();
    let call = Dial { options, ..dial(THERE, id("VK2DOT")) };
    let (mut reader, _writer) = dialed(rose, call);
    let _ = r.heard();
    r.sends(rose, &on(lci(1), PacketBody::CallAccepted));
    let told = told(&mut reader);
    let paclen_in_force = tune_call_on_channel_1(
        rose,
        r,
        crate::session::Ask::Get(urf::rose::wire::OptionName::Paclen),
    );
    AcceptedOverVhf { told, paclen_in_force }
}

fn tune_call_on_channel_1(
    rose: &mut super::Rose,
    r: &Neighbor,
    ask: crate::session::Ask<Setting>,
) -> Setting {
    let (tuning, mut replied) = crate::session::Tuning::new(ask);
    let request = crate::session::Request::Rose(tuning);
    let now = rose.now;
    rose.step(Picked::Session((r.via, lci(1)), Ok(request)), now);
    replied.try_recv().expect("answered").expect("a paclen")
}

fn connected_with_largest_packet(
    r: &Neighbor,
    largest_packet: u32,
) -> Vec<crate::session::Received> {
    let up =
        crate::session::Established::Rose { lci: lci(1), through: link_to(r.via), largest_packet };
    vec![requested(r.via), linked(r.via), crate::session::Received::Connected(up)]
}

#[test]
fn a_paclen_longer_than_the_link_carries_in_one_packet_is_brought_down_and_is_the_largest_packet() {
    let (mut rose, r) = over_vhf_with_paclen(32_639);
    let expected = AcceptedOverVhf {
        told: connected_with_largest_packet(&r, 32_636),
        paclen_in_force: paclen(32_636),
    };
    assert_eq!(accepted_over_vhf(&mut rose, &r, 32_639), expected);
}

#[test]
fn a_paclen_as_long_as_the_link_carries_in_one_packet_leaves_the_largest_packet_whole() {
    let (mut rose, r) = over_vhf_with_paclen(32_639);
    let expected = AcceptedOverVhf {
        told: connected_with_largest_packet(&r, 32_639),
        paclen_in_force: paclen(32_636),
    };
    assert_eq!(accepted_over_vhf(&mut rose, &r, 32_636), expected);
}

#[test]
fn a_paclen_shorter_than_the_link_carries_in_one_packet_is_in_force_as_asked() {
    let (mut rose, r) = over_vhf_with_paclen(32_639);
    let expected = AcceptedOverVhf {
        told: connected_with_largest_packet(&r, 32_639),
        paclen_in_force: paclen(1000),
    };
    assert_eq!(accepted_over_vhf(&mut rose, &r, 1000), expected);
}

#[test]
fn a_paclen_set_on_a_live_call_goes_no_higher_than_the_link_carries_in_one_packet() {
    let (mut rose, r) = over_vhf_with_paclen(32_639);
    accepted_over_vhf(&mut rose, &r, 1000);
    let raised = crate::session::Ask::Set(paclen(32_639));
    assert_eq!(tune_call_on_channel_1(&mut rose, &r, raised), paclen(32_636));
}

#[test]
fn a_paclen_longer_than_the_configured_one_is_held_to_it_and_leaves_the_largest_packet_whole() {
    let (mut rose, r) = over_vhf();
    let expected = AcceptedOverVhf {
        told: connected_with_largest_packet(&r, 32_639),
        paclen_in_force: paclen(253),
    };
    assert_eq!(accepted_over_vhf(&mut rose, &r, 1000), expected);
}

#[test]
fn a_client_that_shortened_its_paclen_can_lengthen_it_again_up_to_the_configured_one() {
    let (mut rose, r) = over_vhf();
    accepted_over_vhf(&mut rose, &r, 100);
    let longer = crate::session::Ask::Set(paclen(200));
    assert_eq!(tune_call_on_channel_1(&mut rose, &r, longer), paclen(200));
    let longest = crate::session::Ask::Set(paclen(1000));
    assert_eq!(tune_call_on_channel_1(&mut rose, &r, longest), paclen(253));
}

fn n0l() -> super::Via<crate::port::Num> {
    named("N0L")
}

fn named(call: &str) -> super::Via<crate::port::Num> {
    super::Via { id: id(call), port: crate::port::num(1) }
}

fn routes_through(
    neighbors: &[super::Via<crate::port::Num>],
) -> protocol::rose::route::Routes<super::Via<crate::port::Num>> {
    let mut routes = protocol::rose::route::Routes::default();
    for &neighbor in neighbors {
        routes.add("5050000000".parse::<Address>().expect("an address").prefix(4), neighbor);
    }
    routes
}

fn with_routes_through(
    neighbors: &[super::Via<crate::port::Num>],
) -> (super::Rose, crossbeam_channel::Receiver<crate::switch::Command>) {
    let (switch, mgmt_rx) = switch_on_port_1();
    (routing_through(neighbors, switch), mgmt_rx)
}

fn routing_through(
    neighbors: &[super::Via<crate::port::Num>],
    switch: crate::switch::Handle,
) -> super::Rose {
    let (setup, _, _) = setup_at(HERE);
    let setup = super::Setup { switch, routes: routes_through(neighbors), ..setup };
    let (_handle, rose) = super::build(setup, std::time::Instant::now());
    rose
}

fn new_link(
    mgmt_rx: &crossbeam_channel::Receiver<crate::switch::Command>,
) -> Option<crate::switch::Born> {
    mgmt_rx.try_iter().find_map(|command| match command {
        crate::switch::Command::NewLink(born) => Some(born),
        _ => None,
    })
}

fn link_placed(mgmt_rx: &crossbeam_channel::Receiver<crate::switch::Command>) -> Option<Neighbor> {
    let born = new_link(mgmt_rx)?;
    let crate::switch::Served::Layer3(crate::switch::Owner::Rose, link) = *born.served else {
        panic!("a link for ROSE");
    };
    Some(Neighbor { via: super::Via { id: born.key.remote, port: born.key.port }, link })
}

fn links_placed(mgmt_rx: &crossbeam_channel::Receiver<crate::switch::Command>) -> Vec<station::Id> {
    let mut placed: Vec<_> =
        std::iter::from_fn(|| link_placed(mgmt_rx)).map(|neighbor| neighbor.via.id).collect();
    placed.sort();
    placed
}

fn step_at(rose: &mut super::Rose, at: std::time::Instant) {
    assert!(rose.step(Picked::Nothing, at));
}

fn let_go(neighbor: &Neighbor) -> bool {
    neighbor.link.all_asked().contains(&crate::session::Request::Disconnect(None))
}

#[test]
fn a_rose_neighbors_link_is_placed_at_start_and_restarted_once_up() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let n0l = link_placed(&mgmt_rx).expect("a link placed without a call");
    assert_eq!(n0l.via, super::Via { id: id("N0L"), port: crate::port::num(1) });
    n0l.link.say(link_up());
    let now = rose.now;
    step_at(&mut rose, now);
    assert_eq!(n0l.heard(), vec![restart_request()]);
}

#[test]
fn a_rose_neighbors_link_is_placed_once_the_ports_are_started_and_not_before() {
    let (switch, mgmt_rx) = switch_waiting_on_port_1();
    let mut rose = routing_through(&[n0l()], switch);
    rose.begin();
    let start = rose.now;
    let routes = routes_through(&[n0l(), named("N0R")]);
    assert!(rose.step(Picked::Command(super::Command::Routes(routes)), start));
    let started = start + Duration::from_secs(3600);
    step_at(&mut rose, started);
    assert_eq!(links_placed(&mgmt_rx), []);

    rose.switch.start_ports();
    assert!(rose.step(Picked::Command(super::Command::PortsStarted), started));
    assert_eq!(links_placed(&mgmt_rx), [id("N0L"), id("N0R")]);
}

#[test]
fn a_link_is_placed_at_start_to_every_neighbor_of_every_route_once() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l(), named("N0R")]);
    rose.routes.add(address("3100000000").prefix(4), named("N0M"));
    rose.routes.add(address("3100000000").prefix(4), n0l());
    rose.begin();
    assert_eq!(links_placed(&mgmt_rx), [id("N0L"), id("N0M"), id("N0R")]);
}

#[test]
fn a_change_of_routes_places_a_link_to_each_neighbor_named_first_by_any_of_them() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    assert_eq!(links_placed(&mgmt_rx), [id("N0L")]);
    let mut routes = routes_through(&[n0l(), named("N0R")]);
    routes.add(address("3100000000").prefix(4), named("N0M"));
    let now = rose.now;
    assert!(rose.step(Picked::Command(super::Command::Routes(routes)), now));
    assert_eq!(links_placed(&mgmt_rx), [id("N0M"), id("N0R")]);
}

#[test]
fn a_rose_neighbors_link_is_kept_however_quiet_it_is() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let n0l = link_placed(&mgmt_rx).expect("a link placed");
    n0l.link.say(link_up());
    let start = rose.now;
    step_at(&mut rose, start);
    n0l.sends(&mut rose, &restart_confirmation());
    step_at(&mut rose, start + crate::neighbor::QUIET);
    step_at(&mut rose, start + crate::neighbor::QUIET * 12);
    assert!(!let_go(&n0l));
    assert_eq!(link_placed(&mgmt_rx).map(|again| again.via), None);
}

#[test]
fn a_rose_neighbors_link_lost_is_placed_again_once_the_out_of_order_period_passes() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let first = link_placed(&mgmt_rx).expect("a link placed");
    first.link.say(link_up());
    let start = rose.now;
    step_at(&mut rose, start);
    first.link.send_closed(crate::session::Closed::LinkFailure);
    let lost = start + Duration::from_secs(1);
    step_at(&mut rose, lost);
    step_at(&mut rose, lost + crate::config::OUT_OF_ORDER - Duration::from_millis(1));
    assert_eq!(link_placed(&mgmt_rx).map(|again| again.via), None);
    step_at(&mut rose, lost + crate::config::OUT_OF_ORDER);
    assert_eq!(link_placed(&mgmt_rx).map(|again| again.via), Some(n0l()));
}

#[test]
fn a_rose_neighbor_that_never_answers_is_called_once_each_out_of_order_period() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let unanswered = link_placed(&mgmt_rx).expect("a link placed");
    unanswered.link.send_closed(crate::session::Closed::Timeout);
    let start = rose.now;
    step_at(&mut rose, start);
    assert!(rose.is_out_of_order(n0l()));
    step_at(&mut rose, start + crate::config::OUT_OF_ORDER - Duration::from_millis(1));
    assert_eq!(link_placed(&mgmt_rx).map(|again| again.via), None);
    step_at(&mut rose, start + crate::config::OUT_OF_ORDER);
    assert_eq!(link_placed(&mgmt_rx).map(|again| again.via), Some(n0l()));
}

fn call_tries_of_link_placed(
    mgmt_rx: &crossbeam_channel::Receiver<crate::switch::Command>,
) -> Option<u8> {
    let born = new_link(mgmt_rx).expect("a NewLink");
    born.link_params.call_tries.map(std::num::NonZeroU8::get)
}

#[test]
fn a_rose_neighbor_is_first_called_with_every_try_the_port_allows() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    assert_eq!(call_tries_of_link_placed(&mgmt_rx), None);
}

#[test]
fn a_rose_neighbor_called_again_after_the_out_of_order_period_is_sent_two_setup_frames() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let unanswered = link_placed(&mgmt_rx).expect("a link placed");
    unanswered.link.send_closed(crate::session::Closed::Timeout);
    let start = rose.now;
    step_at(&mut rose, start);
    step_at(&mut rose, start + crate::config::OUT_OF_ORDER);
    assert_eq!(call_tries_of_link_placed(&mgmt_rx), Some(2));
}

#[test]
fn a_neighbor_a_route_first_names_while_rose_runs_has_its_link_placed_and_kept() {
    let (mut rose, mgmt_rx) = with_routes_through(&[]);
    rose.begin();
    assert_eq!(link_placed(&mgmt_rx).map(|placed| placed.via), None);
    let start = rose.now;
    let named = routes_through(&[n0l()]);
    assert!(rose.step(Picked::Command(super::Command::Routes(named)), start));
    let n0l = link_placed(&mgmt_rx).expect("a link placed");
    n0l.link.say(link_up());
    step_at(&mut rose, start);
    n0l.sends(&mut rose, &restart_confirmation());
    step_at(&mut rose, start + crate::neighbor::QUIET);
    assert!(!let_go(&n0l));

    let withdrawn = routes_through(&[]);
    let later = start + crate::neighbor::QUIET;
    assert!(rose.step(Picked::Command(super::Command::Routes(withdrawn)), later));
    step_at(&mut rose, later + crate::neighbor::QUIET - Duration::from_secs(1));
    assert!(!let_go(&n0l));
    step_at(&mut rose, later + crate::neighbor::QUIET);
    assert!(let_go(&n0l));
}

#[test]
fn a_long_quiet_link_is_kept_for_the_quiet_time_after_the_last_route_over_it_goes() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let n0l = link_placed(&mgmt_rx).expect("a link placed");
    n0l.link.say(link_up());
    let start = rose.now;
    step_at(&mut rose, start);
    n0l.sends(&mut rose, &restart_confirmation());
    step_at(&mut rose, start);
    let later = start + crate::neighbor::QUIET * 12;
    step_at(&mut rose, later);

    let withdrawn = routes_through(&[]);
    assert!(rose.step(Picked::Command(super::Command::Routes(withdrawn)), later));
    step_at(&mut rose, later + crate::neighbor::QUIET - Duration::from_secs(1));
    assert!(!let_go(&n0l));
    step_at(&mut rose, later + crate::neighbor::QUIET);
    assert!(let_go(&n0l));
}

#[test]
fn a_neighbor_no_route_names_any_longer_is_not_placed_again_when_its_link_is_lost() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let first = link_placed(&mgmt_rx).expect("a link placed");
    first.link.say(link_up());
    let start = rose.now;
    step_at(&mut rose, start);
    assert!(rose.step(Picked::Command(super::Command::Routes(routes_through(&[]))), start));
    first.link.send_closed(crate::session::Closed::LinkFailure);
    let lost = start + Duration::from_secs(1);
    step_at(&mut rose, lost);
    step_at(&mut rose, lost + crate::config::OUT_OF_ORDER * 3);
    assert_eq!(link_placed(&mgmt_rx).map(|again| again.via), None);
}

#[test]
fn a_lost_link_waiting_to_be_placed_again_is_not_once_no_route_names_its_neighbor() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let unanswered = link_placed(&mgmt_rx).expect("a link placed");
    unanswered.link.send_closed(crate::session::Closed::Timeout);
    let lost = rose.now;
    step_at(&mut rose, lost);
    assert!(rose.is_out_of_order(n0l()));
    assert!(rose.step(Picked::Command(super::Command::Routes(routes_through(&[]))), lost));
    step_at(&mut rose, lost + crate::config::OUT_OF_ORDER);
    assert_eq!(link_placed(&mgmt_rx).map(|again| again.via), None);
}

fn data_of_length(len: usize) -> Packet {
    let zero = urf_protocol::seq::Seq::zero(urf_protocol::seq::Mod8);
    let data = bytes::Bytes::from(vec![0x55; len]);
    on(lci(1), PacketBody::Data { ns: zero, nr: zero, q: false, more: false, data })
}

fn switching_through_n0r_with(options: NeighborOptions) -> (super::Rose, Neighbor, Neighbor) {
    let (switch, _mgmt_rx) = switch_on_port_1();
    let n0r = crate::port::Neighbor {
        via: urf::ax25::wire::Path::DIRECT,
        mode: None,
        max_calls: None,
        options,
    };
    let mac = switch.mac(crate::port::num(1)).expect("port 1");
    mac.neighbors_are(std::collections::BTreeMap::from([(id("N0R"), n0r)]));
    let (setup, _, _) = setup_at(HERE);
    let (_handle, mut rose) = super::build(super::Setup { switch, ..setup }, Instant::now());
    let l = Neighbor::linked(&mut rose, "N0L");
    let r = Neighbor::linked(&mut rose, "N0R");
    rose.routes.add(address(THERE).prefix(10), r.via);
    rose.routes.add(address(THERE).prefix(10), l.via);
    (rose, l, r)
}

#[test]
fn a_call_is_reset_for_a_data_packet_longer_than_its_paclen_and_the_packet_is_not_delivered() {
    use crate::session::{Received, Reset};
    let (mut rose, _l, r) = switching_through_n0r_with(NeighborOptions::default());
    let (mut reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = told(&mut reader);
    let _ = r.heard();
    r.sends(&mut rose, &data_of_length(254));
    let sent: Vec<_> = r.heard().iter().map(Packet::encode).collect();
    assert_eq!(sent, [[0x10, 0x01, 0x1B, 0x05, 0x27]]);
    let reset = Reset::Rose { cause: ResetCause::RemoteProcedure, diagnostic: 39 };
    assert_eq!(told(&mut reader), vec![Received::Reset(reset)]);
}

#[test]
fn a_call_whose_client_asks_for_a_paclen_of_64_takes_a_data_packet_as_long_as_the_nodes_own() {
    let (mut rose, _l, r) = switching_through_n0r_with(NeighborOptions::default());
    let options = urf::packet::wire::Settings::new(vec![paclen(64)]).unwrap();
    let call = Dial { options, ..dial(THERE, id("VK2DOT")) };
    let (mut reader, _writer) = dialed(&mut rose, call);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = told(&mut reader);
    let _ = r.heard();
    r.sends(&mut rose, &data_of_length(253));
    assert_eq!(told(&mut reader), vec![data_received(bytes::Bytes::from(vec![0x55; 253]))]);
}

#[test]
fn a_call_through_a_neighbor_with_long_data_packets_delivers_a_data_packet_of_any_length() {
    let (mut rose, _l, r) = switching_through_n0r_with(call_option(Workaround::LongDataPackets));
    let (mut reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = told(&mut reader);
    let _ = r.heard();
    r.sends(&mut rose, &data_of_length(703));
    assert_eq!(told(&mut reader), vec![data_received(bytes::Bytes::from(vec![0x55; 703]))]);
}

#[test]
fn a_call_through_a_neighbor_with_other_options_is_reset_for_a_longer_data_packet() {
    let others = NeighborOptions {
        link: ax25::wire::Workaround::iter().collect(),
        call: BTreeSet::from([
            Workaround::MessagePerPacket,
            Workaround::NoInterrupts,
            Workaround::ResendAfterReset,
            Workaround::ConfirmsCollisions,
        ]),
        no_diagnostics: true,
        dce_when_restarts_cross: true,
        calls_survive_link_reset: true,
    };
    let (mut rose, _l, r) = switching_through_n0r_with(others);
    let (mut reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = told(&mut reader);
    let _ = r.heard();
    r.sends(&mut rose, &data_of_length(254));
    let (cause, diagnostic) = (ResetCause::LocalProcedure, 39);
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ResetRequest { cause, diagnostic })]);
}

fn data_packets_heard(neighbor: &Neighbor) -> Vec<(usize, bool)> {
    neighbor
        .heard()
        .into_iter()
        .filter_map(|packet| match packet.body {
            PacketBody::Data { more, data, .. } => Some((data.len(), more)),
            _ => None,
        })
        .collect()
}

fn segmenting_with_message_per_packet() -> NeighborOptions {
    NeighborOptions {
        link: BTreeSet::from([ax25::wire::Workaround::SegmentUnnegotiated]),
        call: BTreeSet::from([Workaround::MessagePerPacket]),
        ..NeighborOptions::default()
    }
}

fn long_data_packets_and_message_per_packet() -> NeighborOptions {
    NeighborOptions {
        call: BTreeSet::from([Workaround::LongDataPackets, Workaround::MessagePerPacket]),
        ..NeighborOptions::default()
    }
}

#[test]
fn a_switched_call_with_message_per_packet_cuts_what_a_link_that_does_not_segment_cannot_carry() {
    let (mut rose, l, r) = switched_and_accepted(&long_data_packets_and_message_per_packet());
    cuts_a_long_data_packet(&mut rose, (&l, lci(7)), (&r, lci(1)));
}

#[test]
fn a_switched_call_with_message_per_packet_sends_what_a_link_that_segments_carries_as_one_packet() {
    let options = NeighborOptions {
        link: BTreeSet::from([ax25::wire::Workaround::SegmentUnnegotiated]),
        ..long_data_packets_and_message_per_packet()
    };
    let (mut rose, l, r) = switched_and_accepted(&options);
    let message = counted(700);
    l.sends(&mut rose, &on(lci(7), data_of(0, false, message.clone())));
    assert_eq!(r.heard(), vec![on(lci(1), data_of(0, false, message))]);
}

#[test]
fn a_call_with_message_per_packet_cuts_a_message_its_link_no_longer_carries_in_one_packet() {
    let (mut rose, r, _reader) =
        call_accepted_through_n0r_with(segmenting_with_message_per_packet());
    stops_segmenting(&r);
    let message = counted(700);
    writes(&mut rose, &r, message.clone());
    assert_eq!(r.heard(), in_pieces_of_253(&message));
}

#[test]
fn what_waits_for_the_window_is_cut_for_what_the_link_carries_when_it_goes() {
    let (mut rose, r, _reader) =
        call_accepted_through_n0r_with(segmenting_with_message_per_packet());
    for _ in 0..7 {
        writes(&mut rose, &r, counted(1));
    }
    let message = counted(400);
    writes(&mut rose, &r, message.clone());
    let _ = r.heard();
    stops_segmenting(&r);
    let nr = urf_protocol::seq::Seq::new(7, urf_protocol::seq::Mod8).expect("a number");
    r.sends(&mut rose, &on(lci(1), PacketBody::Rr { nr }));
    let pieces = vec![
        on(lci(1), data_of(7, true, message.slice(..253))),
        on(lci(1), data_of(0, false, message.slice(253..))),
    ];
    assert_eq!(r.heard(), pieces);
}

#[test]
fn what_a_client_wrote_before_it_shortened_paclen_goes_at_the_old_paclen_and_the_rest_at_the_new() {
    let (mut rose, r, _reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    for _ in 0..7 {
        writes(&mut rose, &r, counted(1));
    }
    let _ = r.heard();
    let (before, after) = (counted(400), counted(150));
    writes(&mut rose, &r, before.clone());
    let shortened = crate::session::Ask::Set(paclen(100));
    assert_eq!(tune_call_on_channel_1(&mut rose, &r, shortened), paclen(100));
    writes(&mut rose, &r, after.clone());
    let nr = urf_protocol::seq::Seq::new(7, urf_protocol::seq::Mod8).expect("a number");
    r.sends(&mut rose, &on(lci(1), PacketBody::Rr { nr }));
    let pieces = vec![
        on(lci(1), data_of(7, true, before.slice(..253))),
        on(lci(1), data_of(0, false, before.slice(253..))),
        on(lci(1), data_of(1, true, after.slice(..100))),
        on(lci(1), data_of(2, false, after.slice(100..))),
    ];
    assert_eq!(r.heard(), pieces);
}

#[test]
fn a_call_through_a_neighbor_with_message_per_packet_sends_each_message_as_one_data_packet() {
    let (mut rose, _l, r) = switching_through_n0r_with(segmenting_with_message_per_packet());
    let (mut reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let up = crate::session::Received::Connected(crate::session::Established::Rose {
        lci: lci(1),
        through: link_to(r.via),
        largest_packet: 32_636,
    });
    assert_eq!(told(&mut reader).last(), Some(&up));
    let _ = r.heard();
    writes(&mut rose, &r, bytes::Bytes::from(vec![b'w'; 600]));
    assert_eq!(data_packets_heard(&r), vec![(600, false)]);
}

fn switching_between_with(options: &NeighborOptions) -> (super::Rose, Neighbor, Neighbor) {
    let (switch, _mgmt_rx) = switch_on_port_1();
    let neighbor = || crate::port::Neighbor {
        via: urf::ax25::wire::Path::DIRECT,
        mode: None,
        max_calls: None,
        options: options.clone(),
    };
    let mac = switch.mac(crate::port::num(1)).expect("port 1");
    mac.neighbors_are(std::collections::BTreeMap::from([
        (id("N0L"), neighbor()),
        (id("N0R"), neighbor()),
    ]));
    let (setup, _, _) = setup_at(HERE);
    let (_handle, mut rose) = super::build(super::Setup { switch, ..setup }, Instant::now());
    let l = Neighbor::linked(&mut rose, "N0L");
    let r = Neighbor::linked(&mut rose, "N0R");
    rose.routes.add(address(THERE).prefix(10), r.via);
    (rose, l, r)
}

fn interrupt_data(octets: &'static [u8]) -> urf::rose::codec::packet::InterruptData {
    urf::rose::codec::packet::InterruptData::new(bytes::Bytes::from_static(octets))
        .expect("one to thirty-two octets")
}

fn interrupts(
    rose: &mut super::Rose,
    r: &Neighbor,
    octets: &'static [u8],
) -> Result<(), urf::rose::wire::InterruptRefused> {
    let (interrupting, mut answer) = crate::session::Interrupting::new(interrupt_data(octets));
    let request = crate::session::Request::Interrupt(interrupting);
    let now = rose.now;
    assert!(rose.step(Picked::Session((r.via, lci(1)), Ok(request)), now));
    answer.try_recv().expect("answered at once")
}

fn call_accepted_through_n0r_with(
    options: NeighborOptions,
) -> (super::Rose, Neighbor, crate::session::Reader) {
    let (mut rose, _l, r) = switching_through_n0r_with(options);
    let (mut reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = told(&mut reader);
    let _ = r.heard();
    (rose, r, reader)
}

#[test]
fn a_sessions_interrupt_goes_to_the_neighbor_as_an_interrupt_packet() {
    let (mut rose, r, _reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    assert_eq!(interrupts(&mut rose, &r, b"\x41\x42"), Ok(()));
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x23, 0x41, 0x42]]);
}

#[test]
fn a_sessions_interrupt_on_a_call_through_a_neighbor_with_nointerrupts_is_refused_and_not_sent() {
    let (mut rose, r, _reader) =
        call_accepted_through_n0r_with(call_option(Workaround::NoInterrupts));
    let refused = Err(urf::rose::wire::InterruptRefused::NoInterrupts);
    assert_eq!(interrupts(&mut rose, &r, b"\x41"), refused);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_sessions_interrupt_before_its_call_is_accepted_is_refused_and_not_sent() {
    let (mut rose, _l, r) = switching_through_n0r_with(NeighborOptions::default());
    let (_reader, _writer) = place_call(&mut rose);
    let _ = r.heard();
    let refused = Err(urf::rose::wire::InterruptRefused::NotReady);
    assert_eq!(interrupts(&mut rose, &r, b"\x41"), refused);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
}

fn asks_for_a_reset(
    rose: &mut super::Rose,
    r: &Neighbor,
    diagnostic: u8,
) -> Result<(), urf::packet::wire::ResetRefused> {
    let (resetting, mut answer) =
        crate::session::Resetting::new(ResetCause::DteOriginated, diagnostic);
    let request = crate::session::Request::Reset(resetting);
    let now = rose.now;
    assert!(rose.step(Picked::Session((r.via, lci(1)), Ok(request)), now));
    answer.try_recv().expect("answered at once")
}

fn reset_request(diagnostic: u8) -> PacketBody {
    PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic }
}

#[test]
fn a_session_that_asks_for_a_reset_is_answered_and_is_told_of_none_when_it_is_confirmed() {
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    assert_eq!(asks_for_a_reset(&mut rose, &r, 9), Ok(()));
    assert_eq!(r.heard(), vec![on(lci(1), reset_request(9))]);
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    assert_eq!(told(&mut reader), vec![]);
}

#[test]
fn a_reset_a_session_asks_for_that_crosses_the_far_ends_is_one_reset_and_the_session_hears_of_none()
{
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    assert_eq!(asks_for_a_reset(&mut rose, &r, 9), Ok(()));
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), reset_request(5)));
    assert_eq!(r.heard(), vec![]);
    assert_eq!(told(&mut reader), vec![]);
    assert_eq!(asks_for_a_reset(&mut rose, &r, 7), Ok(()));
    assert_eq!(r.heard(), vec![on(lci(1), reset_request(7))]);
}

#[test]
fn a_reset_asked_for_while_another_is_under_way_is_part_of_it() {
    let (mut rose, r, _reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    assert_eq!(asks_for_a_reset(&mut rose, &r, 9), Ok(()));
    let _ = r.heard();
    assert_eq!(asks_for_a_reset(&mut rose, &r, 7), Ok(()));
    assert_eq!(r.heard(), vec![]);
}

#[test]
fn a_reset_asked_for_on_a_call_being_cleared_is_refused_and_not_sent() {
    let (mut rose, r, _reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    let now = rose.now;
    let goodbye = crate::session::Request::Disconnect(None);
    assert!(rose.step(Picked::Session((r.via, lci(1)), Ok(goodbye)), now));
    let _ = r.heard();
    let refused = Err(urf::packet::wire::ResetRefused::NotReady);
    assert_eq!(asks_for_a_reset(&mut rose, &r, 9), refused);
    assert_eq!(r.heard(), vec![]);
}

fn an_interrupt_arriving_is_confirmed_and_told_to_the_session(options: NeighborOptions) {
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(options);
    r.sends(&mut rose, &Packet::parse(&[0x10, 0x01, 0x23, 0x07]).unwrap());
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x27]]);
    assert_eq!(
        told(&mut reader),
        vec![crate::session::Received::Interrupt(interrupt_data(b"\x07"))]
    );
}

#[test]
fn an_interrupt_for_a_call_is_confirmed_and_told_to_its_session() {
    an_interrupt_arriving_is_confirmed_and_told_to_the_session(NeighborOptions::default());
}

#[test]
fn an_interrupt_for_a_call_through_a_neighbor_with_nointerrupts_is_confirmed_and_told_to_its_session()
 {
    an_interrupt_arriving_is_confirmed_and_told_to_the_session(call_option(
        Workaround::NoInterrupts,
    ));
}

const PIECES: [&[u8]; 9] = [b"0", b"1", b"2", b"3", b"4", b"5", b"6", b"7", b"8"];

fn pieces_read(pieces: &[&'static [u8]]) -> Vec<crate::session::Received> {
    let pid = urf_protocol::ax25::Pid::NoLayer3;
    pieces
        .iter()
        .map(|piece| crate::session::Received::Data { pid, data: bytes::Bytes::from_static(piece) })
        .collect()
}

fn session_given(pieces: usize) -> (super::Rose, Neighbor, crate::session::Reader) {
    let (mut rose, r, reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    for (n, piece) in PIECES[..pieces].iter().enumerate() {
        r.sends(&mut rose, &on(lci(1), data((n % 8) as u8, 0, piece)));
    }
    let _ = r.heard();
    (rose, r, reader)
}

#[test]
fn an_interrupt_for_a_session_that_is_not_reading_is_confirmed_once_the_session_takes_it() {
    let (mut rose, r, mut reader) = session_given(8);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x23, 0x07]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x05]]);
    let now = rose.now;
    step_at(&mut rose, now);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());

    assert_eq!(told(&mut reader), pieces_read(&PIECES[..8]));
    step_at(&mut rose, now);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x01], vec![0x10, 0x01, 0x27]]);
    assert_eq!(
        told(&mut reader),
        vec![crate::session::Received::Interrupt(interrupt_data(b"\x07"))]
    );
}

#[test]
fn a_second_interrupt_for_a_session_that_is_not_reading_resets_the_call_and_discards_the_first() {
    let (mut rose, r, mut reader) = session_given(8);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x23, 0x07]);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x23, 0x08]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x05], vec![0x10, 0x01, 0x1B, 0x05, 0x2C]]);

    assert_eq!(told(&mut reader), pieces_read(&PIECES[..8]));
    let now = rose.now;
    step_at(&mut rose, now);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
    assert_eq!(told(&mut reader), vec![reset_told(44, ResetCause::RemoteProcedure)]);
}

#[test]
fn a_reset_discards_an_interrupt_not_yet_confirmed_and_keeps_the_data_acknowledged_before_it() {
    let (mut rose, r, mut reader) = session_given(9);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x23, 0x07]);
    let reset = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    r.sends(&mut rose, &on(lci(1), reset));
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1F], vec![0x10, 0x01, 0x05]]);

    assert_eq!(told(&mut reader), pieces_read(&PIECES[..8]));
    let now = rose.now;
    step_at(&mut rose, now);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x01]]);
    let mut kept = pieces_read(&PIECES[8..]);
    kept.push(reset_told(0, ResetCause::DteOriginated));
    assert_eq!(told(&mut reader), kept);
}

#[test]
fn an_interrupt_for_a_session_that_has_gone_is_confirmed() {
    let (mut rose, r, reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    writes(&mut rose, &r, bytes::Bytes::from_static(b"one"));
    drop(reader);
    let _ = r.heard();
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x23, 0x07]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x27]]);
}

#[test]
fn a_switched_call_passes_on_interrupts_and_their_confirmations_whatever_the_options() {
    let (mut rose, l, r) = switching_between_with(&call_option(Workaround::NoInterrupts));
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = l.heard();

    l.sends(&mut rose, &Packet::parse(&[0x10, 0x07, 0x23, 0x99]).unwrap());
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x23, 0x99]]);
    r.sends(&mut rose, &Packet::parse(&[0x10, 0x01, 0x27]).unwrap());
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x27]]);

    r.sends(&mut rose, &Packet::parse(&[0x10, 0x01, 0x23, 0x01, 0x02]).unwrap());
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x23, 0x01, 0x02]]);
    l.sends(&mut rose, &Packet::parse(&[0x10, 0x07, 0x27]).unwrap());
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x27]]);
}

fn reset_told(diagnostic: u8, cause: ResetCause) -> crate::session::Received {
    crate::session::Received::Reset(crate::session::Reset::Rose { cause, diagnostic })
}

#[test]
fn a_packet_of_an_unidentifiable_type_on_a_call_up_resets_it_with_diagnostic_33() {
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x07]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x05, 0x21]]);
    assert_eq!(told(&mut reader), vec![reset_told(33, ResetCause::RemoteProcedure)]);
}

#[test]
fn a_packet_with_no_type_on_a_call_up_resets_it_with_diagnostic_38() {
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    r.sends_octets(&mut rose, &[0x10, 0x01]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x05, 0x26]]);
    assert_eq!(told(&mut reader), vec![reset_told(38, ResetCause::RemoteProcedure)]);
}

#[test]
fn a_data_packet_with_the_d_bit_on_a_call_up_resets_it_as_incompatible_with_diagnostic_40() {
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    r.sends_octets(&mut rose, &[0x50, 0x01, 0x00, 0x41]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x11, 0x28]]);
    assert_eq!(told(&mut reader), vec![reset_told(40, ResetCause::IncompatibleDestination)]);
}

#[test]
fn an_interrupt_with_no_user_data_on_a_call_up_resets_it_with_diagnostic_38() {
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x23]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x05, 0x26]]);
    assert_eq!(told(&mut reader), vec![reset_told(38, ResetCause::RemoteProcedure)]);
}

#[test]
fn an_interrupt_of_33_octets_on_a_call_up_resets_it_with_diagnostic_39() {
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    let interrupt = [vec![0x10, 0x01, 0x23], vec![0x41; 33]].concat();
    r.sends_octets(&mut rose, &interrupt);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x05, 0x27]]);
    assert_eq!(told(&mut reader), vec![reset_told(39, ResetCause::RemoteProcedure)]);
}

#[test]
fn an_interrupt_with_no_user_data_on_a_free_channel_is_cleared_as_any_interrupt_is_there() {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[0x10, 0x09, 0x23]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x09, 0x13, 0x13, 0x14]]);
}

#[test]
fn a_packet_of_an_unidentifiable_type_on_a_free_channel_is_cleared_with_diagnostic_33() {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[0x10, 0x09, 0x07]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x09, 0x13, 0x13, 0x21]]);
    r.sends_octets(&mut rose, &[0x10, 0x09, 0x07]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new(), "the channel is held for our clear");
}

#[test]
fn a_restart_packet_on_a_free_channel_other_than_0_is_cleared_with_diagnostic_41() {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[0x10, 0x09, 0xFF]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x09, 0x13, 0x13, 0x29]]);
}

#[test]
fn a_packet_with_no_type_on_a_free_channel_is_cleared_with_diagnostic_38() {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[0x10, 0x09]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x09, 0x13, 0x13, 0x26]]);
}

#[test]
fn a_data_packet_with_the_d_bit_on_a_free_channel_is_cleared_as_data_is_there() {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[0x50, 0x09, 0x00, 0x41]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x09, 0x13, 0x13, 0x14]]);
}

#[test]
fn a_packet_of_an_unidentifiable_type_on_channel_zero_is_answered_with_a_diagnostic_packet() {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[0x10, 0x00, 0x07]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x00, 0xF1, 0x21, 0x10, 0x00, 0x07]]);
}

#[test]
fn a_packet_for_a_call_on_channel_zero_is_answered_with_diagnostic_36() {
    let interrupt_with_no_user_data = [0x10, 0x00, 0x23];
    let data_with_the_d_bit = [0x50, 0x00, 0x00];
    let clear_confirmation = [0x10, 0x00, 0x17];
    for octets in [interrupt_with_no_user_data, data_with_the_d_bit, clear_confirmation] {
        let (mut rose, _l, r) = switching();
        r.sends_octets(&mut rose, &octets);
        let diagnostic = [&[0x10, 0x00, 0xF1, 0x24], &octets[..]].concat();
        assert_eq!(r.heard_octets(), vec![diagnostic]);
    }
}

#[test]
fn a_call_request_on_channel_zero_is_answered_with_diagnostic_36_and_not_taken() {
    let (mut rose, l, r) = switching();
    l.sends(&mut rose, &call_request(Lci::ZERO, "2080123456", "N7LEM"));
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x00, 0xF1, 0x24, 0x10, 0x00, 0x0B]]);
    assert_eq!(r.heard(), vec![]);
}

#[test]
fn a_packet_too_short_for_a_channel_is_answered_with_a_diagnostic_packet() {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[0x10]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x00, 0xF1, 0x26, 0x10]]);
    r.sends_octets(&mut rose, &[0x10, 0x00]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x00, 0xF1, 0x26, 0x10, 0x00]]);
}

#[test]
fn a_packet_with_an_invalid_general_format_identifier_is_answered_with_a_diagnostic_packet() {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[0x30, 0x01, 0x0B, 0xAA]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x00, 0xF1, 0x28, 0x30, 0x01, 0x0B]]);
    r.sends_octets(&mut rose, &[0x20, 0x05, 0x00]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x00, 0xF1, 0x28, 0x20, 0x05, 0x00]]);
}

#[test]
fn a_neighbor_with_nodiagnostics_is_sent_none() {
    let (mut rose, _l, r) = switching_between_with(&no_diagnostics());
    let too_short_for_a_channel: &[u8] = &[0x10];
    let invalid_general_format_identifier: &[u8] = &[0x30, 0x01, 0x0B];
    let clear_confirmation_on_channel_zero: &[u8] = &[0x10, 0x00, 0x17];
    for octets in [
        too_short_for_a_channel,
        invalid_general_format_identifier,
        clear_confirmation_on_channel_zero,
    ] {
        r.sends_octets(&mut rose, octets);
        assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
    }
}

#[test]
fn a_neighbor_with_nodiagnostics_is_sent_a_clear_for_a_packet_that_does_not_fit_a_free_channel() {
    let (mut rose, _l, r) = switching_between_with(&no_diagnostics());
    r.sends_octets(&mut rose, &[0x10, 0x09, 0x07]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x09, 0x13, 0x13, 0x21]]);
}

#[test]
fn a_diagnostic_packet_that_arrives_gets_no_answer() {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[0x10, 0x00, 0xF1, 0x26, 0x10]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
}

fn answered_through_vk2dot_with(options: NeighborOptions) -> (Neighbored, crate::session::Session) {
    answered(Neighbored::call_held_through_vk2dot_with(options))
}

fn answered(
    (neighbored, held): (Neighbored, crate::served::Held<Setting>),
) -> (Neighbored, crate::session::Session) {
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let session =
        runtime.block_on(held.accept(urf::packet::wire::Settings::default())).expect("accepted");
    assert_eq!(neighbored.vk2dot.next_heard(), on(lci(1), PacketBody::CallAccepted));
    (neighbored, session)
}

#[test]
fn a_call_held_and_answered_through_a_neighbor_with_long_data_packets_takes_a_long_data_packet() {
    takes_a_long_data_packet(answered_through_vk2dot_with(call_option(
        Workaround::LongDataPackets,
    )));
}

fn takes_a_long_data_packet((neighbored, session): (Neighbored, crate::session::Session)) {
    let (mut reader, _writer) = session.split();
    let zero = urf_protocol::seq::Seq::zero(urf_protocol::seq::Mod8);
    let data = bytes::Bytes::from(vec![0x55; 703]);
    neighbored.vk2dot_sends(PacketBody::Data { ns: zero, nr: zero, q: false, more: false, data });
    let delivered = testkit::polled(HEARD_WITHIN, || {
        let received = reader.try_recv().ok().flatten();
        received.filter(|received| !matches!(received, crate::session::Received::Connected(_)))
    });
    assert_eq!(delivered, Some(data_received(bytes::Bytes::from(vec![0x55; 703]))));
    neighbored.stop();
}

#[test]
fn a_call_answered_from_a_far_end_with_long_data_packets_takes_a_long_data_packet() {
    takes_a_long_data_packet(answered(Neighbored::call_held_from_a_far_end_with(
        Workarounds::LONG_DATA_PACKETS,
    )));
}

#[test]
fn a_call_placed_to_a_far_end_with_message_per_packet_sends_each_message_as_one_data_packet() {
    let (mut rose, _l, r) = switching();
    rose.far_ends = far_end(THERE, 10, Workarounds::MESSAGE_PER_PACKET);
    accepted_call_with(&mut rose, &r, vec![]);
    let message = counted(600);
    writes(&mut rose, &r, message.clone());
    assert_eq!(r.heard(), vec![on(lci(1), data_of(0, false, message))]);
}

#[test]
fn a_call_has_the_options_of_its_neighbor_and_of_its_far_end() {
    let neighbor = NeighborOptions {
        link: BTreeSet::from([ax25::wire::Workaround::SegmentUnnegotiated]),
        call: BTreeSet::from([Workaround::LongDataPackets]),
        ..NeighborOptions::default()
    };
    let (mut rose, _l, r) = switching_through_n0r_with(neighbor);
    rose.far_ends = far_end(THERE, 10, Workarounds::MESSAGE_PER_PACKET);
    let (mut reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = (r.heard(), told(&mut reader));
    let message = counted(600);
    writes(&mut rose, &r, message.clone());
    assert_eq!(r.heard(), vec![on(lci(1), data_of(0, false, message))]);
    r.sends(&mut rose, &data_of_length(703));
    assert_eq!(told(&mut reader), vec![data_received(bytes::Bytes::from(vec![0x55; 703]))]);
}

#[test]
fn a_placed_call_sent_to_the_next_alternative_keeps_the_options_of_its_far_end() {
    let (mut rose, _l, r, m) = switching_three();
    rose.far_ends = far_end(THERE, 10, Workarounds::MESSAGE_PER_PACKET);
    let _session = place_call(&mut rose);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NotObtainable)));
    m.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = m.heard();
    let message = counted(600);
    writes(&mut rose, &m, message.clone());
    assert_eq!(m.heard(), vec![on(lci(1), data_of(0, false, message))]);
}

#[test]
fn data_written_before_a_call_goes_to_its_next_alternative_is_cut_for_the_neighbor_it_goes_to() {
    let options = call_option(Workaround::MessagePerPacket);
    let (mut rose, l, r) = switching_through_n0r_with(options);
    let _session = place_call(&mut rose);
    let _ = r.heard();
    writes(&mut rose, &r, counted(300));
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NotObtainable)));
    let _ = l.heard();
    l.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let message = counted(300);
    assert_eq!(
        l.heard(),
        vec![
            on(lci(1), data_of(0, true, message.slice(..253))),
            on(lci(1), data_of(1, false, message.slice(253..))),
        ]
    );
}

#[test]
fn a_call_held_and_answered_through_a_neighbor_with_message_per_packet_sends_one_data_packet() {
    let (neighbored, session) = answered_through_vk2dot_with(segmenting_with_message_per_packet());
    let (_reader, writer) = session.split();
    let message = bytes::Bytes::from(vec![b'w'; 600]);
    writer.send(urf_protocol::ax25::Pid::NoLayer3, message.clone()).unwrap();
    let PacketBody::Data { more, data, .. } = neighbored.vk2dot.next_heard().body else {
        panic!("a DATA packet");
    };
    assert_eq!((data, more), (message, false));
    neighbored.stop();
}

fn reset_by_r_after_one_message(options: NeighborOptions) -> Vec<Vec<u8>> {
    let (mut rose, r, mut reader) = call_accepted_through_n0r_with(options);
    writes(&mut rose, &r, bytes::Bytes::from_static(b"one"));
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x00, b'o', b'n', b'e']]);
    r.sends(
        &mut rose,
        &on(lci(1), PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 }),
    );
    assert_eq!(told(&mut reader), vec![reset_told(0, ResetCause::DteOriginated)]);
    r.heard_octets()
}

#[test]
fn the_figures_of_a_call_count_the_reset_that_took_its_unacknowledged_message() {
    let (mut rose, r, reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    writes(&mut rose, &r, bytes::Bytes::from_static(b"one"));
    let told = || {
        let figures = reader.figures();
        (figures.taken, figures.sending.unacknowledged, figures.resets)
    };
    assert_eq!(told(), (1, 1, 0));
    r.sends(
        &mut rose,
        &on(lci(1), PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 }),
    );
    assert_eq!(told(), (1, 0, 1));
}

#[test]
fn a_call_reset_by_its_neighbor_sends_nothing_again() {
    assert_eq!(
        reset_by_r_after_one_message(NeighborOptions::default()),
        vec![vec![0x10, 0x01, 0x1F]]
    );
}

#[test]
fn a_call_through_a_neighbor_with_resend_after_reset_sends_what_was_unacknowledged_again() {
    assert_eq!(
        reset_by_r_after_one_message(call_option(Workaround::ResendAfterReset)),
        vec![vec![0x10, 0x01, 0x1F], vec![0x10, 0x01, 0x00, b'o', b'n', b'e']]
    );
}

#[test]
fn a_call_over_a_link_that_does_not_segment_is_held_to_n1_less_the_packet_header() {
    let (mut rose, r) = not_yet_reported_with_paclen(1000);
    link_reports(&mut rose, &r, false, 256);
    let expected = AcceptedOverVhf {
        told: connected_with_largest_packet(&r, 253),
        paclen_in_force: paclen(253),
    };
    assert_eq!(accepted_over_vhf(&mut rose, &r, 1000), expected);
}

#[test]
fn a_call_over_a_link_with_a_smaller_n1_that_does_not_segment_is_held_to_it() {
    let (mut rose, r) = over_vhf_not_yet_reported();
    link_reports(&mut rose, &r, false, 128);
    let expected = AcceptedOverVhf {
        told: connected_with_largest_packet(&r, 125),
        paclen_in_force: paclen(125),
    };
    assert_eq!(accepted_over_vhf(&mut rose, &r, 1000), expected);
}

#[test]
fn a_call_of_ours_is_held_to_the_links_paclen_less_the_packet_header() {
    let (mut rose, r) = over_vhf_not_yet_reported();
    link_reports_paclen(&mut rose, &r, false, (256, 160));
    let expected = AcceptedOverVhf {
        told: connected_with_largest_packet(&r, 157),
        paclen_in_force: paclen(157),
    };
    assert_eq!(accepted_over_vhf(&mut rose, &r, 1000), expected);
    let message = counted(200);
    writes(&mut rose, &r, message.clone());
    let pieces = vec![
        on(lci(1), data_of(0, true, message.slice(..157))),
        on(lci(1), data_of(1, false, message.slice(157..))),
    ];
    assert_eq!(r.heard(), pieces);
}

#[test]
fn a_data_packet_of_a_switched_call_is_passed_on_whole_whatever_the_links_paclen() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    now_carries(&r, carrying(false, 256, 160));
    let message = counted(253);
    l.sends(&mut rose, &on(lci(7), data_of(0, false, message.clone())));
    assert_eq!(r.heard(), vec![on(lci(1), data_of(0, false, message))]);
}

#[test]
fn a_paclen_set_on_a_call_over_a_link_that_does_not_segment_goes_no_higher_than_one_frame() {
    let (mut rose, r) = not_yet_reported_with_paclen(1000);
    link_reports(&mut rose, &r, false, 256);
    accepted_over_vhf(&mut rose, &r, 100);
    let raised = crate::session::Ask::Set(paclen(1000));
    assert_eq!(tune_call_on_channel_1(&mut rose, &r, raised), paclen(253));
}

fn stops_segmenting(r: &Neighbor) {
    now_carries(r, carrying(false, 256, 256));
}

fn now_carries(r: &Neighbor, link: crate::session::Effective) {
    let figures = crate::session::Figures { link: Some(link), ..Default::default() };
    r.link.report_figures(figures);
}

#[test]
fn a_call_up_when_its_link_stops_segmenting_sends_its_next_message_in_pieces_one_frame_carries() {
    let (mut rose, r) = over_vhf_with_paclen(1000);
    accepted_call_with(&mut rose, &r, vec![paclen(1000)]);
    stops_segmenting(&r);
    let message = counted(700);
    writes(&mut rose, &r, message.clone());
    assert_eq!(r.heard(), in_pieces_of_253(&message));
}

#[test]
fn a_call_over_a_link_not_yet_heard_from_is_held_to_one_frame_unless_the_neighbor_segments() {
    let (mut rose, r) = not_yet_reported_with_paclen(1000);
    let expected = AcceptedOverVhf {
        told: connected_with_largest_packet(&r, 253),
        paclen_in_force: paclen(253),
    };
    assert_eq!(accepted_over_vhf(&mut rose, &r, 1000), expected);

    let (mut rose, _l, r) = switching_through_n0r_with(NeighborOptions {
        link: BTreeSet::from([ax25::wire::Workaround::SegmentUnnegotiated]),
        ..NeighborOptions::default()
    });
    rose.params.paclen = NonZeroUsize::new(1000).unwrap();
    let call = Dial {
        options: urf::packet::wire::Settings::new(vec![paclen(1000)]).unwrap(),
        ..dial(THERE, id("VK2DOT"))
    };
    let (mut reader, _writer) = dialed(&mut rose, call);
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let up = crate::session::Received::Connected(crate::session::Established::Rose {
        lci: lci(1),
        through: link_to(r.via),
        largest_packet: 32_639,
    });
    assert_eq!(told(&mut reader).last(), Some(&up));
}

#[test]
fn a_call_over_a_link_not_yet_up_is_held_to_what_the_framing_of_its_neighbors_mode_carries() {
    use urf::packet::link::{Framing, Mode, Modulation};
    let (mut rose, r) = over_vhf_not_yet_reported();
    let ieee802154 = Mode { modulation: Modulation::Oqpsk, framing: Framing::Ieee802154 };
    let neighbor = crate::port::Neighbor::sent_to_in(ieee802154);
    let mac = rose.switch.mac(crate::port::num(1)).unwrap();
    mac.neighbors_are(std::collections::BTreeMap::from([(r.via.id, neighbor)]));
    let expected = AcceptedOverVhf {
        told: connected_with_largest_packet(&r, 105),
        paclen_in_force: paclen(105),
    };
    assert_eq!(accepted_over_vhf(&mut rose, &r, 1000), expected);
}

const INCOMPATIBLE_DESTINATION: u8 = 0x21;

fn carries_in_one_frame(rose: &mut super::Rose, r: &Neighbor, octets: u16) {
    link_reports(rose, r, false, octets);
}

#[test]
fn a_switched_call_request_longer_than_its_link_carries_is_cleared_back_at_once() {
    let (mut rose, l, r) = switching_through_n0r_with(NeighborOptions::default());
    let call = call_request(lci(7), "2080123456", "N7LEM");
    assert_eq!(call.encode().len(), 56);
    carries_in_one_frame(&mut rose, &r, 55);
    l.sends(&mut rose, &call);
    rose.tend();
    assert_eq!(r.heard(), vec![]);
    let cause = Cause::from(INCOMPATIBLE_DESTINATION);
    assert_eq!(l.heard(), vec![cleared_here(lci(7), cause, 39, &here())]);
}

#[test]
fn a_switched_call_request_as_long_as_its_link_carries_is_sent() {
    let (mut rose, l, r) = switching_through_n0r_with(NeighborOptions::default());
    let call = call_request(lci(7), "2080123456", "N7LEM");
    carries_in_one_frame(&mut rose, &r, 56);
    l.sends(&mut rose, &call);
    rose.tend();
    assert_eq!(r.heard(), vec![switched(&call, lci(1))]);
    assert_eq!(l.heard(), vec![]);
}

#[test]
fn a_switched_call_request_longer_than_its_link_carries_goes_to_the_next_alternative() {
    let (mut rose, l, r) = switching_through_n0r_with(NeighborOptions::default());
    let m = Neighbor::linked(&mut rose, "N0M");
    rose.routes.add(address(THERE).prefix(10), m.via);
    let call = call_request(lci(7), "2080123456", "N7LEM");
    carries_in_one_frame(&mut rose, &r, 55);
    l.sends(&mut rose, &call);
    rose.tend();
    assert_eq!(r.heard(), vec![]);
    assert_eq!(m.heard(), vec![switched(&call, lci(1))]);
    assert_eq!(l.heard(), vec![]);
}

#[test]
fn a_client_whose_call_request_is_longer_than_its_link_carries_is_told_so_at_once() {
    use crate::session::{Closed, Received};
    let (mut rose, r) = over_vhf_not_yet_reported();
    carries_in_one_frame(&mut rose, &r, 60);
    let (mut reader, _writer) = place_call(&mut rose);
    rose.tend();
    let closed = Closed::Cleared {
        cause: Cause::from(INCOMPATIBLE_DESTINATION),
        diagnostic: 39,
        failed_at: None,
        local: true,
    };
    let expected = vec![requested(r.via), linked(r.via), Received::Closed(closed)];
    assert_eq!(told(&mut reader), expected);
    assert_eq!(r.heard(), vec![]);
    assert!(rose.calls.is_empty());
}

#[test]
fn a_data_packet_its_link_no_longer_carries_when_it_goes_again_clears_the_call() {
    let (mut rose, r, _reader) =
        call_accepted_through_n0r_with(segmenting_with_message_per_packet());
    let message = counted(700);
    writes(&mut rose, &r, message.clone());
    assert_eq!(r.heard(), vec![on(lci(1), data_of(0, false, message))]);
    stops_segmenting(&r);
    let nr = urf_protocol::seq::Seq::new(0, urf_protocol::seq::Mod8).expect("a number");
    r.sends(&mut rose, &on(lci(1), PacketBody::Rej { nr }));
    rose.tend();
    let cause = Cause::from(INCOMPATIBLE_DESTINATION);
    assert_eq!(r.heard(), vec![cleared_here(lci(1), cause, 39, &here())]);
}

fn switched_and_accepted(options: &NeighborOptions) -> (super::Rose, Neighbor, Neighbor) {
    let (mut rose, l, r) = switching_between_with(options);
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    let _ = r.heard();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = l.heard();
    (rose, l, r)
}

fn reset_both_ways_for_254_octets_from_l() -> (super::Rose, Neighbor, Neighbor) {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends(&mut rose, &on(lci(7), data_of(0, false, counted(254))));
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x1B, 0x05, 0x27]]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x03, 0x27]]);
    (rose, l, r)
}

#[test]
fn a_switched_call_is_reset_both_ways_for_a_data_packet_longer_than_the_paclen_in_force() {
    let _ = reset_both_ways_for_254_octets_from_l();
}

#[test]
fn a_switched_call_past_its_reset_limit_is_cleared_both_ways() {
    let (switch, _mgmt_rx) = switch_on_port_1();
    let (setup, _, _) = setup_at(HERE);
    let params = protocol::rose::state::Params {
        reset_limit: std::num::NonZeroU8::new(1),
        ..protocol::rose::state::Params::default()
    };
    let (_handle, mut rose) =
        super::build(super::Setup { switch, params, ..setup }, Instant::now());
    let l = Neighbor::linked(&mut rose, "N0L");
    let r = Neighbor::linked(&mut rose, "N0R");
    rose.routes.add(address(THERE).prefix(10), r.via);
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let too_long = on(lci(7), data_of(0, false, counted(254)));
    l.sends(&mut rose, &too_long);
    l.sends(&mut rose, &on(lci(7), PacketBody::ResetConfirmation));
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    let _ = (l.heard(), r.heard());

    l.sends(&mut rose, &too_long);
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::LocalProcedure, 39, &here())]);
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::RemoteProcedure, 39, &here())]);
}

fn is_reset_both_ways_for_a_packet_from_l(octets: &[u8], diagnostic: u8) {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends_octets(&mut rose, octets);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x1B, 0x05, diagnostic]]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x03, diagnostic]]);
}

fn is_cleared_both_ways_for_a_packet_from_l_before_acceptance(octets: &[u8], diagnostic: u8) {
    let (mut rose, l, r) = switching();
    switched_from_l_to_r(&mut rose, &l, &r);
    l.sends_octets(&mut rose, octets);
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::LocalProcedure, diagnostic, &here())]);
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::RemoteProcedure, diagnostic, &here())]);
}

#[test]
fn a_switched_call_is_reset_both_ways_for_a_ps_out_of_sequence() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends_octets(&mut rose, &[0x10, 0x07, 0x02, b'a']);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x01], vec![0x10, 0x07, 0x1B, 0x05, 0x01]]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x03, 0x01]]);
}

#[test]
fn a_switched_call_is_reset_both_ways_for_a_data_packet_whose_pr_acknowledges_nothing() {
    is_reset_both_ways_for_a_packet_from_l(&[0x10, 0x07, 0x20, b'a'], 2);
}

#[test]
fn a_switched_call_is_reset_both_ways_for_an_rr_that_acknowledges_nothing() {
    is_reset_both_ways_for_a_packet_from_l(&[0x10, 0x07, 0x21], 2);
}

fn crosses_from_l(rose: &mut super::Rose, l: &Neighbor, r: &Neighbor, ns: u8) {
    l.sends(rose, &on(lci(7), data(ns, 0, b"a")));
    assert_eq!(r.heard(), vec![on(lci(1), data(ns, 0, b"a"))]);
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new());
}

#[test]
fn each_half_of_a_switched_call_runs_its_own_window_past_the_modulus() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    for ns in 0..6 {
        crosses_from_l(&mut rose, &l, &r, ns);
    }
    l.sends(&mut rose, &on(lci(7), data(6, 0, b"a")));
    assert_eq!(r.heard(), vec![on(lci(1), data(6, 0, b"a"))]);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0xE1]], "the window is acknowledged here");

    l.sends(&mut rose, &on(lci(7), data(7, 0, b"a")));
    assert_eq!(r.heard(), vec![], "R has acknowledged nothing");
    r.sends_octets(&mut rose, &[0x10, 0x01, 0xE1]);
    assert_eq!(r.heard(), vec![on(lci(1), data(7, 0, b"a"))]);
    assert_eq!(l.heard(), vec![], "R's acknowledgment stays here");
    for ns in [0, 1] {
        crosses_from_l(&mut rose, &l, &r, ns);
    }
}

#[test]
fn a_caller_is_told_rnr_while_the_other_half_holds_a_window_and_rr_once_it_is_sent() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    for ns in 0..7 {
        l.sends(&mut rose, &on(lci(7), data(ns, 0, b"a")));
    }
    assert_eq!(r.heard().len(), 7);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0xE1]]);
    settle(&mut rose);
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new(), "nothing is held");

    for ns in [7, 0, 1, 2, 3, 4] {
        l.sends(&mut rose, &on(lci(7), data(ns, 0, b"b")));
    }
    settle(&mut rose);
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new(), "six are held");
    l.sends(&mut rose, &on(lci(7), data(5, 0, b"b")));
    settle(&mut rose);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0xC1], vec![0x10, 0x07, 0xC5]]);
    assert_eq!(r.heard(), vec![]);

    r.sends_octets(&mut rose, &[0x10, 0x01, 0xE1]);
    let held = [7, 0, 1, 2, 3, 4, 5].map(|ns| on(lci(1), data(ns, 0, b"b")));
    assert_eq!(r.heard(), held);
    settle(&mut rose);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0xC1]]);
}

#[test]
fn a_switched_call_sends_again_the_data_packets_a_rej_asks_for_and_the_caller_hears_nothing() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    for ns in 0..3 {
        crosses_from_l(&mut rose, &l, &r, ns);
    }
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x29]);
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new());
    assert_eq!(r.heard(), vec![on(lci(1), data(1, 0, b"a")), on(lci(1), data(2, 0, b"a"))]);
}

#[test]
fn a_reset_by_one_half_is_confirmed_here_and_what_follows_it_waits_for_the_other_half() {
    let reset = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    for answer in [PacketBody::ResetConfirmation, reset.clone()] {
        let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
        crosses_from_l(&mut rose, &l, &r, 0);
        r.sends(&mut rose, &on(lci(1), reset.clone()));
        assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ResetConfirmation)]);
        assert_eq!(l.heard(), vec![on(lci(7), reset.clone())]);

        r.sends(&mut rose, &on(lci(1), data(0, 0, b"b")));
        assert_eq!(l.heard(), vec![], "L has not finished the reset");
        l.sends(&mut rose, &on(lci(7), data(1, 0, b"a")));
        assert_eq!(r.heard(), vec![], "L sent it before the reset");

        l.sends(&mut rose, &on(lci(7), answer.clone()));
        assert_eq!(l.heard(), vec![on(lci(7), data(0, 0, b"b"))]);
        assert_eq!(r.heard(), vec![]);
        l.sends(&mut rose, &on(lci(7), data(0, 1, b"c")));
        assert_eq!(r.heard(), vec![on(lci(1), data(0, 1, b"c"))]);
    }
}

#[test]
fn a_reset_discards_what_each_half_holds_unsent() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    for ns in 0..7 {
        l.sends(&mut rose, &on(lci(7), data(ns, 0, b"a")));
    }
    l.sends(&mut rose, &on(lci(7), data(7, 0, b"held")));
    assert_eq!(r.heard().len(), 7);
    let _ = l.heard();

    let reset = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    r.sends(&mut rose, &on(lci(1), reset.clone()));
    assert_eq!(r.heard(), vec![on(lci(1), PacketBody::ResetConfirmation)]);
    assert_eq!(l.heard(), vec![on(lci(7), reset)]);
    l.sends(&mut rose, &on(lci(7), PacketBody::ResetConfirmation));
    assert_eq!(r.heard(), vec![]);
    crosses_from_l(&mut rose, &l, &r, 0);
}

#[test]
fn a_switched_call_holds_what_one_half_sends_after_its_reset_until_the_other_is_reset() {
    let (mut rose, l, r) = reset_both_ways_for_254_octets_from_l();
    l.sends(&mut rose, &on(lci(7), PacketBody::ResetConfirmation));
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
    let after = on(lci(7), data_of(0, false, counted(10)));
    l.sends(&mut rose, &after);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new(), "the far half is not yet reset");
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new());
    assert_eq!(r.heard(), vec![switched(&after, lci(1))]);
}

#[test]
fn a_reset_crossing_the_switchs_own_completes_that_half_and_goes_no_further() {
    let (mut rose, l, r) = reset_both_ways_for_254_octets_from_l();
    let crossing = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    l.sends(&mut rose, &on(lci(7), crossing.clone()));
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new());
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    let after = on(lci(1), data_of(0, false, counted(10)));
    r.sends(&mut rose, &after);
    assert_eq!(l.heard(), vec![switched(&after, lci(7))]);
}

#[test]
fn a_reset_from_one_half_while_the_other_is_being_reset_is_confirmed_by_the_switch() {
    let (mut rose, l, r) = reset_both_ways_for_254_octets_from_l();
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    let reset = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    r.sends(&mut rose, &on(lci(1), reset));
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1F]]);
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_data_packet_on_a_switched_call_not_yet_accepted_clears_both_halves_with_diagnostic_21() {
    is_cleared_both_ways_for_a_packet_from_l_before_acceptance(&[0x10, 0x07, 0x00, 0x41], 21);
}

#[test]
fn an_interrupt_on_a_switched_call_not_yet_accepted_clears_both_halves_with_diagnostic_21() {
    is_cleared_both_ways_for_a_packet_from_l_before_acceptance(&[0x10, 0x07, 0x23, 0x07], 21);
}

#[test]
fn a_reset_from_a_half_that_is_being_cleared_during_the_switchs_reset_is_not_confirmed() {
    let (mut rose, l, r) = reset_both_ways_for_254_octets_from_l();
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    let clear = clear_request(Cause::DteOriginated);
    l.sends(&mut rose, &on(lci(7), clear.clone()));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::ClearConfirmation)]);
    assert_eq!(r.heard(), vec![on(lci(1), clear)]);
    let reset = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    r.sends(&mut rose, &on(lci(1), reset));
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new());
    assert_eq!(rose.pairings(), 0);
}

#[test]
fn the_other_halfs_confirmation_of_a_reset_goes_no_further() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    let reset = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    l.sends(&mut rose, &on(lci(7), reset.clone()));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::ResetConfirmation)]);
    assert_eq!(r.heard(), vec![on(lci(1), reset)]);
    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    assert_eq!(l.heard(), vec![]);
    assert_eq!(r.heard(), vec![]);
}

fn crosses_a_switched_call_either_way(on_7: &[u8], on_1: &[u8]) {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends_octets(&mut rose, on_7);
    assert_eq!(r.heard_octets(), vec![on_1.to_vec()]);
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new());

    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    r.sends_octets(&mut rose, on_1);
    assert_eq!(l.heard_octets(), vec![on_7.to_vec()]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
}

#[test]
fn an_interrupt_crosses_a_switched_call_unchanged() {
    crosses_a_switched_call_either_way(&[0x10, 0x07, 0x23, 0x99], &[0x10, 0x01, 0x23, 0x99]);
}

#[test]
fn an_interrupt_with_no_user_data_resets_a_switched_call_both_ways_with_diagnostic_38() {
    is_reset_both_ways_for_a_packet_from_l(&[0x10, 0x07, 0x23], 38);
}

#[test]
fn a_second_interrupt_before_the_far_end_confirms_the_first_resets_a_switched_call_both_ways() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends_octets(&mut rose, &[0x10, 0x07, 0x23, 0x01]);
    settle(&mut rose);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x23, 0x01]]);
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new(), "R has not confirmed it");
    l.sends_octets(&mut rose, &[0x10, 0x07, 0x23, 0x02]);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x1B, 0x05, 44]]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x03, 44]]);
}

#[test]
fn an_interrupt_confirmation_of_nothing_resets_a_switched_call_both_ways_with_diagnostic_43() {
    is_reset_both_ways_for_a_packet_from_l(&[0x10, 0x07, 0x27], 43);
}

#[test]
fn a_data_packet_with_the_d_bit_resets_a_switched_call_both_ways_as_incompatible() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends_octets(&mut rose, &[0x50, 0x07, 0x00, 0x41]);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x1B, 0x11, 40]]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x11, 40]]);
}

#[test]
fn a_packet_numbered_modulo_128_on_a_switched_call_is_answered_with_diagnostic_40() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends_octets(&mut rose, &[0x20, 0x07, 0x02, 0x04, 0x41]);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x00, 0xF1, 40, 0x20, 0x07, 0x02]]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_packet_of_an_unknown_type_resets_a_switched_call_both_ways_with_diagnostic_33() {
    is_reset_both_ways_for_a_packet_from_l(&[0x10, 0x07, 0x07, 0xDE, 0xAD], 33);
}

#[test]
fn a_reset_request_crosses_a_switched_call_without_the_octets_after_its_diagnostic() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends_octets(&mut rose, &[0x10, 0x07, 0x1B, 0x00, 0x05, 0x01, 0x02]);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x1F]]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x1B, 0x00, 0x05]]);
}

#[test]
fn a_packet_of_an_unknown_type_clears_a_switched_call_not_yet_accepted_with_diagnostic_33() {
    is_cleared_both_ways_for_a_packet_from_l_before_acceptance(&[0x10, 0x07, 0x07], 33);
}

#[test]
fn a_packet_with_no_type_resets_a_switched_call_both_ways_with_diagnostic_38() {
    is_reset_both_ways_for_a_packet_from_l(&[0x10, 0x07], 38);
}

#[test]
fn a_call_accepted_crosses_without_its_addresses_and_facilities_and_ends_the_trying() {
    let (mut rose, l, r, m) = switching_three();
    switched_from_l_to_r(&mut rose, &l, &r);
    r.sends_octets(
        &mut rose,
        &[0x10, 0x01, 0x0F, 0xAA, 0x20, 0x43, 0x65, 0x10, 0x02, 0x20, 0x80, 0x12, 0x34, 0x56, 0x00],
    );
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x0F, 0x00, 0x00]]);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x13, 0x0D, 0x00]);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x13, 0x0D, 0x00]]);
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x17]]);
    assert_eq!(m.heard_octets(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_call_accepted_of_three_octets_accepts_the_other_half() {
    let (mut rose, l, r) = switching();
    switched_from_l_to_r(&mut rose, &l, &r);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x0F]);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x0F, 0x00, 0x00]]);
}

fn a_clear_crosses_as_five_octets_and_each_half_is_confirmed_alone(after_the_type: &[u8]) {
    let clear_on = |channel: u8| [&[0x10, channel, 0x13], after_the_type].concat();
    let passed_on = |channel: u8| clear_on(channel)[..5].to_vec();
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends_octets(&mut rose, &clear_on(7));
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x07, 0x17]]);
    assert_eq!(r.heard_octets(), vec![passed_on(1)]);
    assert_eq!(rose.pairings(), 1);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x17]);
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new());
    assert_eq!(rose.pairings(), 0);

    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    r.sends_octets(&mut rose, &clear_on(1));
    assert_eq!(r.heard_octets(), vec![vec![0x10, 0x01, 0x17]]);
    assert_eq!(l.heard_octets(), vec![passed_on(7)]);
    assert_eq!(rose.pairings(), 1);
    l.sends_octets(&mut rose, &[0x10, 0x07, 0x17]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
    assert_eq!(rose.pairings(), 0);
}

#[test]
fn a_clear_request_of_six_octets_clears_both_halves() {
    a_clear_crosses_as_five_octets_and_each_half_is_confirmed_alone(&[0x00, 0x00, 0xAA]);
}

#[test]
fn a_clear_request_of_seven_octets_clears_both_halves() {
    a_clear_crosses_as_five_octets_and_each_half_is_confirmed_alone(&[0x09, 0x05, 0xAA, 0x01]);
}

#[test]
fn a_clear_says_goodbye_to_the_other_half_after_what_it_still_holds() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    for ns in 0..7 {
        l.sends(&mut rose, &on(lci(7), data(ns, 0, b"a")));
    }
    l.sends(&mut rose, &on(lci(7), data(7, 0, b"held")));
    assert_eq!(r.heard().len(), 7);
    let _ = l.heard();
    l.sends(&mut rose, &on(lci(7), clear_request(Cause::DteOriginated)));
    assert_eq!(l.heard(), vec![on(lci(7), PacketBody::ClearConfirmation)]);
    assert_eq!(r.heard(), vec![], "the data comes first");

    r.sends_octets(&mut rose, &[0x10, 0x01, 0xE1]);
    assert_eq!(r.heard(), vec![on(lci(1), data(7, 0, b"held"))]);
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x01]);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
}

#[test]
fn a_switched_call_not_accepted_within_t1_clears_the_caller_with_diagnostic_48() {
    let (mut rose, l, r) = switching();
    let asked = rose.now;
    switched_from_l_to_r(&mut rose, &l, &r);
    step_at(&mut rose, asked + Duration::from_secs(200));
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::RemoteProcedure, 48, &here())]);
}

#[test]
fn a_switched_call_has_no_idle_timer() {
    let (mut rose, l, r) = switching();
    rose.params.idle = Some(Duration::from_secs(60));
    accepted_from_l_to_r(&mut rose, &l, &r);
    assert_eq!(rose.deadline(), None);
}

#[test]
fn a_lost_link_clears_the_other_half_at_once_whatever_it_still_holds() {
    let (mut rose, l, r) = switched_and_accepted(&NeighborOptions::default());
    l.sends(&mut rose, &on(lci(7), data(0, 0, b"a")));
    assert_eq!(r.heard(), vec![on(lci(1), data(0, 0, b"a"))]);
    rose.link_lost(l.via);
    assert_eq!(r.heard(), vec![cleared_here(lci(1), Cause::OutOfOrder, 0, &here())]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_data_packet_crosses_a_switched_call_with_its_q_and_m_bits_and_its_octets(
        q in any::<bool>(),
        more in any::<bool>(),
        octets in prop::collection::vec(any::<u8>(), 0..=253),
        from_l in any::<bool>(),
    ) {
        let (mut rose, l, r) = switching();
        accepted_from_l_to_r(&mut rose, &l, &r);
        let (from, arrives_on, to, leaves_on) =
            if from_l { (&l, 7, &r, 1) } else { (&r, 1, &l, 7) };
        let format = if q { 0x90 } else { 0x10 };
        let numbers_and_m = if more { 0x10 } else { 0x00 };
        let on_channel = |channel: u8| [&[format, channel, numbers_and_m], &octets[..]].concat();
        from.sends_octets(&mut rose, &on_channel(arrives_on));
        prop_assert_eq!(to.heard_octets(), vec![on_channel(leaves_on)]);
        prop_assert_eq!(from.heard_octets(), Vec::<Vec<u8>>::new());
    }
}

fn refused_at_this_node(channel: u8, cause: u8, diagnostic: u8) -> Vec<u8> {
    let octets = [
        0x10, channel, 0x13, cause, diagnostic, 0x00, 0x13, 0x00, 0x00, 0xED, 0x07, 0x9C, 0x94,
        0x6E, 0xA0, 0x40, 0x40, 0x66, 0xEE, 0x06, 0x0A, 0x20, 0x43, 0x65, 0x10, 0x01,
    ];
    octets.to_vec()
}

fn unlinked() -> super::Via<crate::port::Num> {
    super::Via { id: id("N0X"), port: crate::port::num(1) }
}

fn switching_through(
    neighbors: &[super::Via<crate::port::Num>],
) -> (super::Rose, Neighbor, Neighbor) {
    let (mut rose, l, r) = switching();
    rose.routes = protocol::rose::route::Routes::default();
    for neighbor in neighbors {
        rose.routes.add(address(THERE).prefix(10), *neighbor);
    }
    (rose, l, r)
}

fn switching_one_call_at_a_time() -> (super::Rose, Neighbor, Neighbor) {
    let (switch, _mgmt_rx) = switch_on_port_1();
    one_neighbor_is_limited(&switch, "N0R", 1);
    let (setup, _, _) = setup_at(HERE);
    let (_handle, mut rose) = super::build(super::Setup { switch, ..setup }, Instant::now());
    let l = Neighbor::linked(&mut rose, "N0L");
    let r = Neighbor::linked(&mut rose, "N0R");
    rose.routes.add(address(THERE).prefix(10), r.via);
    (rose, l, r)
}

#[test]
fn a_switched_call_no_route_reaches_is_cleared_not_obtainable() {
    let (mut rose, l, _r) = switching_through(&[]);
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    assert_eq!(l.heard_octets(), vec![refused_at_this_node(7, 0x0D, 0)]);
}

#[test]
fn a_switched_call_whose_neighbors_have_their_links_down_is_cleared_out_of_order() {
    let (mut rose, l, _r) = switching_through(&[unlinked()]);
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    assert_eq!(l.heard_octets(), vec![refused_at_this_node(7, 0x09, 0)]);
}

#[test]
fn a_switched_call_with_no_free_channel_toward_the_next_switch_is_cleared_with_diagnostic_71() {
    let (mut rose, l, r) = switching_one_call_at_a_time();
    switched_from_l_to_r(&mut rose, &l, &r);
    l.sends(&mut rose, &call_request(lci(6), "2080123456", "KE7XO"));
    assert_eq!(l.heard_octets(), vec![refused_at_this_node(6, 0x05, 71)]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_switched_call_come_back_on_another_channel_is_cleared_with_diagnostic_120() {
    let (mut rose, l, r) = switching();
    switched_from_l_to_r(&mut rose, &l, &r);
    r.sends(&mut rose, &call_request(lci(9), "2080123456", "N7LEM"));
    assert_eq!(r.heard_octets(), vec![refused_at_this_node(9, 0x0D, 120)]);
    assert_eq!(l.heard_octets(), Vec::<Vec<u8>>::new());
}

fn a_call_with_facilities_is_cleared(
    dest: &str,
    facilities: &'static [u8],
    (cause, diagnostic): (u8, u8),
) {
    let (mut rose, l, r) = switching();
    let facilities = bytes::Bytes::from_static(facilities);
    let call =
        PacketBody::CallRequest { dest: address(dest), src: address("2080123456"), facilities };
    l.sends(&mut rose, &on(lci(7), call));
    assert_eq!(l.heard_octets(), vec![refused_at_this_node(7, cause, diagnostic)]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_switched_call_whose_facilities_do_not_decode_is_cleared_with_diagnostic_76() {
    let nsap_of_nine_octets = &[0x05, 0x00, 0x0F, 0xC9, 0x09, 0x1E];
    a_call_with_facilities_is_cleared(THERE, nsap_of_nine_octets, (0x03, 76));
}

#[test]
fn a_call_with_a_facility_longer_than_its_facilities_is_cleared_with_diagnostic_69() {
    let nsap_of_sixteen_octets_cut_to_one = &[0x05, 0x00, 0x0F, 0xC9, 0x10, 0x1E];
    a_call_with_facilities_is_cleared(THERE, nsap_of_sixteen_octets_cut_to_one, (0x13, 69));
}

#[test]
fn a_call_with_facilities_longer_than_the_rest_of_the_packet_is_cleared_with_diagnostic_38() {
    a_call_with_facilities_is_cleared(THERE, &[0x06, 0x00, 0x00, 0x7F, 0xC0, 0x02], (0x13, 38));
}

fn a_call_request_is_cleared_with(diagnostic: u8, after_the_type: &[u8]) {
    let (mut rose, _l, r) = switching();
    r.sends_octets(&mut rose, &[&[0x10, 0x09, 0x0B], after_the_type].concat());
    assert_eq!(r.heard_octets(), vec![refused_at_this_node(9, 0x13, diagnostic)]);
    assert_eq!(rose.pairings(), 1, "the channel waits for the confirmation");
    r.sends_octets(&mut rose, &[0x10, 0x09, 0x17]);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
    assert_eq!(rose.pairings(), 0);
}

#[test]
fn a_call_request_that_ends_inside_its_addresses_is_cleared_with_diagnostic_38() {
    a_call_request_is_cleared_with(38, &[]);
    a_call_request_is_cleared_with(38, &[0xAA, 0x20]);
}

#[test]
fn a_call_request_with_a_digit_above_nine_in_an_address_is_cleared_with_diagnostic_67_or_68() {
    let called = [0xAA, 0x20, 0x8F, 0x93, 0x12, 0x14, 0x20, 0x80, 0x12, 0x34, 0x56];
    a_call_request_is_cleared_with(67, &called);
    let calling = [0xAA, 0x20, 0x80, 0x93, 0x12, 0x14, 0x20, 0x8F, 0x12, 0x34, 0x56];
    a_call_request_is_cleared_with(68, &calling);
}

#[test]
fn a_call_request_whose_addresses_are_not_of_ten_digits_is_cleared_with_diagnostic_67_or_68() {
    let called_of_nine = [0xA9, 0x20, 0x80, 0x93, 0x12, 0x14, 0x20, 0x80, 0x12, 0x34, 0x56];
    a_call_request_is_cleared_with(67, &called_of_nine);
    let calling_of_nine = [0x9A, 0x20, 0x80, 0x93, 0x12, 0x14, 0x20, 0x80, 0x12, 0x34, 0x56];
    a_call_request_is_cleared_with(68, &calling_of_nine);
}

#[test]
fn a_call_request_cut_short_on_the_channel_of_a_call_up_clears_it_with_diagnostic_23() {
    let (mut rose, r, _reader) = call_accepted_through_n0r_with(NeighborOptions::default());
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x0B, 0xAA, 0x20]);
    assert_eq!(r.heard_octets(), vec![refused_at_this_node(1, 0x13, 23)]);
}

#[test]
fn a_call_request_cut_short_on_the_channel_of_a_call_not_accepted_clears_it_with_diagnostic_38() {
    use crate::session::{Clear, Closed, Received};
    let (mut rose, _l, r) = switching();
    let (mut reader, _writer) = place_call(&mut rose);
    let _ = r.heard();
    r.sends_octets(&mut rose, &[0x10, 0x01, 0x0B, 0xAA, 0x20]);
    assert_eq!(r.heard_octets(), vec![refused_at_this_node(1, 0x13, 38)]);
    let fault = Clear { cause: Cause::RemoteProcedure, diagnostic: 38 };
    assert_eq!(told(&mut reader).last(), Some(&Received::Closed(Closed::from(fault))));
}

#[test]
fn a_switched_call_without_its_address_facilities_is_cleared_with_diagnostic_76() {
    a_call_with_facilities_is_cleared(THERE, &[0x05, 0x00, 0x00, 0x7F, 0xC0, 0x02], (0x03, 76));
}

#[test]
fn a_call_for_this_node_without_its_address_facilities_is_cleared_with_diagnostic_76() {
    a_call_with_facilities_is_cleared(HERE, &[0x05, 0x00, 0x00, 0x7F, 0xC0, 0x02], (0x03, 76));
}

#[test]
fn a_call_for_this_node_nobody_listens_for_is_cleared_with_diagnostic_120() {
    let (mut rose, _l, r) = switching();
    r.sends(&mut rose, &call_for(THERE, HERE, "NJ7P-3"));
    assert_eq!(r.heard_octets(), vec![refused_at_this_node(1, 0x05, 120)]);
}

fn placing_ends(rose: &mut super::Rose, why: crate::session::Closed) {
    let (mut reader, _writer) = place_call(rose);
    assert_eq!(told(&mut reader), vec![crate::session::Received::Closed(why)]);
}

#[test]
fn a_call_placed_here_that_no_route_reaches_tells_its_session_there_is_no_route() {
    let (mut rose, _l, _r) = switching_through(&[]);
    placing_ends(&mut rose, crate::session::Closed::NoRoute);
}

#[test]
fn a_call_placed_here_is_cleared_out_of_order_when_its_neighbor_is_marked_and_while_it_stays_so() {
    let (mut rose, _l, _r) = switching_through(&[unlinked()]);
    let out_of_order = crate::session::Closed::Cleared {
        cause: Cause::OutOfOrder,
        diagnostic: 0,
        failed_at: None,
        local: true,
    };
    placing_ends(&mut rose, out_of_order);
    assert!(rose.is_out_of_order(unlinked()));
    placing_ends(&mut rose, out_of_order);
}

#[test]
fn a_user_whose_calls_neighbor_is_out_of_order_is_told_so() {
    let (mut rose, _l, _r) = switching_through(&[unlinked()]);
    let link = user_calls(&mut rose, &["651002"]);
    told_before_let_go(&mut rose, &link, "out of order");
}

#[test]
fn a_call_placed_here_with_no_free_channel_toward_the_next_switch_tells_its_session_it_is_busy() {
    let (mut rose, l, r) = switching_one_call_at_a_time();
    switched_from_l_to_r(&mut rose, &l, &r);
    placing_ends(&mut rose, crate::session::Closed::Busy);
    assert_eq!(r.heard_octets(), Vec::<Vec<u8>>::new());
}

fn quiesced(rose: &mut super::Rose) -> crossbeam_channel::Receiver<()> {
    let (down, heard) = crossbeam_channel::bounded(1);
    rose.on_command(super::Command::Quiesce(down));
    heard
}

#[test]
fn a_rose_switch_that_quiesces_clears_a_call_placed_here_and_answers_once_it_is_confirmed() {
    let (mut rose, _l, r) = switching();
    let (mut reader, _writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = r.heard();
    let _ = told(&mut reader);

    let down = quiesced(&mut rose);
    settle(&mut rose);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
    assert_eq!(down.try_recv(), Err(crossbeam_channel::TryRecvError::Empty));
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    settle(&mut rose);
    assert_eq!(down.try_recv(), Ok(()));
    let closed = crate::session::Received::Closed(crate::session::Closed::DaemonShutdown);
    assert_eq!(told(&mut reader), vec![closed]);
}

#[test]
fn a_rose_switch_that_quiesces_clears_both_sides_of_a_switched_call_and_waits_for_both() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    let down = quiesced(&mut rose);
    settle(&mut rose);
    assert_eq!(l.heard(), vec![on(lci(7), clear_request(Cause::DteOriginated))]);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
    l.sends(&mut rose, &on(lci(7), PacketBody::ClearConfirmation));
    settle(&mut rose);
    assert_eq!(down.try_recv(), Err(crossbeam_channel::TryRecvError::Empty));
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    settle(&mut rose);
    assert_eq!(down.try_recv(), Ok(()));
}

#[test]
fn a_rose_switch_that_quiesces_places_no_call_and_clears_one_that_arrives_as_out_of_order() {
    let (mut rose, l, r) = switching();
    let _down = quiesced(&mut rose);
    let (mut reader, _writer) = place_call(&mut rose);
    let closed = crate::session::Received::Closed(crate::session::Closed::DaemonShutdown);
    assert_eq!(told(&mut reader), vec![closed]);
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::OutOfOrder, 0, &here())]);
    assert_eq!(r.heard(), vec![]);
}
