// SPDX-License-Identifier: MIT

use std::time::Duration;

use protocol::rose::facility::{Facilities, Failed, Party};

use super::{Cause, Lci, Packet, PacketBody, RoseAddress, refused_here, station};

/// What a ROSE thread for this node at `address`, with no neighbors,
/// is given, the switch it is on, and where its links send it ROSE.
fn setup_at(
    address: &str,
) -> (
    super::Setup,
    crate::switch::Handle,
    crossbeam_channel::Sender<crate::switch::Tapped>,
) {
    let node = station::Id::try_from("NJ7P-3").expect("a station");
    let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
    let switch = crate::switch::Handle::new(
        std::sync::Arc::new(std::collections::BTreeMap::new()),
        node,
        mgmt_tx,
    );
    let (tap_tx, tap) = crossbeam_channel::unbounded();
    let setup = super::Setup {
        switch: switch.clone(),
        address: RoseAddress::parse_str(address).expect("an address"),
        node,
        routes: protocol::rose::route::Routes::default(),
        params: protocol::rose::state::Params::default(),
        max_calls: protocol::rose::neighbor::MaxCalls::LINUX,
        tap,
    };
    (setup, switch, tap_tx)
}

/// A ROSE thread for this node at `address`, with no neighbors.
fn rose_at(address: &str) -> (super::Rose, crate::switch::Handle) {
    let (setup, switch, _tap_tx) = setup_at(address);
    let (_commands_tx, commands) = crossbeam_channel::unbounded();
    (super::Rose::new(setup, commands), switch)
}

/// A call to this node's own address is served here.
///
/// It used to go to `routes.neighbors_for`, which either found no
/// route or sent the call out to come straight back.
#[test]
fn a_call_to_our_own_address_is_served_over_the_loopback() {
    let here = "2043651001";
    let (mut rose, switch) = rose_at(here);
    let (_listener, calls) = switch.listeners().register(
        crate::listener::Kind::Rose,
        crate::listener::Address::X121(RoseAddress::parse_str(here).expect("an address")),
        crate::listener::Ports::Every,
        std::num::NonZeroUsize::new(4).unwrap(),
    );

    let (attachment, mut caller) = crate::session::attach();
    let user = station::Id::try_from("N7LEM").expect("a station");
    rose.connect(
        RoseAddress::parse_str(here).expect("an address"),
        user,
        station::Id::try_from("NJ7P-3").expect("a station"),
        attachment,
    );

    let crate::listener::Incoming::Rose { port, called, .. } = calls
        .try_take()
        .expect("offered to the listener for our address")
    else {
        panic!("a ROSE call over the loopback is a Rose");
    };
    assert_eq!(port, crate::port::LOCAL, "it arrived on the loopback");
    assert_eq!(called, RoseAddress::parse_str(here).expect("an address"));

    // And the caller is connected, not refused.
    let connected = testkit::polled(std::time::Duration::from_secs(5), || caller.try_recv())
        .expect("nothing was said");
    assert_eq!(connected, crate::session::Received::Connected);
}

/// A node that refuses a call says where it failed: itself.  A
/// caller told only the cause learns nothing about how far the call
/// got.
#[test]
fn a_refusal_says_the_call_failed_at_this_node() {
    let at = Failed {
        call: station::Id::try_from("NJ7P-3").expect("a station"),
        address: RoseAddress::parse_str("2043651001").expect("an address"),
    };
    let packet = refused_here(
        Lci::try_from(9).expect("a channel"),
        Cause::NotObtainable,
        &at,
    );
    let PacketBody::ClearRequest {
        cause,
        diagnostic,
        facilities,
    } = &packet.body
    else {
        panic!("a clear, got {:?}", packet.body);
    };
    assert_eq!(*cause, Cause::NotObtainable);
    assert_eq!(*diagnostic, 0);
    assert_eq!(Failed::parse(facilities), Ok(Some(at)));

    // And it survives the wire.
    let there = Packet::parse(&packet.encode()).expect("our own packet");
    assert_eq!(there, packet);
}

const HERE: &str = "2043651001";
const THERE: &str = "2043651002";
const HEARD_WITHIN: Duration = Duration::from_secs(5);

/// A ROSE thread at [`HERE`], VK2DOT at [`THERE`] its neighbor: the
/// thread, where VK2DOT's link sends it ROSE, and VK2DOT's end of
/// that link.
struct Neighbored {
    rose: super::Handle,
    thread: std::thread::JoinHandle<()>,
    tap: crossbeam_channel::Sender<crate::switch::Tapped>,
    link: crate::session::Attachment,
}

impl Neighbored {
    /// VK2DOT calls NJ7P-3 at [`HERE`] on channel 1 and the call is
    /// taken: the session it was given to.
    fn call_taken() -> (Self, crate::session::Session) {
        let (setup, switch, tap) = setup_at(HERE);
        let (_listener, calls) = switch.listeners().register(
            crate::listener::Kind::Rose,
            crate::listener::Address::X121(address(HERE)),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );
        let (rose, thread) = super::start(setup).expect("the ROSE thread");
        let (link, link_session) = crate::session::attach();
        let neighbored = Self {
            rose,
            thread,
            tap,
            link,
        };
        neighbored.tapped(
            Some(link_session),
            Lci::ZERO,
            PacketBody::RestartRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0,
            },
        );
        assert_eq!(
            neighbored.heard(),
            Packet {
                lci: Lci::ZERO,
                body: PacketBody::RestartConfirmation
            }
        );
        let party = |at: &str, call: &str| Party {
            address: address(at),
            call: station::Id::try_from(call).expect("a station"),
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
        assert_eq!(
            neighbored.heard(),
            Packet {
                lci: channel_one(),
                body: PacketBody::CallAccepted
            }
        );
        let Some(crate::listener::Incoming::Rose { session, .. }) = calls.try_take() else {
            panic!("the call was offered to the listener before it was accepted");
        };
        (neighbored, session)
    }

    /// `body` on channel 1 off VK2DOT's link.
    fn vk2dot_sends(&self, body: PacketBody) {
        self.tapped(None, channel_one(), body);
    }

    /// `body` on `lci` off VK2DOT's link, with the link itself the
    /// first time.
    fn tapped(&self, session: Option<crate::session::Session>, lci: Lci, body: PacketBody) {
        self.tap
            .send(crate::switch::Tapped {
                key: (
                    station::Id::try_from("VK2DOT").expect("a station"),
                    station::Id::try_from("NJ7P-3").expect("a station"),
                ),
                port: crate::port::Id::num(1),
                data: bytes::Bytes::from(Packet { lci, body }.encode()),
                session,
            })
            .expect("the ROSE thread is running");
    }

    /// The next packet the thread sends VK2DOT.
    fn heard(&self) -> Packet {
        match self.link.requests().recv_timeout(HEARD_WITHIN) {
            Ok(crate::session::Request::Data { data, .. }) => {
                Packet::parse(&data).expect("a ROSE packet")
            }
            other => panic!("expected a packet for VK2DOT, got {other:?}"),
        }
    }

    /// Stop the thread and wait for it to finish.
    fn stop(self) -> crate::session::Attachment {
        self.rose.shutdown();
        self.thread.join().expect("the ROSE thread ends cleanly");
        self.link
    }
}

fn address(digits: &str) -> RoseAddress {
    RoseAddress::parse_str(digits).expect("an address")
}

fn channel_one() -> Lci {
    Lci::try_from(1).expect("a channel")
}

fn clear_request(cause: Cause) -> PacketBody {
    PacketBody::ClearRequest {
        cause,
        diagnostic: 0,
        facilities: bytes::Bytes::new(),
    }
}

/// A session that goes without hanging up clears its call, and
/// VK2DOT's confirmation ends it.  VK2DOT's next clear on the channel
/// comes after the confirmation, so its answer is heard only once the
/// thread has taken the confirmation.
#[test]
fn a_session_that_goes_clears_its_call_and_the_confirmation_ends_it() {
    let (neighbored, session) = Neighbored::call_taken();
    drop(session);
    assert_eq!(
        neighbored.heard(),
        Packet {
            lci: channel_one(),
            body: clear_request(Cause::DteOriginated)
        }
    );
    neighbored.vk2dot_sends(PacketBody::ClearConfirmation);
    neighbored.vk2dot_sends(clear_request(Cause::DteOriginated));
    assert_eq!(
        neighbored.heard(),
        Packet {
            lci: channel_one(),
            body: PacketBody::ClearConfirmation
        }
    );
    let link = neighbored.stop();
    assert_eq!(
        link.requests().try_recv(),
        Err(crossbeam_channel::TryRecvError::Disconnected),
        "no call was left to clear at shutdown"
    );
}

/// Shutdown clears a call that is up with VK2DOT and tells its
/// session the engine is shutting down.
#[test]
fn shutdown_clears_a_call_and_tells_its_session() {
    let (neighbored, session) = Neighbored::call_taken();
    let link = neighbored.stop();
    assert_eq!(
        link.requests().try_recv(),
        Ok(crate::session::Request::Data {
            pid: protocol::ax25::Pid::X25Plp,
            data: bytes::Bytes::from(
                Packet {
                    lci: channel_one(),
                    body: clear_request(Cause::DteOriginated)
                }
                .encode()
            ),
        })
    );
    let (mut reader, _writer) = session.split();
    assert_eq!(
        reader.try_recv(),
        Ok(Some(crate::session::Received::Connected))
    );
    assert_eq!(
        reader.try_recv(),
        Ok(Some(crate::session::Received::Closed(
            crate::session::Closed::EngineShutdown
        )))
    );
}
