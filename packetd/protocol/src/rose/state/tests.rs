// SPDX-License-Identifier: MIT

use super::*;
use crate::rose::address::RoseAddress;

fn seq(value: u8) -> Seq<Mod8> {
    Seq::at(value).unwrap()
}
use crate::rose::facility::Party;
use crate::station;

fn id(s: &str) -> station::Id {
    station::Id::try_from(s).unwrap()
}

fn facilities() -> Facilities {
    Facilities {
        called: Party {
            address: RoseAddress::parse_str("2080931214").unwrap(),
            call: id("VK2DOT"),
            digis: vec![],
        },
        calling: Party {
            address: RoseAddress::parse_str("2080123456").unwrap(),
            call: id("N7LEM"),
            digis: vec![],
        },
        rand: None,
        failed: None,
    }
}

fn lci(n: u16) -> Lci {
    Lci::try_from(n).unwrap()
}

/// The packets of `effects` given to `to`, and what that produced.
fn deliver(effects: &Effects, to: &mut Call) -> Effects {
    let mut all = Effects::default();
    for packet in &effects.transmit {
        let out = to.on_packet(packet);
        all.transmit.extend(out.transmit);
        all.indications.extend(out.indications);
        if out.timers.timer.is_some() {
            all.timers.timer = out.timers.timer;
        }
        if out.timers.idle.is_some() {
            all.timers.idle = out.timers.idle;
        }
    }
    all
}

/// A call placed by A and taken by B at once.
fn connected() -> (Call, Call) {
    connected_with(Params::default())
}

fn connected_with(params: Params) -> (Call, Call) {
    let (mut a, asked) = Call::request(lci(1), facilities(), params);
    assert_eq!(a.state(), State::AwaitingCallAccepted);
    assert_eq!(
        asked.timers.timer,
        Some(TimerChange::Start(Duration::from_secs(200)))
    );
    let PacketBody::CallRequest {
        facilities: fac, ..
    } = &asked.transmit[0].body
    else {
        panic!("a CALL REQUEST");
    };
    let (parsed, _) = Facilities::parse(fac).unwrap();
    let (mut b, accepted) = Call::incoming(lci(1), parsed, params, false);
    assert_eq!(b.state(), State::DataTransfer);
    assert_eq!(accepted.transmit[0].body, PacketBody::CallAccepted);
    let up = deliver(&accepted, &mut a);
    assert_eq!(up.indications, vec![Indication::Connected]);
    assert_eq!(up.timers.timer, Some(TimerChange::Stop));
    assert_eq!(a.state(), State::DataTransfer);
    let _ = &mut b;
    (a, b)
}

#[test]
fn a_call_is_placed_taken_spoken_on_and_cleared() {
    let (mut a, mut b) = connected();

    // A sends; B takes it in order and owes an acknowledgment on
    // the hold-back; B's answer acknowledges it.
    let sent = a.send(Bytes::from_static(b"hello"), false);
    assert_eq!(
        sent.transmit[0].body,
        PacketBody::Data {
            ns: seq(0),
            nr: seq(0),
            q: false,
            more: false,
            data: Bytes::from_static(b"hello")
        }
    );
    let heard = deliver(&sent, &mut b);
    assert_eq!(
        heard.indications,
        vec![Indication::Data {
            data: Bytes::from_static(b"hello"),
            qualified: false,
            more: false
        }]
    );
    assert!(heard.transmit.is_empty(), "the acknowledgment waits");
    assert_eq!(
        heard.timers.timer,
        Some(TimerChange::Start(Duration::from_secs(5)))
    );
    let reply = b.send(Bytes::from_static(b"hi"), false);
    assert_eq!(
        reply.transmit[0].body,
        PacketBody::Data {
            ns: seq(0),
            nr: seq(1),
            q: false,
            more: false,
            data: Bytes::from_static(b"hi")
        }
    );
    assert_eq!(
        reply.timers.timer,
        Some(TimerChange::Stop),
        "nothing owed now"
    );
    let heard = deliver(&reply, &mut a);
    assert_eq!(heard.indications.len(), 1);
    assert_eq!(a.window.va().value(), 1, "hello is acknowledged");

    // The hold-back runs out at A: RR goes.
    let ack = a.timer_expired();
    assert_eq!(ack.transmit[0].body, PacketBody::Rr { nr: seq(1) });
    let _ = deliver(&ack, &mut b);
    assert_eq!(b.window.va().value(), 1);

    // A clears; B confirms and is told; A is told on the confirmation.
    let clearing = a.clear(Cause::DteOriginated, 0);
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
    assert_eq!(
        clearing.timers.timer,
        Some(TimerChange::Start(Duration::from_secs(180)))
    );
    let confirmed = deliver(&clearing, &mut b);
    assert_eq!(confirmed.transmit[0].body, PacketBody::ClearConfirmation);
    assert_eq!(
        confirmed.indications,
        vec![Indication::Closed(Closed::Peer {
            cause: Cause::DteOriginated,
            diagnostic: 0
        })]
    );
    assert!(b.is_closed());
    let done = deliver(&confirmed, &mut a);
    assert_eq!(done.indications, vec![Indication::Closed(Closed::Local)]);
    assert_eq!(done.timers.timer, Some(TimerChange::Stop));
    assert!(a.is_closed());
}

#[test]
fn a_goodbye_waits_for_what_the_session_wrote_to_be_acknowledged() {
    let (mut a, mut b) = connected();
    let sent = a.send(Bytes::from_static(b"73"), false);
    assert!(matches!(
        sent.transmit[0].body,
        PacketBody::Data { ns, .. } if ns.value() == 0
    ));
    let heard = deliver(&sent, &mut b);
    assert_eq!(
        heard.indications,
        vec![Indication::Data {
            data: Bytes::from_static(b"73"),
            qualified: false,
            more: false
        }]
    );

    // The session hangs up with the far end yet to acknowledge it.
    let goodbye = a.goodbye();
    assert!(
        goodbye.transmit.is_empty(),
        "the CLEAR REQUEST waits: {goodbye:?}"
    );
    assert_eq!(a.state(), State::DataTransfer);

    // What the session writes after its goodbye is not taken, or
    // the clear would wait on it for ever.
    let after = a.send(Bytes::from_static(b"and one more thing"), false);
    assert!(after.transmit.is_empty(), "{after:?}");

    // The acknowledgment arrives and the clear goes on it.
    let ack = b.timer_expired();
    assert_eq!(ack.transmit[0].body, PacketBody::Rr { nr: seq(1) });
    let clearing = deliver(&ack, &mut a);
    assert_eq!(
        clearing.transmit[0].body,
        PacketBody::ClearRequest {
            cause: Cause::DteOriginated,
            diagnostic: 0,
            facilities: Bytes::new(),
        }
    );
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
    assert_eq!(
        clearing.timers.timer,
        Some(TimerChange::Start(Duration::from_secs(180)))
    );
}

#[test]
fn a_window_is_one_to_seven_frames() {
    assert_eq!(Window::new(1).map(Window::get), Some(1));
    assert_eq!(Window::new(7), Some(Window::MAX));
    assert_eq!(Window::new(0), None);
    assert_eq!(Window::new(8), None, "modulo 8 leaves no room for eight");
    assert_eq!(Params::default().window, Window::MAX);
}

#[test]
fn a_reject_for_every_resend_is_a_reset_after_a_windowful_of_them() {
    // The class of linux-netdev/mod-orphan PR 8, on the ROSE REJ:
    // a far end that rejects every resend would otherwise have
    // the call resend for ever.  ROSE has no timer that resends
    // data, so what bounds it is a reset, as an N(R) that
    // acknowledges nothing is: after as many rejects as the
    // modulus has numbers with no progress, the far end is not
    // following the sequence at all (ukza-1nl.27).
    let (mut a, _b) = connected_with(Params::default());
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.send(Bytes::from_static(b"two"), false);
    let reject = Packet {
        lci: lci(1),
        body: PacketBody::Rej { nr: seq(0) },
    };
    for _ in 0..MODULUS {
        let out = a.on_packet(&reject);
        assert_eq!(out.transmit.len(), 2, "sent again at once");
        assert_eq!(a.state(), State::DataTransfer);
    }
    let out = a.on_packet(&reject);
    assert!(matches!(
        out.transmit[0].body,
        PacketBody::ResetRequest { .. }
    ));
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
}

#[test]
fn a_goodbye_waits_for_the_window_to_hand_over_what_it_holds() {
    let (mut a, mut b) = connected_with(Params {
        window: Window::new(1).unwrap(),
        ..Params::default()
    });
    let first = a.send(Bytes::from_static(b"one"), false);
    assert_eq!(first.transmit.len(), 1, "the window holds one");
    let second = a.send(Bytes::from_static(b"two"), false);
    assert!(second.transmit.is_empty(), "the second waits its turn");

    let goodbye = a.goodbye();
    assert!(goodbye.transmit.is_empty(), "{goodbye:?}");

    // The first is acknowledged, so the second goes, and only when
    // that is acknowledged too does the clear go.  A window of one
    // is full on one packet, so the acknowledgment goes at once
    // rather than waiting for data to ride on.
    let ack = deliver(&first, &mut b);
    assert_eq!(ack.transmit[0].body, PacketBody::Rr { nr: seq(1) });
    let next = deliver(&ack, &mut a);
    assert_eq!(
        next.transmit[0].body,
        PacketBody::Data {
            ns: seq(1),
            nr: seq(0),
            q: false,
            more: false,
            data: Bytes::from_static(b"two")
        },
        "what the window held goes before the clear"
    );
    assert_eq!(next.transmit.len(), 1, "and the clear is not with it");
    let told = deliver(&next, &mut b);
    assert_eq!(
        told.indications,
        vec![Indication::Data {
            data: Bytes::from_static(b"two"),
            qualified: false,
            more: false
        }]
    );
    let clearing = deliver(&told, &mut a);
    assert_eq!(
        clearing.transmit[0].body,
        PacketBody::ClearRequest {
            cause: Cause::DteOriginated,
            diagnostic: 0,
            facilities: Bytes::new(),
        }
    );
}

#[test]
fn a_goodbye_with_nothing_owed_clears_at_once() {
    let (mut a, _b) = connected();
    let clearing = a.goodbye();
    assert_eq!(
        clearing.transmit[0].body,
        PacketBody::ClearRequest {
            cause: Cause::DteOriginated,
            diagnostic: 0,
            facilities: Bytes::new(),
        }
    );
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
}

#[test]
fn the_window_holds_and_the_far_ends_rnr_stops_sending() {
    let (mut a, mut b) = connected();
    let mut all = Effects::default();
    for i in 0..9u8 {
        let out = a.send(Bytes::from(vec![i]), false);
        all.transmit.extend(out.transmit);
    }
    assert_eq!(all.transmit.len(), 7, "the window is seven");
    assert_eq!(a.queued(), 2);
    // B has no room: RNR; A learns it and sends nothing more when
    // acknowledged.
    let heard = deliver(&all, &mut b);
    assert_eq!(
        heard.transmit.last().unwrap().body,
        PacketBody::Rr { nr: seq(7) },
        "the window full is acknowledged at once"
    );
    let busy = b.room(false);
    assert_eq!(busy.transmit[0].body, PacketBody::Rnr { nr: seq(7) });
    let heard = deliver(&busy, &mut a);
    assert!(
        heard.transmit.is_empty(),
        "nothing goes while the far end is busy"
    );
    let _ = deliver(&heard, &mut b);
    let free = b.room(true);
    assert_eq!(free.transmit[0].body, PacketBody::Rr { nr: seq(7) });
    let heard = deliver(&free, &mut a);
    assert_eq!(heard.transmit.len(), 2, "the rest goes");
    assert_eq!(a.queued(), 0);
}

#[test]
fn a_frame_out_of_turn_is_not_taken_and_a_bad_nr_resets_the_call() {
    let (mut a, mut b) = connected();
    let ahead = Packet {
        lci: lci(1),
        body: PacketBody::Data {
            ns: seq(3),
            nr: seq(0),
            q: false,
            more: false,
            data: Bytes::from_static(b"x"),
        },
    };
    let out = b.on_packet(&ahead);
    assert!(out.indications.is_empty());
    assert_eq!(b.vr.value(), 0);

    // An N(R) that acknowledges nothing A sent: reset, confirmed by
    // B, and both are back at zero.
    let bad = Packet {
        lci: lci(1),
        body: PacketBody::Rr { nr: seq(5) },
    };
    let resetting = a.on_packet(&bad);
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
    assert!(matches!(
        resetting.transmit[0].body,
        PacketBody::ResetRequest { .. }
    ));
    assert_eq!(
        resetting.timers.timer,
        Some(TimerChange::Start(Duration::from_secs(180)))
    );
    let confirmed = deliver(&resetting, &mut b);
    assert_eq!(confirmed.transmit[0].body, PacketBody::ResetConfirmation);
    let _ = deliver(&confirmed, &mut a);
    assert_eq!(a.state(), State::DataTransfer);
    assert_eq!(
        (a.window.vs().value(), a.vr.value(), a.window.va().value()),
        (0, 0, 0)
    );
}

#[test]
fn t1_and_then_t3_give_a_call_nobody_answers_up() {
    let (mut a, _) = Call::request(lci(9), facilities(), Params::default());
    let cleared = a.timer_expired();
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
    assert!(matches!(
        cleared.transmit[0].body,
        PacketBody::ClearRequest { .. }
    ));
    let gone = a.timer_expired();
    assert_eq!(gone.indications, vec![Indication::Closed(Closed::Timeout)]);
    assert!(a.is_closed());
}

#[test]
fn a_deferred_call_is_taken_or_refused_by_the_session() {
    let (mut b, none) = Call::incoming(lci(2), facilities(), Params::default(), true);
    assert_eq!(b.state(), State::DeferredCallAcceptance);
    assert_eq!(none, Effects::default());
    let queued = b.send(Bytes::from_static(b"early"), false);
    assert!(
        queued.transmit.is_empty(),
        "nothing goes before the call is taken"
    );
    let taken = b.accept();
    assert_eq!(taken.transmit[0].body, PacketBody::CallAccepted);
    assert!(
        matches!(taken.transmit[1].body, PacketBody::Data { ns, .. } if ns.value() == 0),
        "what waited goes with the acceptance"
    );
    assert_eq!(b.state(), State::DataTransfer);

    let (mut c, _) = Call::incoming(lci(3), facilities(), Params::default(), true);
    let refused = c.clear(Cause::AccessBarred, 0);
    assert_eq!(
        refused.transmit[0].body,
        PacketBody::ClearRequest {
            cause: Cause::AccessBarred,
            diagnostic: 0,
            facilities: Bytes::new(),
        }
    );
    // The far end, still awaiting acceptance, is refused.
    let (mut a, _) = Call::request(lci(3), facilities(), Params::default());
    let told = deliver(&refused, &mut a);
    assert_eq!(
        told.indications,
        vec![Indication::Closed(Closed::Refused {
            cause: Cause::AccessBarred,
            diagnostic: 0
        })]
    );
    let _ = deliver(&told, &mut c);
    assert!(c.is_closed());
}

#[test]
fn an_idle_call_is_cleared_when_asked_for() {
    let params = Params {
        idle: Some(Duration::from_secs(60)),
        ..Params::default()
    };
    let (mut b, taken) = Call::incoming(lci(4), facilities(), params, false);
    assert_eq!(
        taken.timers.idle,
        Some(TimerChange::Start(Duration::from_secs(60)))
    );
    let cleared = b.idle_expired();
    assert_eq!(b.state(), State::AwaitingClearConfirmation);
    assert_eq!(cleared.timers.idle, Some(TimerChange::Stop));
}
