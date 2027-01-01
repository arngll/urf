// SPDX-License-Identifier: ISC

use super::*;
use urf::rose::Address;
use urf::rose::codec::facility::Party;
use urf::rose::codec::packet::ResetCause;

mod stream;
mod switched;

fn seq(value: u8) -> Seq<Mod8> {
    Seq::at(value).unwrap()
}
use urf::station::testing::id;

fn facilities() -> Facilities {
    Facilities {
        called: Party {
            address: "2080931214".parse::<Address>().unwrap(),
            call: Some(id("VK2DOT")),
            digis: vec![],
        },
        calling: Party {
            address: "2080123456".parse::<Address>().unwrap(),
            call: Some(id("N7LEM")),
            digis: vec![],
        },
        rand: None,
        failed: None,
    }
}

fn asking() -> CallRequest {
    CallRequest::new(&facilities(), &[])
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
        if out.timers.goodbye.is_some() {
            all.timers.goodbye = out.timers.goodbye;
        }
    }
    all
}

/// A call placed by A and taken by B at once.
fn connected() -> (Call, Call) {
    connected_with(Params::default())
}

fn connected_with(params: Params) -> (Call, Call) {
    let (mut a, asked) = Call::request(lci(1), asking(), params);
    assert_eq!(a.state(), State::AwaitingCallAccepted);
    assert_eq!(asked.timers.timer, Some(TimerChange::Start(Duration::from_secs(200))));
    let mut b = Call::incoming(lci(1), params);
    let accepted = b.accept();
    assert_eq!(b.state(), State::DataTransfer);
    assert_eq!(accepted.transmit[0].body, PacketBody::CallAccepted);
    let up = deliver(&accepted, &mut a);
    assert_eq!(up.indications, vec![Indication::Connected]);
    assert_eq!(up.timers.timer, Some(TimerChange::Stop));
    assert_eq!(a.state(), State::DataTransfer);
    (a, b)
}

fn spoken_on(a: &mut Call, b: &mut Call) {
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
    let heard = deliver(&sent, b);
    assert_eq!(
        heard.indications,
        vec![Indication::Data {
            data: Bytes::from_static(b"hello"),
            qualified: false,
            more: false
        }]
    );
    assert!(heard.transmit.is_empty(), "the acknowledgment waits");
    assert_eq!(heard.timers.timer, Some(TimerChange::Start(Duration::from_secs(5))));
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
    assert_eq!(reply.timers.timer, Some(TimerChange::Stop), "nothing owed now");
    let heard = deliver(&reply, a);
    assert_eq!(heard.indications.len(), 1);
    assert_eq!(a.window.va().value(), 1, "hello is acknowledged");
}

fn cleared_by_a(a: &mut Call, b: &mut Call) {
    let clearing = a.clear(Cause::DteOriginated, 0);
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
    assert!(!a.is_closed(), "not until the far end confirms");
    assert_eq!(clearing.timers.timer, Some(TimerChange::Start(Duration::from_secs(180))));
    let confirmed = deliver(&clearing, b);
    assert_eq!(confirmed.transmit[0].body, PacketBody::ClearConfirmation);
    assert_eq!(
        confirmed.indications,
        vec![Indication::Closed(Closed::Peer {
            cause: Cause::DteOriginated,
            diagnostic: 0,
            failed: None
        })]
    );
    assert!(b.is_closed());
    let done = deliver(&confirmed, a);
    assert_eq!(done.indications, vec![Indication::Closed(CLEARED)]);
    assert_eq!(done.timers.timer, Some(TimerChange::Stop));
    assert!(a.is_closed());
}

const GOODBYE_STARTS: Option<TimerChange> = Some(TimerChange::Start(Duration::from_secs(180)));

fn waiting() -> Effects {
    let timers = Timers { goodbye: GOODBYE_STARTS, ..Timers::default() };
    Effects { timers, ..Effects::default() }
}

const CLEARED: Closed = Closed::Local { cause: Cause::DteOriginated, diagnostic: 0 };
const INVALID_PS: Indication =
    Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic: 1 };
const INVALID_PR: Indication =
    Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic: 2 };
const RESET_FOR_PS: PacketBody =
    PacketBody::ResetRequest { cause: ResetCause::LocalProcedure, diagnostic: 1 };
const RESET_FOR_PR: PacketBody =
    PacketBody::ResetRequest { cause: ResetCause::LocalProcedure, diagnostic: 2 };

#[test]
fn a_call_is_placed_taken_spoken_on_and_cleared() {
    let (mut a, mut b) = connected();
    assert!(!a.is_closed());

    // A sends; B takes it in order and owes an acknowledgment on
    // the hold-back; B's answer acknowledges it.
    spoken_on(&mut a, &mut b);

    // The hold-back runs out at A: RR goes.
    let ack = a.timer_expired();
    assert_eq!(ack.transmit[0].body, PacketBody::Rr { nr: seq(1) });
    let _ = deliver(&ack, &mut b);
    assert_eq!(b.window.va().value(), 1);

    // A clears; B confirms and is told; A is told on the confirmation.
    cleared_by_a(&mut a, &mut b);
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
        vec![Indication::Data { data: Bytes::from_static(b"73"), qualified: false, more: false }]
    );

    // The session hangs up with the far end yet to acknowledge it.
    let goodbye = a.goodbye(Cause::DteOriginated, 0);
    assert!(goodbye.transmit.is_empty(), "the CLEAR REQUEST waits: {goodbye:?}");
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
    assert_eq!(clearing.timers.timer, Some(TimerChange::Start(Duration::from_secs(180))));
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
    // following the sequence at all.
    let (mut a, _b) = connected_with(resending());
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.send(Bytes::from_static(b"two"), false);
    let reject = Packet { lci: lci(1), body: PacketBody::Rej { nr: seq(0) } };
    for _ in 0..MODULUS {
        let out = a.on_packet(&reject);
        assert_eq!(out.transmit.len(), 2, "sent again at once");
        assert_eq!(a.state(), State::DataTransfer);
    }
    let out = a.on_packet(&reject);
    assert!(matches!(out.transmit[0].body, PacketBody::ResetRequest { .. }));
    assert_eq!(a.state(), State::AwaitingResetConfirmation);

    // What the rejects kept sending goes once more, from zero, when
    // the reset is confirmed.
    let again = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ResetConfirmation });
    assert_eq!(
        again.transmit,
        vec![
            Packet {
                lci: lci(1),
                body: PacketBody::Data {
                    ns: seq(0),
                    nr: seq(0),
                    q: false,
                    more: false,
                    data: Bytes::from_static(b"one")
                }
            },
            Packet {
                lci: lci(1),
                body: PacketBody::Data {
                    ns: seq(1),
                    nr: seq(0),
                    q: false,
                    more: false,
                    data: Bytes::from_static(b"two")
                }
            },
        ]
    );
}

#[test]
fn a_goodbye_waits_for_the_window_to_hand_over_what_it_holds() {
    let (mut a, mut b) =
        connected_with(Params { window: Window::new(1).unwrap(), ..Params::default() });
    let first = a.send(Bytes::from_static(b"one"), false);
    assert_eq!(first.transmit.len(), 1, "the window holds one");
    let second = a.send(Bytes::from_static(b"two"), false);
    assert!(second.transmit.is_empty(), "the second waits its turn");

    let goodbye = a.goodbye(Cause::DteOriginated, 0);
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
        vec![Indication::Data { data: Bytes::from_static(b"two"), qualified: false, more: false }]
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

/// A goodbye given while a reset awaits confirmation waits, as in
/// Data Transfer, for what the reset put back to be sent again and
/// acknowledged.
#[test]
fn a_goodbye_during_a_reset_waits_for_what_the_session_wrote() {
    let (mut a, _b) = connected_with(resending());
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!(a.state(), State::AwaitingResetConfirmation);

    assert_eq!(a.goodbye(Cause::DteOriginated, 0), waiting());
    assert_eq!(a.state(), State::AwaitingResetConfirmation);

    let again = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ResetConfirmation });
    assert_eq!(
        again.transmit,
        vec![Packet {
            lci: lci(1),
            body: PacketBody::Data {
                ns: seq(0),
                nr: seq(0),
                q: false,
                more: false,
                data: Bytes::from_static(b"one")
            }
        }]
    );
    assert_eq!(again.timers.goodbye, None, "the reset acknowledges nothing");
    let clearing = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } });
    assert_eq!(
        clearing.transmit,
        vec![Packet {
            lci: lci(1),
            body: PacketBody::ClearRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0,
                facilities: Bytes::new(),
            }
        }]
    );
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
}

/// A goodbye before the call is accepted waits for CALL ACCEPTED and
/// then for what the session wrote to be acknowledged, as in Data
/// Transfer.
#[test]
fn a_goodbye_before_the_call_is_accepted_waits_for_what_the_session_wrote() {
    let (mut a, _) = Call::request(lci(1), asking(), Params::default());
    let written = a.send(Bytes::from_static(b"73"), false);
    assert_eq!(written, Effects::default(), "queued until the call is up");
    let goodbye = a.goodbye(Cause::DteOriginated, 0);
    assert_eq!(goodbye, waiting(), "the CLEAR REQUEST waits");
    assert_eq!(a.state(), State::AwaitingCallAccepted);

    let accepted = a.on_packet(&Packet { lci: lci(1), body: PacketBody::CallAccepted });
    assert_eq!(
        accepted.transmit,
        vec![Packet {
            lci: lci(1),
            body: PacketBody::Data {
                ns: seq(0),
                nr: seq(0),
                q: false,
                more: false,
                data: Bytes::from_static(b"73")
            }
        }]
    );
    assert_eq!(accepted.indications, vec![Indication::Connected]);
    assert_eq!(accepted.timers.goodbye, GOODBYE_STARTS);

    let acknowledged = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } });
    assert_eq!(
        acknowledged.transmit,
        vec![Packet {
            lci: lci(1),
            body: PacketBody::ClearRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0,
                facilities: Bytes::new(),
            }
        }]
    );
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
}

/// A goodbye waiting for CALL ACCEPTED is bounded by T1, and a call
/// refused while it waits tells the session it was refused.
#[test]
fn a_goodbye_waiting_for_call_accepted_ends_on_t1_or_a_refusal() {
    let (mut a, _) = Call::request(lci(1), asking(), Params::default());
    let _ = a.send(Bytes::from_static(b"73"), false);
    let _ = a.goodbye(Cause::DteOriginated, 0);
    let expired = a.timer_expired();
    assert_eq!(
        expired.transmit,
        vec![Packet {
            lci: lci(1),
            body: PacketBody::ClearRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0,
                facilities: Bytes::new(),
            }
        }]
    );
    assert_eq!(a.state(), State::AwaitingClearConfirmation);

    let (mut b, _) = Call::request(lci(2), asking(), Params::default());
    let _ = b.send(Bytes::from_static(b"73"), false);
    let _ = b.goodbye(Cause::DteOriginated, 0);
    let refused = b.on_packet(&Packet {
        lci: lci(2),
        body: PacketBody::ClearRequest {
            cause: Cause::NumberBusy,
            diagnostic: 0,
            facilities: Bytes::new(),
        },
    });
    assert_eq!(refused.transmit, vec![Packet { lci: lci(2), body: PacketBody::ClearConfirmation }]);
    assert_eq!(
        refused.indications,
        vec![Indication::Closed(Closed::Refused {
            cause: Cause::NumberBusy,
            diagnostic: 0,
            failed: None
        })]
    );
    assert!(b.is_closed());
}

#[test]
fn a_goodbye_to_a_far_end_that_acknowledges_nothing_clears_the_call_when_its_timer_runs_out() {
    let (mut a, _b) = connected();
    let sent = a.send(Bytes::from_static(b"73"), false);
    assert_eq!(sent.timers, Timers::default());
    assert_eq!(a.goodbye(Cause::NumberBusy, 7), waiting());

    for body in [PacketBody::Rr { nr: seq(0) }, PacketBody::Rnr { nr: seq(0) }] {
        assert_eq!(a.on_packet(&Packet { lci: lci(1), body }), Effects::default());
    }
    assert_eq!(a.state(), State::DataTransfer);

    let cause = Cause::NumberBusy;
    let body = PacketBody::ClearRequest { cause, diagnostic: 7, facilities: Bytes::new() };
    assert_eq!(
        a.goodbye_expired(),
        Effects {
            transmit: vec![Packet { lci: lci(1), body }],
            timers: Timers {
                timer: Some(TimerChange::Start(Duration::from_secs(180))),
                idle: Some(TimerChange::Stop),
                goodbye: Some(TimerChange::Stop),
            },
            indications: vec![],
        }
    );
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
    let confirmed = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ClearConfirmation });
    assert_eq!(confirmed.indications, vec![Indication::Closed(Closed::Timeout)]);
}

#[test]
fn an_acknowledgment_of_part_of_what_a_goodbye_waits_on_starts_its_timer_again() {
    let (mut a, _b) = connected();
    for piece in [b"one", b"two"] {
        let _ = a.send(Bytes::from_static(piece), false);
    }
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), waiting());

    let first = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } });
    assert_eq!(first, waiting());
    let last = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(2) } });
    assert_eq!(last.timers.goodbye, Some(TimerChange::Stop));
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
}

#[test]
fn an_acknowledgment_that_rides_on_data_starts_a_goodbyes_timer_again() {
    let (mut a, _b) = connected();
    for piece in [b"one", b"two"] {
        let _ = a.send(Bytes::from_static(piece), false);
    }
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), waiting());

    assert_eq!(a.on_packet(&data_packet(0, 0)).timers.goodbye, None);
    assert_eq!(a.on_packet(&data_packet(1, 1)).timers.goodbye, GOODBYE_STARTS);
}

#[test]
fn a_far_end_that_acknowledges_only_on_data_and_rejects_now_and_then_is_not_reset() {
    let (mut a, _b) = connected();
    for round in 0..=MODULUS {
        let n = round % MODULUS;
        let sent = Packet {
            lci: lci(1),
            body: PacketBody::Data {
                ns: seq(n),
                nr: seq(n),
                q: false,
                more: false,
                data: Bytes::from_static(b"73"),
            },
        };
        assert_eq!(a.send(Bytes::from_static(b"73"), false).transmit, vec![sent.clone()]);
        let reject = Packet { lci: lci(1), body: PacketBody::Rej { nr: seq(n) } };
        assert_eq!(a.on_packet(&reject).transmit, vec![sent], "reject {round}");
        assert_eq!(a.on_packet(&data_packet(n, (n + 1) % MODULUS)).transmit, vec![]);
    }
    assert_eq!(a.state(), State::DataTransfer);
}

#[test]
fn an_acknowledgment_with_no_goodbye_waiting_starts_no_goodbye_timer() {
    let (mut a, _b) = connected();
    let _ = a.send(Bytes::from_static(b"73"), false);
    let acknowledged = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } });
    assert_eq!(acknowledged, Effects::default());
    assert_eq!(a.goodbye_expired(), Effects::default());
    assert_eq!(a.state(), State::DataTransfer);
}

#[test]
fn a_goodbye_repeated_while_one_waits_does_not_start_its_timer_again() {
    let (mut a, _b) = connected();
    let _ = a.send(Bytes::from_static(b"73"), false);
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), waiting());
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), Effects::default());
}

#[test]
fn the_first_goodbye_is_the_one_that_ends_the_call() {
    let (mut a, _b) = connected();
    let _ = a.send(Bytes::from_static(b"73"), false);
    assert_eq!(a.goodbye(Cause::NumberBusy, 7), waiting());
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), Effects::default());

    let cause = Cause::NumberBusy;
    let body = PacketBody::ClearRequest { cause, diagnostic: 7, facilities: Bytes::new() };
    assert_eq!(a.goodbye_expired().transmit, vec![Packet { lci: lci(1), body }]);
}

#[test]
fn a_reset_that_sends_again_what_a_goodbye_waits_on_does_not_start_its_timer_again() {
    let (mut a, _b) = connected_with(resending());
    let _ = a.send(Bytes::from_static(b"73"), false);
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), waiting());
    let reset = a.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    assert_eq!(reset.timers.goodbye, None);
    assert_eq!(a.state(), State::DataTransfer);
}

#[test]
fn a_call_cleared_while_a_goodbye_waits_stops_the_goodbyes_timer() {
    let (mut a, _b) = connected();
    let _ = a.send(Bytes::from_static(b"73"), false);
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), waiting());
    assert_eq!(a.clear(Cause::DteOriginated, 0).timers.goodbye, Some(TimerChange::Stop));
    assert_eq!(a.goodbye_expired(), Effects::default());
}

#[test]
fn a_goodbye_to_a_far_end_that_acknowledges_nothing_ends_on_the_idle_timer_where_one_is_set() {
    let idle = Duration::from_secs(600);
    let (mut a, _b) = connected_with(Params { idle: Some(idle), ..Params::default() });
    let sent = a.send(Bytes::from_static(b"73"), false);
    assert_eq!(
        sent.timers,
        Timers { timer: None, idle: Some(TimerChange::Start(idle)), goodbye: None }
    );
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), waiting());

    let cause = Cause::DteOriginated;
    let body = PacketBody::ClearRequest { cause, diagnostic: 0, facilities: Bytes::new() };
    assert_eq!(a.idle_expired().transmit, vec![Packet { lci: lci(1), body }]);
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
}

#[test]
fn a_goodbye_with_nothing_owed_clears_at_once() {
    let (mut a, _b) = connected();
    let clearing = a.goodbye(Cause::DteOriginated, 0);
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
    assert!(heard.transmit.is_empty(), "nothing goes while the far end is busy");
    let _ = deliver(&heard, &mut b);
    let free = b.room(true);
    assert_eq!(free.transmit[0].body, PacketBody::Rr { nr: seq(7) });
    let heard = deliver(&free, &mut a);
    assert_eq!(heard.transmit.len(), 2, "the rest goes");
    assert_eq!(a.queued(), 0);
}

#[test]
fn a_frame_out_of_turn_is_not_taken_and_a_bad_nr_resets_the_call() {
    let (_a, mut b) = connected();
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
    assert_eq!(out.indications, vec![INVALID_PS]);
    assert_eq!(b.state(), State::AwaitingResetConfirmation);

    let (mut a, mut b) = connected();
    // An N(R) that acknowledges nothing A sent: reset, confirmed by
    // B, and both are back at zero.
    let bad = Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } };
    let resetting = a.on_packet(&bad);
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
    assert!(matches!(resetting.transmit[0].body, PacketBody::ResetRequest { .. }));
    assert_eq!(resetting.timers.timer, Some(TimerChange::Start(Duration::from_secs(180))));
    let confirmed = deliver(&resetting, &mut b);
    assert_eq!(confirmed.transmit[0].body, PacketBody::ResetConfirmation);
    let _ = deliver(&confirmed, &mut a);
    assert_eq!(a.state(), State::DataTransfer);
    assert_eq!((a.window.vs().value(), a.vr.value(), a.window.va().value()), (0, 0, 0));
}

/// A reset sends again, from zero, what went and was not acknowledged.
#[test]
fn a_reset_sends_again_from_zero_what_was_not_acknowledged() {
    let (mut a, _b) = connected_with(resending());
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.send(Bytes::from_static(b"two"), false);
    let acked = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } });
    assert_eq!(acked.transmit, vec![]);

    let resetting = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!(resetting.transmit, vec![Packet { lci: lci(1), body: RESET_FOR_PR }]);
    assert_eq!(resetting.transmit[0].encode(), [0x10, 0x01, 0x1B, 0x05, 0x02]);
    assert_eq!(a.state(), State::AwaitingResetConfirmation);

    let again = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ResetConfirmation });
    assert_eq!(
        again.transmit,
        vec![Packet {
            lci: lci(1),
            body: PacketBody::Data {
                ns: seq(0),
                nr: seq(0),
                q: false,
                more: false,
                data: Bytes::from_static(b"two")
            }
        }]
    );
    assert_eq!(again.transmit[0].encode(), [0x10, 0x01, 0x00, b't', b'w', b'o']);
    assert_eq!(again.timers.timer, Some(TimerChange::Stop));
    assert_eq!(a.state(), State::DataTransfer);
}

/// The far end's RESET REQUEST in Data Transfer is confirmed, and
/// what was sent and not acknowledged goes again at once, from zero.
#[test]
fn the_far_ends_reset_sends_again_from_zero_what_was_not_acknowledged() {
    let (mut a, _b) = connected_with(Params { idle: Some(Duration::from_secs(60)), ..resending() });
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.send(Bytes::from_static(b"two"), false);
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } });

    let reset = a.on_packet(&Packet {
        lci: lci(1),
        body: PacketBody::ResetRequest { cause: ResetCause::NetworkCongestion, diagnostic: 7 },
    });
    assert_eq!(
        reset,
        Effects {
            transmit: vec![
                Packet { lci: lci(1), body: PacketBody::ResetConfirmation },
                Packet {
                    lci: lci(1),
                    body: PacketBody::Data {
                        ns: seq(0),
                        nr: seq(0),
                        q: false,
                        more: false,
                        data: Bytes::from_static(b"two")
                    }
                },
            ],
            timers: Timers {
                timer: Some(TimerChange::Stop),
                idle: Some(TimerChange::Start(Duration::from_secs(60))),
                goodbye: None,
            },
            indications: vec![Indication::Reset {
                cause: ResetCause::NetworkCongestion,
                diagnostic: 7
            }],
        }
    );
    assert_eq!(a.state(), State::DataTransfer);
}

/// A piece the far end took and had not yet acknowledged when a reset
/// came is sent again from zero and taken again, as Linux's
/// `rose_requeue_frames` has it: X.25 lets a reset lose data in
/// transit, and the requeue trades that loss for a repeat.
#[test]
fn a_reset_repeats_what_the_far_end_took_and_had_not_acknowledged() {
    let (mut a, mut b) = connected_with(resending());
    let sent = a.send(Bytes::from_static(b"one"), false);
    let taken = deliver(&sent, &mut b);
    assert_eq!(
        taken.indications,
        vec![Indication::Data { data: Bytes::from_static(b"one"), qualified: false, more: false }]
    );
    assert!(taken.transmit.is_empty(), "the acknowledgment is held back");

    let resetting = a.on_packet(&on_channel_1(PacketBody::Rr { nr: seq(5) }));
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
    assert_eq!(resetting.indications, vec![INVALID_PR]);
    let confirmed = deliver(&resetting, &mut b);
    let requeued = deliver(&confirmed, &mut a);
    let again = deliver(&requeued, &mut b);
    assert_eq!(
        again.indications,
        vec![Indication::Data { data: Bytes::from_static(b"one"), qualified: false, more: false }]
    );
    assert_eq!(b.state(), State::DataTransfer);
}

#[test]
fn a_reset_by_the_end_that_took_the_data_does_not_repeat_it() {
    let (mut a, mut b) = connected_with(resending());
    let sent = a.send(Bytes::from_static(b"one"), false);
    assert_eq!(deliver(&sent, &mut b).indications.len(), 1);

    let resetting = b.on_packet(&on_channel_1(PacketBody::Rr { nr: seq(5) }));
    let answered = deliver(&resetting, &mut a);
    assert_eq!(answered.transmit, vec![on_channel_1(PacketBody::ResetConfirmation)]);
    assert_eq!(a.state(), State::DataTransfer);
    assert_eq!(deliver(&answered, &mut b).indications, vec![]);
}

/// Our clear, or the far end's, drops what waits and what is out.
#[test]
fn a_clear_either_way_drops_what_waits_and_what_is_out() {
    let one = Params { window: Window::new(1).unwrap(), ..Params::default() };
    let (mut a, _b) = connected_with(one);
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.send(Bytes::from_static(b"two"), false);
    assert_eq!((a.window.outstanding(), a.queued()), (1, 1));
    let _ = a.clear(Cause::DteOriginated, 0);
    assert_eq!((a.window.outstanding(), a.queued()), (0, 0));

    let (mut c, _d) = connected_with(one);
    let _ = c.send(Bytes::from_static(b"one"), false);
    let _ = c.send(Bytes::from_static(b"two"), false);
    let _ = c.on_packet(&Packet {
        lci: lci(1),
        body: PacketBody::ClearRequest {
            cause: Cause::DteOriginated,
            diagnostic: 0,
            facilities: Bytes::new(),
        },
    });
    assert!(c.is_closed());
    assert_eq!((c.window.outstanding(), c.queued()), (0, 0));
}

/// A call sent on to the next alternative asks again on the new
/// channel with the same facilities, T1 afresh, and what the session
/// wrote still waits for CALL ACCEPTED.
#[test]
fn a_call_redirected_asks_again_on_the_new_channel() {
    let (mut a, asked) = Call::request(lci(1), asking(), Params::default());
    let _ = a.send(Bytes::from_static(b"73"), false);
    let again = a.redirect(lci(4), asking());
    assert_eq!(
        again,
        Effects {
            transmit: vec![Packet { lci: lci(4), body: asked.transmit[0].body.clone() }],
            timers: Timers {
                timer: Some(TimerChange::Start(Duration::from_secs(200))),
                idle: None,
                goodbye: None,
            },
            indications: vec![],
        }
    );
    assert_eq!((a.lci(), a.state(), a.queued()), (lci(4), State::AwaitingCallAccepted, 1));

    let (mut b, _) = connected();
    assert_eq!(b.redirect(lci(4), asking()), Effects::default(), "a call up stays where it is");
    assert_eq!(b.lci(), lci(1));
}

#[test]
fn t1_and_then_t3_give_a_call_nobody_answers_up() {
    let (mut a, _) = Call::request(lci(9), asking(), Params::default());
    let cleared = a.timer_expired();
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
    assert!(matches!(cleared.transmit[0].body, PacketBody::ClearRequest { .. }));
    let gone = a.timer_expired();
    assert_eq!(gone.indications, vec![Indication::Closed(Closed::Timeout)]);
    assert!(a.is_closed());
}

/// A call cleared because T1 or T2 ran out has timed out, even when
/// the far end then confirms the clear or crosses it with its own.
#[test]
fn a_clear_on_t1_or_t2_ends_the_call_as_timed_out_when_answered() {
    let confirmation = Packet { lci: lci(1), body: PacketBody::ClearConfirmation };
    let crossing = Packet {
        lci: lci(1),
        body: PacketBody::ClearRequest {
            cause: Cause::NumberBusy,
            diagnostic: 0,
            facilities: Bytes::new(),
        },
    };
    for answer in [&confirmation, &crossing] {
        let (mut a, _) = Call::request(lci(1), asking(), Params::default());
        let _ = a.timer_expired();
        let gone = a.on_packet(answer);
        assert_eq!(
            gone.indications,
            vec![Indication::Closed(Closed::Timeout)],
            "T1, then {answer:?}"
        );

        let (mut b, _) = connected();
        let _ = b.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
        assert_eq!(b.state(), State::AwaitingResetConfirmation);
        let _ = b.timer_expired();
        let gone = b.on_packet(answer);
        assert_eq!(
            gone.indications,
            vec![Indication::Closed(Closed::Timeout)],
            "T2, then {answer:?}"
        );
    }
}

#[test]
fn a_deferred_call_is_taken_or_refused_by_the_session() {
    let mut b = Call::incoming(lci(2), Params::default());
    assert_eq!(b.state(), State::DeferredCallAcceptance);
    let queued = b.send(Bytes::from_static(b"early"), false);
    assert!(queued.transmit.is_empty(), "nothing goes before the call is taken");
    let taken = b.accept();
    assert_eq!(taken.transmit[0].body, PacketBody::CallAccepted);
    assert!(
        matches!(taken.transmit[1].body, PacketBody::Data { ns, .. } if ns.value() == 0),
        "what waited goes with the acceptance"
    );
    assert_eq!(b.state(), State::DataTransfer);

    let mut c = Call::incoming(lci(3), Params::default());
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
    let (mut a, _) = Call::request(lci(3), asking(), Params::default());
    let told = deliver(&refused, &mut a);
    assert_eq!(
        told.indications,
        vec![Indication::Closed(Closed::Refused {
            cause: Cause::AccessBarred,
            diagnostic: 0,
            failed: None
        })]
    );
    let _ = deliver(&told, &mut c);
    assert!(c.is_closed());
}

#[test]
fn an_idle_call_is_cleared_when_asked_for() {
    let params = Params { idle: Some(Duration::from_secs(60)), ..Params::default() };
    let mut b = Call::incoming(lci(4), params);
    let taken = b.accept();
    assert_eq!(taken.timers.idle, Some(TimerChange::Start(Duration::from_secs(60))));
    let cleared = b.idle_expired();
    assert_eq!(b.state(), State::AwaitingClearConfirmation);
    assert_eq!(cleared.timers.idle, Some(TimerChange::Stop));
}

fn far_end_confirms_collisions() -> Params {
    Params { workarounds: Workarounds::CONFIRMS_COLLISIONS, ..Params::default() }
}

fn call_whose_clears_crossed(params: Params) -> (Call, Effects) {
    let (mut a, _b) = connected_with(params);
    let _ = a.clear(Cause::DteOriginated, 0);
    let crossed = a.on_packet(&Packet {
        lci: lci(1),
        body: PacketBody::ClearRequest {
            cause: Cause::NumberBusy,
            diagnostic: 0,
            facilities: Bytes::new(),
        },
    });
    (a, crossed)
}

#[test]
fn a_clear_crossing_ours_ends_the_call_with_nothing_sent_and_frees_its_channel() {
    let (a, crossed) = call_whose_clears_crossed(Params::default());
    assert_eq!(
        crossed,
        Effects {
            transmit: vec![],
            timers: Timers {
                timer: Some(TimerChange::Stop),
                idle: Some(TimerChange::Stop),
                goodbye: None,
            },
            indications: vec![Indication::Closed(CLEARED)],
        }
    );
    assert!(a.is_closed());
    assert!(!a.holds_its_channel());
}

#[test]
fn a_clear_confirmation_after_clears_that_crossed_is_cleared_as_invalid_for_state_p1() {
    let (mut a, _) = call_whose_clears_crossed(Params::default());
    let answered = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ClearConfirmation });
    assert_eq!(answered, Effects { indications: vec![], ..cleared_for_fault(20) });
    assert_eq!(answered.transmit[0].encode(), [0x10, 0x01, 0x13, 0x13, 0x14]);
}

#[test]
fn a_clear_crossing_ours_leaves_t3_running_with_confirms_collisions() {
    let (a, crossed) = call_whose_clears_crossed(far_end_confirms_collisions());
    assert_eq!(
        crossed,
        Effects {
            transmit: vec![],
            timers: Timers { timer: None, idle: Some(TimerChange::Stop), goodbye: None },
            indications: vec![Indication::Closed(CLEARED)],
        }
    );
    assert!(a.is_closed());
    assert!(a.may_be_confirmed_late());
}

#[test]
fn one_clear_confirmation_after_clears_that_crossed_is_discarded_with_confirms_collisions() {
    let confirmation = Packet { lci: lci(1), body: PacketBody::ClearConfirmation };
    let (mut a, _) = call_whose_clears_crossed(far_end_confirms_collisions());
    let timers = Timers { timer: Some(TimerChange::Stop), ..Timers::default() };
    assert_eq!(a.on_packet(&confirmation), Effects { timers, ..Effects::default() });
    assert!(!a.may_be_confirmed_late());

    let answered = a.on_packet(&confirmation);
    assert_eq!(answered.transmit[0].encode(), [0x10, 0x01, 0x13, 0x13, 0x14]);
}

#[test]
fn t3_ends_the_wait_for_a_confirmation_after_clears_that_crossed() {
    let (mut a, _) = call_whose_clears_crossed(far_end_confirms_collisions());
    assert_eq!(a.timer_expired(), Effects::default());
    assert!(!a.may_be_confirmed_late());
}

#[test]
fn a_refused_call_says_where_it_failed_and_has_nobody_to_tell_when_its_clear_is_confirmed() {
    let here = Failed { call: id("NJ7P-3"), address: "3100123456".parse::<Address>().unwrap() };
    let params = Params { cleared_at: Some(here), ..Params::default() };
    let (mut call, refused) = Call::refused(lci(5), Cause::NotObtainable, 120, params);
    let clear = PacketBody::ClearRequest {
        cause: Cause::NotObtainable,
        diagnostic: 120,
        facilities: here.encode().into(),
    };
    let t3 = Some(TimerChange::Start(Duration::from_secs(180)));
    let idle = Some(TimerChange::Stop);
    assert_eq!(
        refused,
        Effects {
            transmit: vec![Packet { lci: lci(5), body: clear }],
            timers: Timers { timer: t3, idle, goodbye: None },
            indications: vec![],
        }
    );
    assert_eq!(call.state(), State::AwaitingClearConfirmation);
    assert!(call.holds_its_channel());

    let confirmed = call.on_packet(&Packet { lci: lci(5), body: PacketBody::ClearConfirmation });
    let timers = Timers { timer: Some(TimerChange::Stop), idle, goodbye: None };
    assert_eq!(confirmed, Effects { timers, ..Effects::default() });
    assert!(!call.holds_its_channel());
}

#[test]
fn a_free_channel_confirms_a_clear_and_stays_free() {
    let mut channel = Call::free(lci(9), Params::default());
    assert!(!channel.holds_its_channel());
    let clear = PacketBody::ClearRequest {
        cause: Cause::DteOriginated,
        diagnostic: 0,
        facilities: Bytes::new(),
    };
    let confirmed = channel.on_packet(&Packet { lci: lci(9), body: clear });
    let transmit = vec![Packet { lci: lci(9), body: PacketBody::ClearConfirmation }];
    assert_eq!(confirmed, Effects { transmit, ..Effects::default() });
    assert!(!channel.holds_its_channel());
}

#[test]
fn a_call_whose_clears_crossed_holds_its_channel_until_t3_runs_out() {
    let (mut a, _) = call_whose_clears_crossed(far_end_confirms_collisions());
    assert!(a.holds_its_channel());
    let _ = a.timer_expired();
    assert!(!a.holds_its_channel());
}

/// The far end's clear while our reset waits is confirmed and ends
/// the call with its cause.
#[test]
fn the_far_ends_clear_during_our_reset_ends_the_call() {
    let (mut a, _b) = connected();
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
    let cleared = a.on_packet(&Packet {
        lci: lci(1),
        body: PacketBody::ClearRequest {
            cause: Cause::NetworkCongestion,
            diagnostic: 0x21,
            facilities: Bytes::new(),
        },
    });
    assert_eq!(
        cleared,
        Effects {
            transmit: vec![Packet { lci: lci(1), body: PacketBody::ClearConfirmation }],
            timers: Timers {
                timer: Some(TimerChange::Stop),
                idle: Some(TimerChange::Stop),
                goodbye: None
            },
            indications: vec![Indication::Closed(Closed::Peer {
                cause: Cause::NetworkCongestion,
                diagnostic: 0x21,
                failed: None,
            })],
        }
    );
    assert_eq!(cleared.transmit[0].encode(), [0x10, 0x01, 0x17]);
    assert!(a.is_closed());
}

#[test]
fn a_reset_crossing_ours_completes_it_with_nothing_sent() {
    let (mut a, _b) =
        connected_with(Params { idle: Some(Duration::from_secs(60)), ..Params::default() });
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
    let crossed = a.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    assert_eq!(
        crossed,
        Effects {
            transmit: vec![],
            timers: Timers {
                timer: Some(TimerChange::Stop),
                idle: Some(TimerChange::Start(Duration::from_secs(60))),
                goodbye: None,
            },
            indications: vec![],
        }
    );
    assert_eq!(a.state(), State::DataTransfer);
}

fn call_whose_resets_crossed(params: Params) -> Call {
    let mut call = awaiting_reset_confirmation_with(params);
    let _ = call.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    call
}

#[test]
fn a_reset_confirmation_after_resets_that_crossed_resets_the_call() {
    let mut call = call_whose_resets_crossed(Params::default());
    let answered = call.on_packet(&on_channel_1(PacketBody::ResetConfirmation));
    assert_eq!(answered, reset_for_fault(27));
    assert_eq!(answered.transmit[0].encode(), [0x10, 0x01, 0x1B, 0x05, 0x1B]);
}

#[test]
fn one_reset_confirmation_after_resets_that_crossed_is_discarded_with_confirms_collisions() {
    let mut call = call_whose_resets_crossed(far_end_confirms_collisions());
    let confirmation = on_channel_1(PacketBody::ResetConfirmation);
    assert_eq!(call.on_packet(&confirmation), Effects::default());
    assert_eq!(call.state(), State::DataTransfer);
    assert_eq!(call.on_packet(&confirmation), reset_for_fault(27));
}

#[test]
fn a_reset_confirmation_after_anything_else_since_resets_crossed_resets_the_call() {
    let mut call = call_whose_resets_crossed(far_end_confirms_collisions());
    assert_eq!(call.on_packet(&data_packet(0, 0)).indications.len(), 1);
    let confirmation = on_channel_1(PacketBody::ResetConfirmation);
    let mut expected = reset_for_fault(27);
    expected.transmit.insert(0, on_channel_1(PacketBody::Rr { nr: seq(1) }));
    assert_eq!(call.on_packet(&confirmation), expected);
}

/// A call already clearing, or gone, is not cleared again.
#[test]
fn a_clear_on_a_call_clearing_or_gone_does_nothing() {
    let (mut a, _b) = connected();
    let _ = a.clear(Cause::DteOriginated, 0);
    assert_eq!(a.clear(Cause::AccessBarred, 0), Effects::default());
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), Effects::default());
    assert_eq!(a.state(), State::AwaitingClearConfirmation);

    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ClearConfirmation });
    assert_eq!(a.clear(Cause::AccessBarred, 0), Effects::default());
    assert_eq!(a.idle_expired(), Effects::default());
    assert_eq!(a.state(), State::Ready);
}

/// Why a call closed, as the log line gives it.
#[test]
fn why_a_call_closed_reads_as_text() {
    assert_eq!(
        Closed::Refused { cause: Cause::AccessBarred, diagnostic: 0, failed: None }.to_string(),
        "refused (AccessBarred, diagnostic 0)"
    );
    assert_eq!(
        Closed::Peer { cause: Cause::NetworkCongestion, diagnostic: 33, failed: None }.to_string(),
        "cleared by the far end (NetworkCongestion, diagnostic 33)"
    );
    assert_eq!(CLEARED.to_string(), "cleared (DteOriginated, diagnostic 0)");
    assert_eq!(
        Closed::Fault { diagnostic: 23 }.to_string(),
        "cleared for a procedure error of the far end's (diagnostic 23)"
    );
    assert_eq!(Closed::Timeout.to_string(), "timed out");
    assert_eq!(Closed::Idle.to_string(), "idle");
}

/// The far end hears of our room only when it changes, and only in
/// Data Transfer.
#[test]
fn room_speaks_only_when_it_changes_and_only_in_data_transfer() {
    let (_a, mut b) = connected();
    assert_eq!(b.room(true), Effects::default());
    let busy = b.room(false);
    assert_eq!(
        busy,
        Effects {
            transmit: vec![Packet { lci: lci(1), body: PacketBody::Rnr { nr: seq(0) } }],
            timers: Timers { timer: Some(TimerChange::Stop), idle: None, goodbye: None },
            indications: vec![],
        }
    );
    assert_eq!(busy.transmit[0].encode(), [0x10, 0x01, 0x05]);
    assert_eq!(b.room(false), Effects::default());

    let mut c = Call::incoming(lci(2), Params::default());
    assert_eq!(c.room(false), Effects::default());
}

/// Nothing is queued on a call clearing or gone.
#[test]
fn nothing_is_queued_on_a_call_clearing_or_gone() {
    let (mut a, _b) = connected();
    let _ = a.clear(Cause::DteOriginated, 0);
    assert_eq!(a.send(Bytes::from_static(b"late"), false), Effects::default());
    assert_eq!(a.queued(), 0);

    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ClearConfirmation });
    assert!(a.is_closed());
    assert_eq!(a.send(Bytes::from_static(b"later"), false), Effects::default());
    assert_eq!(a.queued(), 0);
}

// --- two calls over their link ---

mod paired {
    use super::*;
    use crate::tests::strategy;
    use proptest::prelude::*;

    /// What the schedule does next; `true` names A, `false` B.
    #[derive(Debug, Clone)]
    enum Step {
        /// That end's session writes its next piece.
        Write(bool),
        /// The oldest packet in flight to that end arrives.
        Deliver(bool),
        /// That end's hold-back runs out, if running.  T1, T2 and T3 run
        /// out only on a far end minutes silent, which a link that loses
        /// nothing does not make.
        Expire(bool),
        /// That end's session has room, or has none.
        Room(bool, bool),
        /// B's session takes a call it deferred.
        Accept,
        Interrupt(bool),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            3 => any::<bool>().prop_map(Step::Write),
            6 => any::<bool>().prop_map(Step::Deliver),
            1 => any::<bool>().prop_map(Step::Expire),
            1 => (any::<bool>(), any::<bool>()).prop_map(|(at_a, room)| Step::Room(at_a, room)),
            1 => Just(Step::Accept),
            1 => any::<bool>().prop_map(Step::Interrupt),
        ]
    }

    /// One end: its call, whether its timer runs, what its session
    /// wrote, what it was handed, and how its call ended.
    struct End {
        call: Call,
        timing: bool,
        written: Vec<u32>,
        delivered: Vec<u32>,
        interrupted: Vec<u32>,
        interrupts: Vec<u32>,
        closed: Option<Closed>,
    }

    impl End {
        fn new(call: Call) -> Self {
            Self {
                call,
                timing: false,
                written: Vec::new(),
                delivered: Vec::new(),
                interrupted: Vec::new(),
                interrupts: Vec::new(),
                closed: None,
            }
        }

        fn holding(&self) -> bool {
            self.timing && self.call.state() == State::DataTransfer
        }

        fn take_hold(&mut self) -> bool {
            self.call.state() == State::DataTransfer && std::mem::take(&mut self.timing)
        }

        fn act(&mut self, act: impl FnOnce(&mut Call) -> Effects) -> Vec<Packet> {
            let effects = act(&mut self.call);
            if let Some(change) = effects.timers.timer {
                self.timing = matches!(change, TimerChange::Start(_));
            }
            for indication in effects.indications {
                self.told(indication);
            }
            let mut transmit = effects.transmit;
            transmit.extend(self.call.confirm_interrupt().transmit);
            transmit
        }

        fn told(&mut self, indication: Indication) {
            match indication {
                Indication::Data { data, .. } => self
                    .delivered
                    .push(u32::from_be_bytes(data[..].try_into().expect("four bytes"))),
                Indication::Interrupt(data) => self
                    .interrupts
                    .push(u32::from_be_bytes(data.as_bytes().try_into().expect("four bytes"))),
                Indication::Closed(why) => self.closed = Some(why),
                Indication::Connected
                | Indication::Reset { .. }
                | Indication::InterruptConfirmed => {}
            }
        }
    }

    /// A placing a call to B, each end's packets in flight to the
    /// other in order, as the AX.25 link below them keeps them.  B's
    /// call exists once A's CALL REQUEST reaches it.
    struct Pair {
        params: Params,
        defer: bool,
        a: End,
        b: Option<End>,
        to_a: VecDeque<Packet>,
        to_b: VecDeque<Packet>,
        next: u32,
    }

    impl Pair {
        fn new(window: u8, defer: bool) -> Self {
            let params =
                Params { window: Window::new(window).expect("one to seven"), ..Params::default() };
            let (call, effects) = Call::request(lci(1), asking(), params);
            let mut a = End::new(call);
            a.timing = true;
            Self {
                params,
                defer,
                a,
                b: None,
                to_a: VecDeque::new(),
                to_b: effects.transmit.into(),
                next: 0,
            }
        }

        /// Hand the end `at_a` names `act`, if it exists, and put what
        /// it sends in flight to the other.  A reliable link never
        /// gives either end cause to reset or clear the call.
        fn act(
            &mut self,
            at_a: bool,
            act: impl FnOnce(&mut Call) -> Effects,
        ) -> Result<(), TestCaseError> {
            let (end, air) = if at_a {
                (Some(&mut self.a), &mut self.to_b)
            } else {
                (self.b.as_mut(), &mut self.to_a)
            };
            let Some(end) = end else {
                return Ok(());
            };
            for packet in end.act(act) {
                prop_assert!(
                    !matches!(
                        packet.body,
                        PacketBody::ResetRequest { .. } | PacketBody::ClearRequest { .. }
                    ),
                    "{:?}",
                    packet.body
                );
                air.push_back(packet);
            }
            Ok(())
        }

        fn end(&mut self, at_a: bool) -> Option<&mut End> {
            if at_a { Some(&mut self.a) } else { self.b.as_mut() }
        }

        /// The CALL REQUEST reaching B: its call, taken at once or
        /// deferred.
        fn answer(&mut self, request: &Packet) -> Result<(), TestCaseError> {
            prop_assert_eq!(&request.body, &PacketBody::from(asking()));
            self.b = Some(End::new(Call::incoming(request.lci, self.params)));
            if self.defer { Ok(()) } else { self.act(false, Call::accept) }
        }

        fn step(&mut self, step: &Step) -> Result<(), TestCaseError> {
            match *step {
                Step::Write(at_a) => self.write(at_a),
                Step::Deliver(to_a) => self.deliver(to_a),
                Step::Expire(at_a) => self.expire(at_a),
                Step::Room(at_a, has_room) => self.act(at_a, |c| c.room(has_room)),
                Step::Accept => self.act(false, Call::accept),
                Step::Interrupt(at_a) => self.interrupt(at_a),
            }
        }

        fn expire(&mut self, at_a: bool) -> Result<(), TestCaseError> {
            if self.end(at_a).is_some_and(End::take_hold) {
                self.act(at_a, Call::timer_expired)
            } else {
                Ok(())
            }
        }

        fn interrupt(&mut self, at_a: bool) -> Result<(), TestCaseError> {
            let n = self.next;
            let Some(end) = self.end(at_a) else {
                return Ok(());
            };
            let data = Bytes::copy_from_slice(&n.to_be_bytes());
            let data = InterruptData::new(data).expect("four octets");
            let Ok(effects) = end.call.interrupt(data) else {
                return Ok(());
            };
            end.interrupted.push(n);
            self.next += 1;
            self.act(at_a, |_| effects)
        }

        fn write(&mut self, at_a: bool) -> Result<(), TestCaseError> {
            let n = self.next;
            let Some(end) = self.end(at_a) else {
                return Ok(());
            };
            end.written.push(n);
            self.next += 1;
            let piece = Bytes::copy_from_slice(&n.to_be_bytes());
            self.act(at_a, |c| c.send(piece, false))
        }

        fn deliver(&mut self, to_a: bool) -> Result<(), TestCaseError> {
            let air = if to_a { &mut self.to_a } else { &mut self.to_b };
            match air.pop_front() {
                Some(packet) if !to_a && self.b.is_none() => self.answer(&packet),
                Some(packet) => self.act(to_a, |c| c.on_packet(&packet)),
                None => Ok(()),
            }
        }

        /// Pass everything in flight, B taking the call if it deferred
        /// it, and end the timers that hold acknowledgments back,
        /// until nothing is left to do.
        fn settle(&mut self) -> Result<(), TestCaseError> {
            for _ in 0..10_000 {
                let Some(next) = self.pending() else {
                    return Ok(());
                };
                self.step(&next)?;
            }
            panic!("the link never went quiet");
        }

        fn pending(&self) -> Option<Step> {
            if !self.to_b.is_empty() {
                return Some(Step::Deliver(false));
            }
            if !self.to_a.is_empty() {
                return Some(Step::Deliver(true));
            }
            let b = self.b.as_ref();
            if b.is_some_and(|b| b.call.state() == State::DeferredCallAcceptance) {
                return Some(Step::Accept);
            }
            if self.a.holding() {
                return Some(Step::Expire(true));
            }
            b.is_some_and(End::holding).then_some(Step::Expire(false))
        }

        /// What each end has been handed is what the other has written
        /// so far, in order.
        fn check(&self) -> Result<(), TestCaseError> {
            let Some(b) = &self.b else {
                return Ok(());
            };
            prop_assert_eq!(&b.delivered[..], &self.a.written[..b.delivered.len()]);
            prop_assert_eq!(&self.a.delivered[..], &b.written[..self.a.delivered.len()]);
            prop_assert_eq!(&b.interrupts[..], &self.a.interrupted[..b.interrupts.len()]);
            prop_assert_eq!(&self.a.interrupts[..], &b.interrupted[..self.a.interrupts.len()]);
            Ok(())
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

        /// A calls B over a link that loses nothing, and random
        /// schedules of writes, deliveries, timer expiries, room and
        /// B's acceptance run while the call is set up and used: each
        /// end hands its session exactly what the other wrote so far,
        /// in order, and neither resets or clears the call.  Once both
        /// have room and the link is left to run, everything written
        /// has arrived; A's goodbye then clears the call at both ends.
        #[test]
        fn a_call_set_up_used_and_cleared_delivers_what_was_written_in_order(
            steps in prop::collection::vec(step(), 0..120),
            window in 1u8..=7,
            defer in any::<bool>(),
        ) {
            let mut pair = Pair::new(window, defer);
            for step in &steps {
                pair.step(step)?;
                pair.check()?;
            }
            pair.step(&Step::Room(true, true))?;
            pair.step(&Step::Room(false, true))?;
            pair.settle()?;
            let b = pair.b.as_ref().expect("B answered");
            prop_assert_eq!(&b.delivered, &pair.a.written);
            prop_assert_eq!(&pair.a.delivered, &b.written);
            prop_assert_eq!(&b.interrupts, &pair.a.interrupted);
            prop_assert_eq!(&pair.a.interrupts, &b.interrupted);
            prop_assert_eq!(pair.a.call.state(), State::DataTransfer);
            prop_assert_eq!(b.call.state(), State::DataTransfer);

            let goodbye = pair.a.act(|call| call.goodbye(Cause::DteOriginated, 0));
            pair.to_b.extend(goodbye);
            pair.settle()?;
            let b = pair.b.as_ref().expect("B answered");
            prop_assert_eq!(pair.a.closed, Some(CLEARED));
            prop_assert_eq!(
                b.closed,
                Some(Closed::Peer { cause: Cause::DteOriginated, diagnostic: 0, failed: None })
            );
            prop_assert!(pair.a.call.is_closed() && b.call.is_closed());
        }
    }
}

fn data_packet(ns: u8, nr: u8) -> Packet {
    Packet {
        lci: lci(1),
        body: PacketBody::Data {
            ns: seq(ns),
            nr: seq(nr),
            q: false,
            more: false,
            data: Bytes::from_static(b"x"),
        },
    }
}

#[test]
fn a_call_request_names_who_is_called_and_who_calls() {
    let (_call, asked) = Call::request(lci(1), asking(), Params::default());
    let expected = PacketBody::CallRequest {
        dest: "2080931214".parse::<Address>().unwrap(),
        src: "2080123456".parse::<Address>().unwrap(),
        facilities: facilities().encode().into(),
    };
    assert_eq!(asked.transmit, vec![Packet { lci: lci(1), body: expected }]);
}

#[test]
fn data_whose_n_r_acknowledges_nothing_sent_resets_the_call() {
    let (mut a, _b) = connected();
    let resetting = a.on_packet(&data_packet(0, 5));
    assert_eq!(
        resetting,
        Effects {
            transmit: vec![Packet { lci: lci(1), body: RESET_FOR_PR }],
            timers: Timers {
                timer: Some(TimerChange::Start(Duration::from_secs(180))),
                idle: Some(TimerChange::Stop),
                goodbye: None,
            },
            indications: vec![INVALID_PR],
        }
    );
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
}

fn on_channel_1(body: PacketBody) -> Packet {
    Packet { lci: lci(1), body }
}

fn awaiting_reset_confirmation() -> Call {
    awaiting_reset_confirmation_with(Params::default())
}

fn awaiting_reset_confirmation_with(params: Params) -> Call {
    let (mut call, _) = connected_with(params);
    let _ = call.on_packet(&on_channel_1(PacketBody::Rr { nr: seq(5) }));
    assert_eq!(call.state(), State::AwaitingResetConfirmation);
    call
}

fn cleared_for_fault(diagnostic: u8) -> Effects {
    let cause = Cause::LocalProcedure;
    let facilities = Bytes::new();
    Effects {
        transmit: vec![on_channel_1(PacketBody::ClearRequest { cause, diagnostic, facilities })],
        timers: Timers {
            timer: Some(TimerChange::Start(Duration::from_secs(180))),
            idle: Some(TimerChange::Stop),
            goodbye: None,
        },
        indications: vec![Indication::Closed(Closed::Fault { diagnostic })],
    }
}

fn reset_for_fault(diagnostic: u8) -> Effects {
    let cause = ResetCause::LocalProcedure;
    Effects {
        transmit: vec![on_channel_1(PacketBody::ResetRequest { cause, diagnostic })],
        timers: Timers {
            timer: Some(TimerChange::Start(Duration::from_secs(180))),
            idle: Some(TimerChange::Stop),
            goodbye: None,
        },
        indications: vec![Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic }],
    }
}

#[test]
fn data_before_our_call_is_accepted_clears_it_with_diagnostic_22() {
    let (mut call, _) = Call::request(lci(1), asking(), Params::default());
    let cleared = call.on_packet(&data_packet(0, 0));
    assert_eq!(cleared, cleared_for_fault(22));
    assert_eq!(cleared.transmit[0].encode(), [0x10, 0x01, 0x13, 0x13, 0x16]);
    assert_eq!(call.state(), State::AwaitingClearConfirmation);
}

#[test]
fn data_before_the_session_takes_a_call_clears_it_with_diagnostic_21() {
    let mut call = Call::incoming(lci(1), Params::default());
    assert_eq!(call.on_packet(&data_packet(0, 0)), cleared_for_fault(21));
    assert_eq!(call.state(), State::AwaitingClearConfirmation);
}

#[test]
fn a_call_accepted_on_a_call_already_up_clears_it_with_diagnostic_23() {
    let (mut call, _) = connected();
    let accepted = on_channel_1(PacketBody::CallAccepted);
    assert_eq!(call.on_packet(&accepted), cleared_for_fault(23));
    assert_eq!(call.state(), State::AwaitingClearConfirmation);
}

#[test]
fn a_clear_confirmation_we_did_not_ask_for_clears_the_call_with_diagnostic_23() {
    let confirmation = on_channel_1(PacketBody::ClearConfirmation);
    let (mut call, _) = connected();
    assert_eq!(call.on_packet(&confirmation), cleared_for_fault(23));

    let mut resetting = awaiting_reset_confirmation();
    assert_eq!(resetting.on_packet(&confirmation), cleared_for_fault(23));
}

#[test]
fn a_call_cleared_for_a_fault_is_over_for_its_session_before_the_clear_is_confirmed() {
    let (mut call, _) = connected();
    let _ = call.on_packet(&on_channel_1(PacketBody::CallAccepted));
    let confirmed = call.on_packet(&on_channel_1(PacketBody::ClearConfirmation));
    let stop = Some(TimerChange::Stop);
    let timers = Timers { timer: stop, idle: stop, goodbye: None };
    assert_eq!(confirmed, Effects { timers, ..Effects::default() });
    assert!(call.is_closed());
}

#[test]
fn a_call_cleared_for_a_fault_says_where_it_failed() {
    let here = Failed { call: id("NJ7P-3"), address: "2043651001".parse().unwrap() };
    let (mut call, _) = connected_with(Params { cleared_at: Some(here), ..Params::default() });
    let cleared = call.on_packet(&on_channel_1(PacketBody::CallAccepted));
    let PacketBody::ClearRequest { facilities, .. } = &cleared.transmit[0].body else {
        panic!("a CLEAR REQUEST");
    };
    assert_eq!(Failed::parse(facilities), Ok(Some(here)));
}

#[test]
fn a_reset_confirmation_we_did_not_ask_for_resets_the_call_with_diagnostic_27() {
    let (mut call, _) = connected();
    let resetting = call.on_packet(&on_channel_1(PacketBody::ResetConfirmation));
    assert_eq!(resetting, reset_for_fault(27));
    assert_eq!(resetting.transmit[0].encode(), [0x10, 0x01, 0x1B, 0x05, 0x1B]);
    assert_eq!(call.state(), State::AwaitingResetConfirmation);
}

#[test]
fn a_restart_packet_on_a_calls_channel_resets_the_call_with_diagnostic_41() {
    let (mut call, _) = connected();
    let restarted = on_channel_1(PacketBody::RestartConfirmation);
    assert_eq!(call.on_packet(&restarted), reset_for_fault(41));

    let (mut asking, _) = Call::request(lci(1), asking(), Params::default());
    assert_eq!(asking.on_packet(&restarted), cleared_for_fault(41));
}

#[test]
fn data_while_our_reset_or_our_clear_is_not_confirmed_is_discarded() {
    let mut resetting = awaiting_reset_confirmation();
    assert_eq!(resetting.on_packet(&data_packet(0, 0)), Effects::default());
    assert_eq!(resetting.state(), State::AwaitingResetConfirmation);

    let (mut clearing, _) = connected();
    let _ = clearing.clear(Cause::DteOriginated, 0);
    assert_eq!(clearing.on_packet(&data_packet(0, 0)), Effects::default());
    assert_eq!(clearing.state(), State::AwaitingClearConfirmation);
}

fn gone() -> Call {
    let (mut call, _) = connected();
    let _ = call.clear(Cause::DteOriginated, 0);
    let _ = call.on_packet(&on_channel_1(PacketBody::ClearConfirmation));
    assert_eq!(call.state(), State::Ready);
    call
}

#[test]
fn data_on_a_free_channel_is_answered_with_a_clear_of_diagnostic_20_and_there_is_no_one_to_tell() {
    let mut free = gone();
    let answered = free.on_packet(&data_packet(0, 0));
    assert_eq!(answered, Effects { indications: vec![], ..cleared_for_fault(20) });
    assert_eq!(free.state(), State::AwaitingClearConfirmation);
    let confirmed = free.on_packet(&on_channel_1(PacketBody::ClearConfirmation));
    assert_eq!((confirmed.transmit, confirmed.indications), (vec![], vec![]));
    assert_eq!(free.state(), State::Ready);
}

#[test]
fn a_clear_on_a_free_channel_is_confirmed_and_the_channel_is_still_free() {
    let mut free = gone();
    let clear = on_channel_1(PacketBody::ClearRequest {
        cause: Cause::DteOriginated,
        diagnostic: 0,
        facilities: Bytes::new(),
    });
    assert_eq!(
        free.on_packet(&clear),
        Effects {
            transmit: vec![on_channel_1(PacketBody::ClearConfirmation)],
            ..Effects::default()
        }
    );
    assert_eq!(free.state(), State::Ready);
}

#[test]
fn a_packet_that_cannot_be_read_before_our_call_is_accepted_clears_it() {
    for (unreadable, diagnostic) in [
        (Unreadable::Unidentifiable, 33),
        (Unreadable::NoType, 38),
        (Unreadable::DeliveryConfirmation, 22),
        (Unreadable::InterruptTooShort, 22),
        (Unreadable::InterruptTooLong, 22),
    ] {
        let (mut call, _) = Call::request(lci(1), asking(), Params::default());
        assert_eq!(call.on_unreadable(unreadable), cleared_for_fault(diagnostic));
    }
}

#[test]
fn a_call_request_that_cannot_be_read_on_a_free_channel_is_refused_as_a_call_is() {
    let here = Failed { call: id("NJ7P-3"), address: "3100123456".parse::<Address>().unwrap() };
    let params = Params { cleared_at: Some(here), ..Params::default() };
    let mut free = Call::free(lci(1), params);
    let clear = PacketBody::ClearRequest {
        cause: Cause::LocalProcedure,
        diagnostic: 67,
        facilities: here.encode().into(),
    };
    let refused = Effects {
        transmit: vec![on_channel_1(clear)],
        timers: Timers {
            timer: Some(TimerChange::Start(Duration::from_secs(180))),
            idle: Some(TimerChange::Stop),
            goodbye: None,
        },
        indications: vec![],
    };
    assert_eq!(free.on_unreadable(Unreadable::CallRequest { diagnostic: 67 }), refused);
    assert_eq!(free.state(), State::AwaitingClearConfirmation);
}

#[test]
fn a_timer_on_a_call_gone_or_not_yet_taken_does_nothing() {
    let mut deferred = Call::incoming(lci(2), Params::default());
    assert_eq!(deferred.timer_expired(), Effects::default());
    assert_eq!(deferred.state(), State::DeferredCallAcceptance);

    let (mut a, _b) = connected();
    let _ = a.clear(Cause::DteOriginated, 0);
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ClearConfirmation });
    assert_eq!(a.timer_expired(), Effects::default());
    assert_eq!(a.state(), State::Ready);
}

#[test]
fn the_far_ends_clear_before_the_session_takes_the_call_ends_it() {
    let mut b = Call::incoming(lci(2), Params::default());
    let cleared = b.on_packet(&Packet {
        lci: lci(2),
        body: PacketBody::ClearRequest {
            cause: Cause::NetworkCongestion,
            diagnostic: 0x21,
            facilities: Bytes::new(),
        },
    });
    assert_eq!(
        cleared,
        Effects {
            transmit: vec![Packet { lci: lci(2), body: PacketBody::ClearConfirmation }],
            timers: Timers {
                timer: Some(TimerChange::Stop),
                idle: Some(TimerChange::Stop),
                goodbye: None
            },
            indications: vec![Indication::Closed(Closed::Peer {
                cause: Cause::NetworkCongestion,
                diagnostic: 0x21,
                failed: None,
            })],
        }
    );
    assert!(b.is_closed());
}

#[test]
fn data_out_of_sequence_is_acknowledged_and_resets_the_call() {
    let (_a, mut b) = connected();
    let taken = b.on_packet(&data_packet(0, 0));
    assert_eq!(taken.transmit, vec![]);
    let resetting = b.on_packet(&data_packet(2, 0));
    assert_eq!(
        resetting,
        Effects {
            transmit: vec![
                Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } },
                Packet { lci: lci(1), body: RESET_FOR_PS },
            ],
            timers: Timers {
                timer: Some(TimerChange::Start(Duration::from_secs(180))),
                idle: Some(TimerChange::Stop),
                goodbye: None,
            },
            indications: vec![INVALID_PS],
        }
    );
    assert_eq!(b.state(), State::AwaitingResetConfirmation);
}

#[test]
fn data_from_a_far_end_that_said_rnr_does_not_end_its_rnr() {
    let (mut a, _b) = connected();
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rnr { nr: seq(0) } });
    assert_eq!(a.send(Bytes::from_static(b"one"), false).transmit, vec![]);
    let data = a.on_packet(&data_packet(0, 0));
    assert_eq!(data.transmit, vec![], "the far end has no room yet");
    assert_eq!(data.timers.timer, Some(TimerChange::Start(Duration::from_secs(5))));
    assert_eq!(
        data.indications,
        vec![Indication::Data { data: Bytes::from_static(b"x"), qualified: false, more: false }]
    );
    let room = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(0) } });
    let sent: Vec<_> = room.transmit.iter().map(Packet::encode).collect();
    assert_eq!(sent, vec![vec![0x10, 0x01, 0x20, b'o', b'n', b'e']]);
}

#[test]
fn data_out_of_sequence_while_the_session_has_no_room_is_answered_rnr() {
    let (_a, mut b) = connected();
    let _ = b.on_packet(&data_packet(0, 0));
    let _ = b.room(false);
    let resetting = b.on_packet(&data_packet(2, 0));
    assert_eq!(
        resetting.transmit,
        vec![
            Packet { lci: lci(1), body: PacketBody::Rnr { nr: seq(1) } },
            Packet { lci: lci(1), body: RESET_FOR_PS },
        ]
    );
}

#[test]
fn a_piece_lost_on_the_way_is_sent_again_and_every_piece_arrives_once_in_order() {
    let (mut a, mut b) = connected_with(resending());
    let pieces: [&'static [u8]; 6] = [b"d0", b"d1", b"d2", b"d3", b"d4", b"d5"];
    let mut sent = Effects::default();
    for piece in pieces {
        sent.transmit.extend(a.send(Bytes::from_static(piece), false).transmit);
    }
    let lost = sent.transmit.remove(2);
    assert!(matches!(lost.body, PacketBody::Data { ns, .. } if ns == seq(2)));

    let mut to_a = deliver(&sent, &mut b);
    let mut heard = std::mem::take(&mut to_a.indications);
    while !to_a.transmit.is_empty() {
        let to_b = deliver(&to_a, &mut a);
        to_a = deliver(&to_b, &mut b);
        heard.append(&mut to_a.indications);
    }
    let mut wanted: Vec<Indication> = pieces
        .iter()
        .map(|piece| Indication::Data {
            data: Bytes::from_static(piece),
            qualified: false,
            more: false,
        })
        .collect();
    wanted.insert(2, INVALID_PS);
    assert_eq!(heard, wanted);
    assert_eq!((a.state(), b.state()), (State::DataTransfer, State::DataTransfer));
}

#[test]
fn a_far_end_that_ignores_rnr_is_taken_up_to_a_limit_and_then_cleared() {
    let (_a, mut b) = connected();
    let _ = b.room(false);
    for n in 0..127 {
        let taken = b.on_packet(&data_packet(n % 8, 0));
        assert_eq!(taken.indications.len(), 1, "packet {n}");
    }
    let cleared = b.on_packet(&data_packet(127 % 8, 0));
    assert_eq!(
        cleared,
        Effects {
            transmit: vec![Packet {
                lci: lci(1),
                body: PacketBody::ClearRequest {
                    cause: Cause::NetworkCongestion,
                    diagnostic: 0,
                    facilities: Bytes::new(),
                },
            }],
            timers: Timers {
                timer: Some(TimerChange::Start(Duration::from_secs(180))),
                idle: Some(TimerChange::Stop),
                goodbye: None,
            },
            indications: vec![],
        }
    );
}

fn cleared_for_congestion() -> Vec<Packet> {
    let (cause, facilities) = (Cause::NetworkCongestion, Bytes::new());
    vec![Packet {
        lci: lci(1),
        body: PacketBody::ClearRequest { cause, diagnostic: 0, facilities },
    }]
}

#[test]
fn a_far_end_that_resets_the_call_of_a_session_with_no_room_is_cleared_past_the_same_limit() {
    let (_a, mut b) = connected();
    let _ = b.room(false);
    let reset = far_end_reset(ResetCause::DteOriginated, 0);
    for n in 0..127 {
        assert_eq!(b.on_packet(&reset).indications.len(), 1, "reset {n}");
    }
    let cleared = b.on_packet(&reset);
    assert_eq!(cleared.transmit, cleared_for_congestion());
    assert_eq!(cleared.indications, vec![]);
}

#[test]
fn errors_that_reset_the_call_of_a_session_with_no_room_clear_it_past_the_same_limit() {
    let (_a, mut b) = connected();
    let _ = b.room(false);
    let bad_nr = Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } };
    let confirmed = Packet { lci: lci(1), body: PacketBody::ResetConfirmation };
    for n in 0..127 {
        assert_eq!(b.on_packet(&bad_nr).indications, vec![INVALID_PR], "reset {n}");
        assert_eq!(
            b.on_packet(&confirmed),
            Effects {
                timers: Timers { timer: Some(TimerChange::Stop), ..Timers::default() },
                ..Effects::default()
            }
        );
    }
    let cleared = b.on_packet(&bad_nr);
    assert_eq!(cleared.transmit, cleared_for_congestion());
    assert_eq!(cleared.indications, vec![]);
}

#[test]
fn room_again_starts_the_limit_over() {
    let (_a, mut b) = connected();
    for round in 0..3u8 {
        let _ = b.room(false);
        for n in 0..100 {
            let ns = ((usize::from(round) * 100 + n) % 8) as u8;
            assert_eq!(b.on_packet(&data_packet(ns, 0)).indications.len(), 1);
        }
        let _ = b.room(true);
    }
    assert_eq!(b.state(), State::DataTransfer);
}

fn data_sent(effects: &Effects) -> Vec<(Bytes, bool, bool)> {
    let data = effects.transmit.iter().filter_map(|packet| match &packet.body {
        PacketBody::Data { data, q, more, .. } => Some((data.clone(), *q, *more)),
        _ => None,
    });
    data.collect()
}

#[test]
fn a_write_longer_than_paclen_goes_in_pieces_marked_m_but_for_the_last() {
    let params = Params { paclen: NonZeroUsize::new(4).unwrap(), ..Params::default() };
    let piece = |data: &'static [u8], q, more| (Bytes::from_static(data), q, more);
    let (mut a, _b) = connected_with(params);
    let sent = a.send(Bytes::from_static(b"CQ CQ DE"), false);
    assert_eq!(data_sent(&sent), vec![piece(b"CQ C", false, true), piece(b"Q DE", false, false)]);
    let sent = a.send(Bytes::from_static(b"N7LEM"), true);
    assert_eq!(data_sent(&sent), vec![piece(b"N7LE", true, true), piece(b"M", true, false)]);
    let sent = a.send(Bytes::from_static(b"K"), false);
    assert_eq!(data_sent(&sent), vec![piece(b"K", false, false)]);
}

#[test]
fn a_message_marked_as_not_the_last_of_its_sequence_keeps_m_on_every_piece() {
    let params = Params { paclen: NonZeroUsize::new(4).unwrap(), ..Params::default() };
    let piece = |data: &'static [u8], more| (Bytes::from_static(data), false, more);
    let (mut a, _b) = connected_with(params);
    let part = |data: &'static [u8], more| Piece {
        data: Bytes::from_static(data),
        qualified: false,
        more,
    };
    let sent = a.send_piece(part(b"CQ CQ", true));
    assert_eq!(data_sent(&sent), vec![piece(b"CQ C", true), piece(b"Q", true)]);
    let sent = a.send_piece(part(b" DE N7LEM", false));
    assert_eq!(
        data_sent(&sent),
        vec![piece(b" DE ", true), piece(b"N7LE", true), piece(b"M", false)]
    );
}

#[test]
fn what_was_written_before_a_call_moved_to_an_alternative_is_cut_for_the_new_neighbor() {
    let paclen = NonZeroUsize::new(4).unwrap();
    let whole =
        Params { paclen, workarounds: Workarounds::MESSAGE_PER_PACKET, ..Params::default() };
    let (mut call, _) = Call::request(lci(1), asking(), whole);
    let _ = call.send(Bytes::from_static(b"CQ DE N7LEM"), false);
    assert_eq!(call.queued(), 1);
    call.run_as(Params { paclen, ..Params::default() });
    let _ = call.redirect(lci(4), asking());
    assert_eq!(call.queued(), 3);
    let up = call.on_packet(&Packet { lci: lci(4), body: PacketBody::CallAccepted });
    let piece = |data: &'static [u8], more| (Bytes::from_static(data), false, more);
    assert_eq!(
        data_sent(&up),
        vec![piece(b"CQ D", true), piece(b"E N7", true), piece(b"LEM", false)]
    );
}

fn sent_on_acknowledging(call: &mut Call, nr: u8) -> Vec<(Bytes, bool, bool)> {
    data_sent(&call.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(nr) } }))
}

#[test]
fn what_is_written_before_paclen_changes_goes_at_the_old_paclen_and_the_rest_at_the_new() {
    let piece = |data: &'static [u8], more| (Bytes::from_static(data), false, more);
    for (new, queued, after) in
        [(2, 4, vec![piece(b"ab", true), piece(b"cd", false)]), (6, 3, vec![piece(b"abcd", false)])]
    {
        let start = Params {
            window: Window::new(1).unwrap(),
            paclen: NonZeroUsize::new(3).unwrap(),
            ..Params::default()
        };
        let (mut a, _b) = connected_with(start);
        let first = a.send(Bytes::from_static(b"01234567"), false);
        assert_eq!(data_sent(&first), vec![piece(b"012", true)]);
        let _ = a.retune(Params { client_paclen: NonZeroUsize::new(new), ..start });
        let _ = a.send(Bytes::from_static(b"abcd"), false);
        assert_eq!(a.queued(), queued, "a paclen of {new}");
        let gone: Vec<_> = (1..=4).flat_map(|nr| sent_on_acknowledging(&mut a, nr)).collect();
        let expected = [vec![piece(b"345", true), piece(b"67", false)], after].concat();
        assert_eq!(gone, expected, "a paclen of {new}");
    }
}

#[test]
fn what_waits_is_cut_to_what_the_link_carries_and_no_longer_than_the_paclen_it_was_written_under() {
    let octets = |n| NonZeroUsize::new(n).unwrap();
    let piece = |data: &'static [u8], more| (Bytes::from_static(data), false, more);
    let start = Params {
        window: Window::new(1).unwrap(),
        paclen: octets(6),
        link_carries: octets(4),
        ..Params::default()
    };
    let (mut a, _b) = connected_with(start);
    let first = a.send(Bytes::from_static(b"0123456789abcd"), false);
    assert_eq!(data_sent(&first), vec![piece(b"0123", true)]);
    let _ = a.retune(Params { paclen: octets(3), link_carries: octets(3), ..start });
    assert_eq!(sent_on_acknowledging(&mut a, 1), vec![piece(b"456", true)]);
    let _ = a.retune(Params { paclen: octets(3), link_carries: octets(1000), ..start });
    assert_eq!(sent_on_acknowledging(&mut a, 2), vec![piece(b"789abc", true)]);
    assert_eq!(sent_on_acknowledging(&mut a, 3), vec![piece(b"d", false)]);
}

#[test]
fn a_goodbye_that_waits_goes_with_its_own_cause() {
    let (mut a, mut b) = connected();
    let sent = a.send(Bytes::from_static(b"73"), false);
    assert_eq!(a.goodbye(Cause::NumberBusy, 7), waiting());
    let _ = deliver(&sent, &mut b);
    let acknowledged = b.timer_expired();
    let cleared = deliver(&acknowledged, &mut a);
    let cause = Cause::NumberBusy;
    let body = PacketBody::ClearRequest { cause, diagnostic: 7, facilities: Bytes::new() };
    assert_eq!(cleared.transmit, vec![Packet { lci: lci(1), body }]);
}

#[test]
fn a_call_cleared_for_idleness_ends_as_idle() {
    let params = Params { idle: Some(Duration::from_secs(60)), ..Params::default() };
    let (mut a, mut b) = connected_with(params);
    let cleared = a.idle_expired();
    let confirmed = deliver(&cleared, &mut b);
    let ended = deliver(&confirmed, &mut a);
    assert_eq!(ended.indications, vec![Indication::Closed(Closed::Idle)]);
}

#[test]
fn a_clear_the_far_end_never_confirms_ends_the_call_as_what_it_was_cleared_for() {
    let params = Params { idle: Some(Duration::from_secs(60)), ..Params::default() };
    let (mut idle, _) = connected_with(params);
    let _ = idle.idle_expired();
    assert_eq!(idle.timer_expired().indications, vec![Indication::Closed(Closed::Idle)]);

    let (mut ours, _) = connected();
    let _ = ours.clear(Cause::NumberBusy, 7);
    let closed = Closed::Local { cause: Cause::NumberBusy, diagnostic: 7 };
    assert_eq!(ours.timer_expired().indications, vec![Indication::Closed(closed)]);
}

#[test]
fn an_idle_time_changed_on_a_call_runs_from_the_change_and_not_once_it_is_clearing() {
    let (mut a, _) = connected();
    let minute = Duration::from_secs(60);
    let idle = |idle| Params { idle, ..Params::default() };
    let started = Some(TimerChange::Start(minute));
    assert_eq!(
        a.retune(idle(Some(minute))).timers,
        Timers { timer: None, idle: started, goodbye: None }
    );
    assert_eq!(a.retune(idle(Some(minute))), Effects::default(), "nothing changed");
    let stopped = Some(TimerChange::Stop);
    assert_eq!(a.retune(idle(None)).timers, Timers { timer: None, idle: stopped, goodbye: None });
    let _ = a.clear(Cause::NumberBusy, 7);
    assert_eq!(a.retune(idle(Some(minute))), Effects::default());
}

#[test]
fn an_idle_time_changed_during_a_reset_runs_from_the_confirmation() {
    let minute = Duration::from_secs(60);
    let (mut a, _) = connected_with(Params { idle: Some(minute), ..Params::default() });
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
    let longer = Params { idle: Some(2 * minute), ..Params::default() };
    assert_eq!(a.retune(longer), Effects::default());
    assert_eq!(a.state(), State::AwaitingResetConfirmation);

    let confirmed = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ResetConfirmation });
    let started = Some(TimerChange::Start(2 * minute));
    let timers = Timers { timer: Some(TimerChange::Stop), idle: started, goodbye: None };
    assert_eq!(confirmed, Effects { timers, ..Effects::default() });
    assert_eq!(a.state(), State::DataTransfer);
}

#[test]
fn a_call_says_what_it_is_run_as() {
    let narrow = Params { window: Window::new(1).unwrap(), ..Params::default() };
    let (mut a, _) = connected_with(narrow);
    assert_eq!(a.params(), narrow);
    let idle = Params { idle: Some(Duration::from_secs(60)), ..narrow };
    let _ = a.retune(idle);
    assert_eq!(a.params(), idle);
}

#[test]
fn a_clear_that_names_where_the_call_failed_says_so() {
    let failed = Failed { call: id("VK2XYZ"), address: "2080999999".parse::<Address>().unwrap() };
    let clear = Packet {
        lci: lci(1),
        body: PacketBody::ClearRequest {
            cause: Cause::NumberBusy,
            diagnostic: 7,
            facilities: Bytes::from(failed.encode()),
        },
    };
    let (mut asking, _) = Call::request(lci(1), asking(), Params::default());
    let (cause, diagnostic) = (Cause::NumberBusy, 7);
    let refused = Closed::Refused { cause, diagnostic, failed: Some(failed) };
    assert_eq!(asking.on_packet(&clear).indications, vec![Indication::Closed(refused)]);

    let (mut up, _) = connected();
    let cleared = Closed::Peer { cause, diagnostic, failed: Some(failed) };
    assert_eq!(up.on_packet(&clear).indications, vec![Indication::Closed(cleared)]);
}

#[test]
fn a_call_counts_what_it_sends_again_and_the_packets_whose_last_piece_has_yet_to_go() {
    let in_fours = Params {
        paclen: NonZeroUsize::new(4).unwrap(),
        window: Window::new(2).unwrap(),
        ..resending()
    };
    let (mut a, _b) = connected_with(in_fours);
    let counts = |a: &Call| (a.unsent(), a.outstanding(), a.sent_again());
    let says = |body| Packet { lci: lci(1), body };
    assert_eq!(counts(&a), (0, 0, 0));
    let _ = a.send(Bytes::from_static(b"one two"), false);
    let _ = a.send(Bytes::from_static(b"three"), false);
    assert_eq!(counts(&a), (1, 2, 0));

    let _ = a.on_packet(&says(PacketBody::Rej { nr: seq(1) }));
    assert_eq!(counts(&a), (1, 2, 1), "one again, and one for the first time");

    let reset = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    let _ = a.on_packet(&says(PacketBody::Rr { nr: seq(5) }));
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
    assert_eq!(counts(&a), (1, 2, 1), "what was out before the reset is still unacknowledged");
    let _ = a.on_packet(&says(reset));
    assert_eq!(counts(&a), (1, 2, 3));

    let _ = a.on_packet(&says(PacketBody::Rr { nr: seq(2) }));
    assert_eq!(counts(&a), (0, 1, 3));
    let _ = a.on_packet(&says(PacketBody::Rr { nr: seq(3) }));
    assert_eq!(counts(&a), (0, 0, 3));
}

#[test]
fn a_call_that_is_cleared_has_nothing_left_to_send_or_to_be_acknowledged() {
    let (mut a, _b) = connected_with(resending());
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!((a.unsent(), a.outstanding()), (0, 1));
    let _ = a.clear(Cause::DteOriginated, 0);
    assert_eq!((a.unsent(), a.outstanding()), (0, 0));
}

fn asked_after_the_addresses(effects: &Effects) -> Bytes {
    let PacketBody::CallRequest { facilities, .. } = &effects.transmit[0].body else {
        panic!("a CALL REQUEST");
    };
    facilities.clone()
}

#[test]
fn a_call_request_carries_its_user_data_after_the_facilities() {
    let (_call, asked) =
        Call::request(lci(1), CallRequest::new(&facilities(), &[0xCC]), Params::default());
    let expected = [facilities().encode(), vec![0xCC]].concat();
    assert_eq!(asked_after_the_addresses(&asked), Bytes::from(expected));
}

#[test]
fn a_call_tried_at_the_next_neighbor_carries_the_same_user_data() {
    let (mut call, asked) =
        Call::request(lci(1), CallRequest::new(&facilities(), &[0xCC]), Params::default());
    let again = call.redirect(lci(2), CallRequest::new(&facilities(), &[0xCC]));
    assert_eq!(asked_after_the_addresses(&again), asked_after_the_addresses(&asked));
}

#[test]
fn a_call_with_no_user_data_is_what_it_was() {
    let (_call, asked) = Call::request(lci(1), asking(), Params::default());
    assert_eq!(asked_after_the_addresses(&asked), Bytes::from(facilities().encode()));
}

fn data_of(len: usize) -> Packet {
    Packet {
        lci: lci(1),
        body: PacketBody::Data {
            ns: seq(0),
            nr: seq(0),
            q: false,
            more: false,
            data: Bytes::from(vec![0x55; len]),
        },
    }
}

#[test]
fn a_data_packet_longer_than_the_calls_paclen_resets_it_for_a_local_procedure_error() {
    let (mut a, _b) = connected();
    let resetting = a.on_packet(&data_of(254));
    let (cause, diagnostic) = (ResetCause::LocalProcedure, 39);
    assert_eq!(
        resetting,
        Effects {
            transmit: vec![Packet {
                lci: lci(1),
                body: PacketBody::ResetRequest { cause, diagnostic },
            }],
            timers: Timers {
                timer: Some(TimerChange::Start(Duration::from_secs(180))),
                idle: Some(TimerChange::Stop),
                goodbye: None,
            },
            indications: vec![Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic }],
        }
    );
    assert_eq!(resetting.transmit[0].encode(), [0x10, 0x01, 0x1B, 0x05, 0x27]);
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
}

fn limited_to_resets(limit: u8) -> Params {
    Params { reset_limit: NonZeroU8::new(limit), ..Params::default() }
}

fn is_reset_for_254_octets_and_confirmed(call: &mut Call) {
    let (cause, diagnostic) = (ResetCause::LocalProcedure, 39);
    let resetting = call.on_packet(&data_of(254));
    assert_eq!(
        resetting.transmit,
        vec![on_channel_1(PacketBody::ResetRequest { cause, diagnostic })]
    );
    let _ = call.on_packet(&on_channel_1(PacketBody::ResetConfirmation));
    assert_eq!(call.state(), State::DataTransfer);
}

#[test]
fn a_call_is_reset_for_each_data_packet_that_is_too_long_where_no_limit_is_set() {
    let (mut a, _b) = connected();
    for _ in 0..300 {
        is_reset_for_254_octets_and_confirmed(&mut a);
    }
}

#[test]
fn a_call_reset_as_often_as_its_limit_with_no_data_taken_since_is_cleared_at_the_next_fault() {
    let (mut a, _b) = connected_with(limited_to_resets(3));
    for _ in 0..3 {
        is_reset_for_254_octets_and_confirmed(&mut a);
    }
    let clearing = a.on_packet(&data_of(254));
    assert_eq!(clearing, cleared_for_fault(39));
    assert_eq!(clearing.transmit[0].encode(), [0x10, 0x01, 0x13, 0x13, 0x27]);
}

#[test]
fn a_data_packet_taken_starts_the_count_of_resets_over() {
    let (mut a, _b) = connected_with(limited_to_resets(1));
    for _ in 0..3 {
        is_reset_for_254_octets_and_confirmed(&mut a);
        let taken = a.on_packet(&data_of(1));
        assert_eq!(taken.indications.len(), 1);
        let _ = a.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    }
}

#[test]
fn what_was_taken_before_a_packet_that_is_refused_is_acknowledged_before_the_reset() {
    let (mut a, _b) = connected();
    let _ = a.on_packet(&data_of(1));
    let resetting = a.on_packet(&data_of(254));
    let sent: Vec<_> = resetting.transmit.iter().map(Packet::encode).collect();
    assert_eq!(sent, [vec![0x10, 0x01, 0x21], vec![0x10, 0x01, 0x1B, 0x05, 0x27]]);
}

#[test]
fn a_call_with_a_paclen_of_64_is_reset_by_a_data_packet_of_65_octets_and_not_by_one_of_64() {
    let params = Params { paclen: NonZeroUsize::new(64).unwrap(), ..Params::default() };
    let (mut a, _b) = connected_with(params);
    let taken = a.on_packet(&data_of(64));
    let data = Bytes::from(vec![0x55; 64]);
    assert_eq!(taken.indications, vec![Indication::Data { data, qualified: false, more: false }]);

    let (mut a, _b) = connected_with(params);
    let resetting = a.on_packet(&data_of(65));
    let (cause, diagnostic) = (ResetCause::RemoteProcedure, 39);
    assert_eq!(resetting.indications, vec![Indication::Reset { cause, diagnostic }]);
}

#[test]
fn a_data_packet_as_long_as_the_calls_paclen_is_delivered() {
    let (mut a, _b) = connected();
    let taken = a.on_packet(&data_of(253));
    let data = Bytes::from(vec![0x55; 253]);
    assert_eq!(taken.indications, vec![Indication::Data { data, qualified: false, more: false }]);
}

#[test]
fn a_call_with_long_data_packets_delivers_a_data_packet_of_any_length() {
    let (mut a, _b) =
        connected_with(Params { workarounds: Workarounds::LONG_DATA_PACKETS, ..Params::default() });
    let taken = a.on_packet(&data_of(703));
    let data = Bytes::from(vec![0x55; 703]);
    assert_eq!(taken.indications, vec![Indication::Data { data, qualified: false, more: false }]);
    assert_eq!(a.state(), State::DataTransfer);
}

fn takes_253_octets_and_is_reset_by_254(call: impl Fn() -> Call) {
    let data = Bytes::from(vec![0x55; 253]);
    let taken = call().on_packet(&data_of(253));
    assert_eq!(taken.indications, vec![Indication::Data { data, qualified: false, more: false }]);
    let resetting = call().on_packet(&data_of(254));
    let (cause, diagnostic) = (ResetCause::RemoteProcedure, 39);
    assert_eq!(resetting.indications, vec![Indication::Reset { cause, diagnostic }]);
}

#[test]
fn a_call_set_up_with_its_clients_paclen_takes_packets_as_long_as_the_nodes_own_and_no_longer() {
    for asked in [64, 700] {
        let params = Params { client_paclen: NonZeroUsize::new(asked), ..Params::default() };
        takes_253_octets_and_is_reset_by_254(|| connected_with(params).0);
    }
}

#[test]
fn a_call_retuned_to_its_clients_paclen_takes_packets_as_long_as_the_nodes_own_and_no_longer() {
    for asked in [64, 700] {
        takes_253_octets_and_is_reset_by_254(|| {
            let (mut a, _b) = connected();
            let _ = a.retune(Params { client_paclen: NonZeroUsize::new(asked), ..a.params() });
            a
        });
    }
}

#[test]
fn a_call_is_cut_at_its_clients_paclen_and_not_at_the_nodes_own() {
    let params = Params { client_paclen: NonZeroUsize::new(4), ..Params::default() };
    let (mut a, _b) = connected_with(params);
    let sent = a.send(Bytes::from_static(b"CQ CQ DE"), false);
    let piece = |data: &'static [u8], more| (Bytes::from_static(data), false, more);
    assert_eq!(data_sent(&sent), vec![piece(b"CQ C", true), piece(b"Q DE", false)]);
}

#[test]
fn a_call_with_message_per_packet_sends_each_message_as_one_data_packet_with_m_clear() {
    let params = Params {
        paclen: NonZeroUsize::new(4).unwrap(),
        workarounds: Workarounds::MESSAGE_PER_PACKET,
        ..Params::default()
    };
    let (mut a, _b) = connected_with(params);
    let sent = a.send(Bytes::from_static(b"one message"), false);
    assert_eq!(data_sent(&sent), vec![(Bytes::from_static(b"one message"), false, false)]);
    let sent = a.send(Bytes::from_static(b"two"), true);
    assert_eq!(data_sent(&sent), vec![(Bytes::from_static(b"two"), true, false)]);
}

#[test]
fn a_message_longer_than_the_link_carries_is_cut_with_the_m_bit_whatever_the_options() {
    for workarounds in [Workarounds::empty(), Workarounds::MESSAGE_PER_PACKET] {
        let params = Params {
            paclen: NonZeroUsize::new(9).unwrap(),
            link_carries: NonZeroUsize::new(4).unwrap(),
            workarounds,
            ..Params::default()
        };
        let (mut a, _b) = connected_with(params);
        let sent = a.send(Bytes::from_static(b"one message"), false);
        let piece = |data: &'static [u8], more| (Bytes::from_static(data), false, more);
        assert_eq!(
            data_sent(&sent),
            vec![piece(b"one ", true), piece(b"mess", true), piece(b"age", false)]
        );
    }
}

fn interrupt_of(octets: &'static [u8]) -> InterruptData {
    InterruptData::new(Bytes::from_static(octets)).unwrap()
}

fn interrupt_packet(octets: &'static [u8]) -> Packet {
    Packet { lci: lci(1), body: PacketBody::Interrupt { data: interrupt_of(octets) } }
}

fn interrupt_confirmation() -> Packet {
    Packet { lci: lci(1), body: PacketBody::InterruptConfirmation }
}

#[test]
fn an_interrupt_that_arrives_is_handed_to_the_session_and_confirmed_once_it_is_taken() {
    let (mut a, _b) = connected();
    let heard = a.on_packet(&interrupt_packet(b"\x03"));
    assert_eq!(
        heard,
        Effects {
            transmit: vec![],
            timers: Timers::default(),
            indications: vec![Indication::Interrupt(interrupt_of(b"\x03"))],
        }
    );
    assert!(a.interrupt_unconfirmed());
    let taken = a.confirm_interrupt();
    assert_eq!(taken, Effects { transmit: vec![interrupt_confirmation()], ..Effects::default() });
    assert_eq!(taken.transmit[0].encode(), [0x10, 0x01, 0x27]);
    assert!(!a.interrupt_unconfirmed());
    assert_eq!(a.confirm_interrupt(), Effects::default());
    assert_eq!(a.state(), State::DataTransfer);
}

#[test]
fn a_second_interrupt_before_the_first_is_confirmed_resets_the_call_with_diagnostic_44() {
    let (mut a, _b) = connected();
    let _ = a.on_packet(&interrupt_packet(b"\x01"));
    let resetting = a.on_packet(&interrupt_packet(b"\x02"));
    let (cause, diagnostic) = (ResetCause::LocalProcedure, 44);
    assert_eq!(
        resetting,
        Effects {
            transmit: vec![Packet {
                lci: lci(1),
                body: PacketBody::ResetRequest { cause, diagnostic },
            }],
            timers: Timers {
                timer: Some(TimerChange::Start(Duration::from_secs(180))),
                idle: Some(TimerChange::Stop),
                goodbye: None,
            },
            indications: vec![Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic }],
        }
    );
    assert_eq!(resetting.transmit[0].encode(), [0x10, 0x01, 0x1B, 0x05, 0x2C]);
    assert_eq!(a.confirm_interrupt(), Effects::default());
}

#[test]
fn an_interrupt_after_the_first_is_confirmed_is_handed_to_the_session() {
    let (mut a, _b) = connected();
    let _ = a.on_packet(&interrupt_packet(b"\x01"));
    let _ = a.confirm_interrupt();
    let heard = a.on_packet(&interrupt_packet(b"\x02"));
    assert_eq!(heard.indications, vec![Indication::Interrupt(interrupt_of(b"\x02"))]);
    assert_eq!(a.state(), State::DataTransfer);
}

#[test]
fn an_interrupt_the_far_ends_reset_overtakes_is_never_confirmed() {
    let (mut a, _b) = connected();
    let _ = a.on_packet(&interrupt_packet(b"\x01"));
    let _ = a.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    assert_eq!(a.confirm_interrupt(), Effects::default());
    let heard = a.on_packet(&interrupt_packet(b"\x02"));
    assert_eq!(heard.indications, vec![Indication::Interrupt(interrupt_of(b"\x02"))]);
}

#[test]
fn an_interrupt_not_yet_taken_when_the_call_is_cleared_is_never_confirmed() {
    let (mut a, _b) = connected();
    let _ = a.on_packet(&interrupt_packet(b"\x01"));
    let _ = a.clear(Cause::DteOriginated, 0);
    assert_eq!(a.confirm_interrupt(), Effects::default());
}

#[test]
fn a_sessions_interrupt_goes_at_once_past_a_full_window_and_a_busy_far_end() {
    let params = Params { window: Window::new(1).unwrap(), ..Params::default() };
    let (mut a, _b) = connected_with(params);
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.send(Bytes::from_static(b"two"), false);
    assert_eq!(a.queued(), 1);
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rnr { nr: seq(0) } });
    let sent = a.interrupt(interrupt_of(b"\x7F")).expect("in data transfer");
    assert_eq!(
        sent,
        Effects {
            transmit: vec![interrupt_packet(b"\x7F")],
            timers: Timers::default(),
            indications: vec![]
        }
    );
    assert_eq!(sent.transmit[0].encode(), [0x10, 0x01, 0x23, 0x7F]);
    assert_eq!(a.queued(), 1);
}

#[test]
fn a_sessions_next_interrupt_waits_for_the_confirmation_of_the_last() {
    let (mut a, _b) = connected();
    let first = a.interrupt(interrupt_of(b"\x01")).unwrap();
    assert_eq!(first.transmit, vec![interrupt_packet(b"\x01")]);
    assert_eq!(a.interrupt(interrupt_of(b"\x02")), Ok(Effects::default()));
    assert_eq!(a.interrupt(interrupt_of(b"\x03")), Ok(Effects::default()));
    let confirmed = a.on_packet(&interrupt_confirmation());
    assert_eq!(
        confirmed,
        Effects {
            transmit: vec![interrupt_packet(b"\x02")],
            timers: Timers::default(),
            indications: vec![Indication::InterruptConfirmed],
        }
    );
    let confirmed = a.on_packet(&interrupt_confirmation());
    assert_eq!(confirmed.transmit, vec![interrupt_packet(b"\x03")]);
    assert_eq!(confirmed.transmit[0].encode(), [0x10, 0x01, 0x23, 0x03]);
    let last = a.on_packet(&interrupt_confirmation());
    assert_eq!(
        last,
        Effects { indications: vec![Indication::InterruptConfirmed], ..Effects::default() }
    );
}

#[test]
fn a_goodbye_waits_for_the_interrupts_written_before_it_to_be_confirmed() {
    let (mut a, _b) = connected();
    let _ = a.interrupt(interrupt_of(b"\x01")).unwrap();
    let _ = a.interrupt(interrupt_of(b"\x02")).unwrap();
    assert_eq!(a.goodbye(Cause::NumberBusy, 7), waiting());
    assert_eq!(a.interrupt(interrupt_of(b"\x03")), Err(InterruptRefused::NotReady));

    let first = a.on_packet(&interrupt_confirmation());
    assert_eq!(first.transmit, vec![interrupt_packet(b"\x02")]);
    assert_eq!(first.timers, waiting().timers);
    assert_eq!(a.state(), State::DataTransfer);

    let last = a.on_packet(&interrupt_confirmation());
    let cause = Cause::NumberBusy;
    let clear = PacketBody::ClearRequest { cause, diagnostic: 7, facilities: Bytes::new() };
    assert_eq!(last.transmit, vec![Packet { lci: lci(1), body: clear }]);
    assert_eq!(last.timers.goodbye, Some(TimerChange::Stop));
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
}

#[test]
fn a_goodbye_waits_for_both_the_data_and_the_interrupts_written_before_it() {
    let (mut a, _b) = connected();
    let _ = a.send(Bytes::from_static(b"73"), false);
    let _ = a.interrupt(interrupt_of(b"\x01")).unwrap();
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), waiting());
    let acknowledged = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } });
    assert_eq!(acknowledged, waiting());
    assert_eq!(a.state(), State::DataTransfer);
    let _ = a.on_packet(&interrupt_confirmation());
    assert_eq!(a.state(), State::AwaitingClearConfirmation);
}

#[test]
fn a_reset_that_discards_the_interrupt_a_goodbye_waits_on_lets_the_clear_go() {
    let (mut a, _b) = connected();
    let _ = a.interrupt(interrupt_of(b"\x01")).unwrap();
    assert_eq!(a.goodbye(Cause::DteOriginated, 0), waiting());
    let reset = a.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    assert_eq!(
        reset.transmit,
        vec![
            Packet { lci: lci(1), body: PacketBody::ResetConfirmation },
            Packet {
                lci: lci(1),
                body: PacketBody::ClearRequest {
                    cause: Cause::DteOriginated,
                    diagnostic: 0,
                    facilities: Bytes::new(),
                },
            },
        ]
    );
}

#[test]
fn an_interrupt_confirmation_with_no_interrupt_out_resets_the_call_with_diagnostic_43() {
    let (mut a, _b) = connected();
    let resetting = a.on_packet(&interrupt_confirmation());
    let (cause, diagnostic) = (ResetCause::LocalProcedure, 43);
    assert_eq!(
        resetting,
        Effects {
            transmit: vec![Packet {
                lci: lci(1),
                body: PacketBody::ResetRequest { cause, diagnostic },
            }],
            timers: Timers {
                timer: Some(TimerChange::Start(Duration::from_secs(180))),
                idle: Some(TimerChange::Stop),
                goodbye: None,
            },
            indications: vec![Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic }],
        }
    );
    assert_eq!(resetting.transmit[0].encode(), [0x10, 0x01, 0x1B, 0x05, 0x2B]);
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
}

#[test]
fn interrupts_and_their_confirmations_during_a_reset_of_ours_are_discarded() {
    let (mut a, _b) = connected();
    let _ = a.interrupt(interrupt_of(b"\x01")).unwrap();
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
    assert_eq!(a.on_packet(&interrupt_packet(b"\x02")), Effects::default());
    assert_eq!(a.on_packet(&interrupt_confirmation()), Effects::default());
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
}

#[test]
fn the_far_ends_reset_discards_the_interrupt_out_and_those_waiting() {
    let (mut a, _b) = connected();
    let _ = a.interrupt(interrupt_of(b"\x01")).unwrap();
    let _ = a.interrupt(interrupt_of(b"\x02")).unwrap();
    let reset = PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 };
    let confirmed = a.on_packet(&Packet { lci: lci(1), body: reset });
    assert_eq!(
        confirmed.transmit,
        vec![Packet { lci: lci(1), body: PacketBody::ResetConfirmation }]
    );
    let again = a.interrupt(interrupt_of(b"\x03")).unwrap();
    assert_eq!(again.transmit, vec![interrupt_packet(b"\x03")]);
    assert_eq!(a.on_packet(&interrupt_confirmation()).transmit, vec![]);
    assert_eq!(a.state(), State::DataTransfer);
}

#[test]
fn a_reset_of_ours_discards_the_interrupt_out_and_those_waiting() {
    let (mut a, _b) = connected();
    let _ = a.interrupt(interrupt_of(b"\x01")).unwrap();
    let _ = a.interrupt(interrupt_of(b"\x02")).unwrap();
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    let done = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ResetConfirmation });
    assert_eq!(done.transmit, vec![]);
    let again = a.interrupt(interrupt_of(b"\x03")).unwrap();
    assert_eq!(again.transmit, vec![interrupt_packet(b"\x03")]);
}

#[test]
fn a_session_cannot_interrupt_a_call_outside_data_transfer() {
    let (mut waiting, _) = Call::request(lci(1), asking(), Params::default());
    assert_eq!(waiting.interrupt(interrupt_of(b"\x01")), Err(InterruptRefused::NotReady));

    let mut deferred = Call::incoming(lci(2), Params::default());
    assert_eq!(deferred.interrupt(interrupt_of(b"\x01")), Err(InterruptRefused::NotReady));

    let (mut a, _b) = connected();
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!(a.interrupt(interrupt_of(b"\x01")), Err(InterruptRefused::NotReady));

    let (mut a, _b) = connected();
    let _ = a.clear(Cause::DteOriginated, 0);
    assert_eq!(a.interrupt(interrupt_of(b"\x01")), Err(InterruptRefused::NotReady));
}

#[test]
fn a_call_with_nointerrupts_refuses_its_sessions_interrupt_and_takes_one_that_arrives() {
    let (mut a, _b) =
        connected_with(Params { workarounds: Workarounds::NO_INTERRUPTS, ..Params::default() });
    assert_eq!(a.interrupt(interrupt_of(b"\x01")), Err(InterruptRefused::NoInterrupts));
    let heard = a.on_packet(&interrupt_packet(b"\x02"));
    assert_eq!(heard.indications, vec![Indication::Interrupt(interrupt_of(b"\x02"))]);
    assert_eq!(a.confirm_interrupt().transmit, vec![interrupt_confirmation()]);
}

#[test]
fn an_rnr_whose_n_r_acknowledges_nothing_sent_resets_the_call_with_diagnostic_2() {
    let (mut a, _b) = connected();
    let resetting = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rnr { nr: seq(3) } });
    assert_eq!(resetting.transmit, vec![Packet { lci: lci(1), body: RESET_FOR_PR }]);
    assert_eq!(resetting.indications, vec![INVALID_PR]);
}

#[test]
fn data_in_sequence_but_beyond_the_window_resets_the_call_with_diagnostic_1() {
    let (_a, mut b) = connected();
    for ns in 0..3 {
        assert_eq!(b.on_packet(&data_packet(ns, 0)).indications.len(), 1);
    }
    let narrower = Window::new(2).unwrap();
    let _ = b.retune(Params { window: narrower, ..b.params() });
    let resetting = b.on_packet(&data_packet(3, 0));
    assert_eq!(resetting.transmit.last(), Some(&Packet { lci: lci(1), body: RESET_FOR_PS }));
    assert_eq!(resetting.transmit.last().unwrap().encode(), [0x10, 0x01, 0x1B, 0x05, 0x01]);
    assert_eq!(resetting.indications, vec![INVALID_PS]);
}

fn resetting_for(effects: &Effects) -> (Vec<Vec<u8>>, Vec<Indication>) {
    let sent = effects.transmit.iter().map(Packet::encode).collect();
    (sent, effects.indications.clone())
}

#[test]
fn a_packet_of_an_unidentifiable_type_in_data_transfer_resets_the_call_with_diagnostic_33() {
    let (mut a, _b) = connected();
    let told = Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic: 33 };
    assert_eq!(
        resetting_for(&a.on_unreadable(Unreadable::Unidentifiable)),
        (vec![vec![0x10, 0x01, 0x1B, 0x05, 0x21]], vec![told])
    );
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
}

#[test]
fn a_packet_with_no_type_in_data_transfer_resets_the_call_with_diagnostic_38() {
    let (mut a, _b) = connected();
    let told = Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic: 38 };
    assert_eq!(
        resetting_for(&a.on_unreadable(Unreadable::NoType)),
        (vec![vec![0x10, 0x01, 0x1B, 0x05, 0x26]], vec![told])
    );
}

#[test]
fn a_data_packet_asking_for_delivery_confirmation_resets_the_call_as_incompatible_with_40() {
    let (mut a, _b) = connected();
    let told = Indication::Reset { cause: ResetCause::IncompatibleDestination, diagnostic: 40 };
    assert_eq!(
        resetting_for(&a.on_unreadable(Unreadable::DeliveryConfirmation)),
        (vec![vec![0x10, 0x01, 0x1B, 0x11, 0x28]], vec![told])
    );
}

#[test]
fn an_interrupt_with_no_user_data_resets_the_call_with_diagnostic_38_and_one_too_long_with_39() {
    for (unreadable, diagnostic) in
        [(Unreadable::InterruptTooShort, 38), (Unreadable::InterruptTooLong, 39)]
    {
        let (mut a, _b) = connected();
        let told = Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic };
        assert_eq!(
            resetting_for(&a.on_unreadable(unreadable)),
            (vec![vec![0x10, 0x01, 0x1B, 0x05, diagnostic]], vec![told])
        );
        assert_eq!(a.state(), State::AwaitingResetConfirmation);
        assert_eq!(a.on_unreadable(unreadable), Effects::default());
    }
}

#[test]
fn a_packet_that_cannot_be_read_during_a_reset_of_ours_is_discarded() {
    let (mut a, _b) = connected();
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!(a.on_unreadable(Unreadable::Unidentifiable), Effects::default());
    assert_eq!(a.on_unreadable(Unreadable::DeliveryConfirmation), Effects::default());
    assert_eq!(a.state(), State::AwaitingResetConfirmation);
}

fn resending() -> Params {
    Params { workarounds: Workarounds::RESEND_AFTER_RESET, ..Params::default() }
}

fn data_of_bytes(ns: u8, more: bool, data: &'static [u8]) -> Packet {
    Packet {
        lci: lci(1),
        body: PacketBody::Data {
            ns: seq(ns),
            nr: seq(0),
            q: false,
            more,
            data: Bytes::from_static(data),
        },
    }
}

fn far_end_reset(cause: ResetCause, diagnostic: u8) -> Packet {
    Packet { lci: lci(1), body: PacketBody::ResetRequest { cause, diagnostic } }
}

#[test]
fn the_far_ends_reset_discards_what_was_sent_and_not_acknowledged() {
    let (mut a, _b) = connected();
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.send(Bytes::from_static(b"two"), false);
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } });
    let reset = a.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    assert_eq!(reset.transmit, vec![Packet { lci: lci(1), body: PacketBody::ResetConfirmation }]);
    assert_eq!(
        reset.indications,
        vec![Indication::Reset { cause: ResetCause::DteOriginated, diagnostic: 0 }]
    );
    assert_eq!(a.outstanding(), 0);
    let next = a.send(Bytes::from_static(b"three"), false);
    assert_eq!(next.transmit, vec![data_of_bytes(0, false, b"three")]);
    assert_eq!(next.transmit[0].encode(), [0x10, 0x01, 0x00, b't', b'h', b'r', b'e', b'e']);
}

#[test]
fn a_reset_of_ours_discards_what_was_sent_and_not_acknowledged() {
    let (mut a, _b) = connected();
    let _ = a.send(Bytes::from_static(b"one"), false);
    let _ = a.send(Bytes::from_static(b"two"), false);
    let _ = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(1) } });
    let resetting = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rr { nr: seq(5) } });
    assert_eq!(resetting.indications, vec![INVALID_PR]);
    let confirmed = a.on_packet(&Packet { lci: lci(1), body: PacketBody::ResetConfirmation });
    assert_eq!(confirmed.transmit, vec![]);
    assert_eq!(a.outstanding(), 0);
    assert_eq!(a.state(), State::DataTransfer);
}

#[test]
fn a_reset_discards_the_rest_of_a_message_whose_first_piece_it_discarded() {
    let params = Params {
        window: Window::new(1).unwrap(),
        paclen: NonZeroUsize::new(4).unwrap(),
        ..Params::default()
    };
    let (mut a, _b) = connected_with(params);
    let first = a.send(Bytes::from_static(b"abcdefghij"), false);
    assert_eq!(first.transmit, vec![data_of_bytes(0, true, b"abcd")]);
    let _ = a.send(Bytes::from_static(b"xy"), false);
    let reset = a.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    assert_eq!(
        reset.transmit,
        vec![
            Packet { lci: lci(1), body: PacketBody::ResetConfirmation },
            data_of_bytes(0, false, b"xy"),
        ]
    );
}

#[test]
fn a_reset_discards_the_rest_of_a_message_whose_pieces_sent_were_all_acknowledged() {
    let params = Params {
        window: Window::new(1).unwrap(),
        paclen: NonZeroUsize::new(4).unwrap(),
        ..Params::default()
    };
    let (mut a, _b) = connected_with(params);
    let first = a.send(Bytes::from_static(b"abcdefghij"), false);
    assert_eq!(first.transmit, vec![data_of_bytes(0, true, b"abcd")]);
    let _ = a.send(Bytes::from_static(b"xy"), false);
    let busy = a.on_packet(&Packet { lci: lci(1), body: PacketBody::Rnr { nr: seq(1) } });
    assert_eq!(busy.transmit, vec![]);
    let reset = a.on_packet(&far_end_reset(ResetCause::DteOriginated, 0));
    assert_eq!(
        reset.transmit,
        vec![
            Packet { lci: lci(1), body: PacketBody::ResetConfirmation },
            data_of_bytes(0, false, b"xy"),
        ]
    );
}

fn with_resend_a_far_end_reset_for_diagnostic_sends_nothing_again(diagnostic: u8) {
    let (mut a, _b) = connected_with(resending());
    let _ = a.send(Bytes::from_static(b"one"), false);
    let reset = a.on_packet(&far_end_reset(ResetCause::LocalProcedure, diagnostic));
    assert_eq!(reset.transmit, vec![Packet { lci: lci(1), body: PacketBody::ResetConfirmation }]);
    assert_eq!(
        reset.indications,
        vec![Indication::Reset { cause: ResetCause::LocalProcedure, diagnostic }]
    );
    assert_eq!(a.outstanding(), 0);
}

#[test]
fn with_resend_after_reset_a_far_end_reset_for_a_packet_too_long_sends_nothing_again() {
    with_resend_a_far_end_reset_for_diagnostic_sends_nothing_again(39);
}

#[test]
fn with_resend_after_reset_a_far_end_reset_for_a_packet_too_short_sends_nothing_again() {
    with_resend_a_far_end_reset_for_diagnostic_sends_nothing_again(38);
}

#[test]
fn with_resend_after_reset_a_far_end_reset_for_an_unidentifiable_packet_sends_nothing_again() {
    with_resend_a_far_end_reset_for_diagnostic_sends_nothing_again(33);
}

#[test]
fn with_resend_after_reset_a_far_end_reset_for_another_reason_sends_again_from_zero() {
    let (mut a, _b) = connected_with(resending());
    let _ = a.send(Bytes::from_static(b"one"), false);
    let reset = a.on_packet(&far_end_reset(ResetCause::LocalProcedure, 1));
    assert_eq!(
        reset.transmit,
        vec![
            Packet { lci: lci(1), body: PacketBody::ResetConfirmation },
            data_of_bytes(0, false, b"one"),
        ]
    );
}
