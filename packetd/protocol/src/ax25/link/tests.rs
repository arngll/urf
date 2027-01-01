// SPDX-License-Identifier: ISC

//! The link state machine's worked examples: each state's answer to frames, timers and commands, through Link::handle.

use std::num::{NonZeroU16, NonZeroU32};
use std::time::Duration;

use super::super::recovery::Recovery;
use super::super::state::{
    Compression, Configured, Disconnect, Effects, Indication, Lesson, Mod8Window, NegotiatedParams,
    Opening, RejectMode, RetriesRestart, RoundTrip, TimerId, Timers, Version, WindowEffects,
    WindowSize,
};
use super::super::xid::Negotiation;
use super::*;
use crate::tests::fixtures::{SLAVE, link_context, local, remote, remote_to_local};
use crate::timers::TimerChange;
use urf::station::testing::id;
use urf_protocol::ax25::Modulus;
use urf_protocol::ax25::{
    ControlField, Final, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

// Test station IDs: peer sends to us.

/// A peer's XID response agreeing to everything we can do, which
/// is what takes a call from XidSent to SabmeSent.
fn xid_response(ctx: &LinkContext) -> Frame {
    let peer = super::super::xid::XidParams::capabilities(&ctx.params, true);
    let mut frame = Frame::response_u(local(), remote(), Unnumbered::Xid, Final::Final);
    frame = frame.with_info(Bytes::from(peer.encode()));
    frame
}

fn sent_alone(effects: &Effects) -> &Frame {
    let [ref frame] = effects.transmit[..] else {
        panic!("expected Send");
    };
    frame
}

fn ua_response() -> Frame {
    remote_to_local::u_response(Unnumbered::Ua, Final::Final)
}

fn disc_command() -> Frame {
    remote_to_local::u_command(Unnumbered::Disc, Poll::Poll)
}

fn negotiated_to_sabme(ctx: &mut LinkContext) -> Link {
    // 1. Start disconnected.
    let link = Link::Disconnected(Disconnected);

    // 2. Connect request → XidSent: negotiation comes first.
    let (link, effects) = link.handle(ctx, Event::ConnectRequest);
    assert!(matches!(link, Link::XidSent(_)));
    let frame = sent_alone(&effects);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Xid, poll_final: PollFinal::Poll(Poll::Poll) }
    );

    // 2a. The answer says modulo 128, so the SABME follows it.
    let answer = xid_response(ctx);
    let (link, effects) = link.handle(ctx, Event::FrameReceived(answer));
    assert!(matches!(link, Link::SabmeSent(_)));
    let frame = sent_alone(&effects);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabme, poll_final: PollFinal::Poll(Poll::Poll) }
    );
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
    link
}

#[test]
fn lifecycle_connect_send_disconnect() {
    let mut ctx = link_context();

    let link = negotiated_to_sabme(&mut ctx);

    // 3. UA received → Connected, and the link is up: there is
    // nothing left to ask, the negotiation being over.
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Connected(_)));
    assert!(effects.transmit.is_empty());
    assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);

    // 4. Send data → I-frame transmitted via tx_window.
    let (link, effects) = link.handle(
        &mut ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"hello")),
    );
    assert!(matches!(link, Link::Connected(_)));
    let frame = sent_alone(&effects);
    assert!(matches!(frame.control(), ControlField::I { poll: Poll::NoPoll, .. }));

    // 5. DISC received → Disconnected, UA sent.
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
    assert!(matches!(link, Link::Disconnected(_)));
    let frame = sent_alone(&effects);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );
    assert!(matches!(effects.indications[..], [Indication::Disconnect { .. }]));

    // Verify final state.
    assert!(matches!(link, Link::Disconnected(_)));
}

// --- Helpers ---

fn sabm_command() -> Frame {
    remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll)
}

/// Drive link from Disconnected to Connected at v2.0, as a v2.0 TNC
/// that refuses both the XID and the tentative SABME with DM takes it.
fn connected_link(ctx: &mut LinkContext) -> Link {
    // The XID draws a DM, and so does the tentative SABME that
    // follows, so once T1 has run out the v2.0 connection is asked
    // for.
    let link = trying_sabme(ctx);
    let (link, _effects) = refused_and_waited(ctx, link, Unnumbered::Dm);
    // Now in SabmSent.  UA → Connected with v2.0 params.
    let (link, effects) = link.handle(ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Connected(_)));
    // v2.0: ConnectConfirm emitted immediately (no XID).
    assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
    link
}

/// A v2.0 station FRMRs an XID in either order: it is asked twice,
/// the figure's way and LinBPQ's, and then called with SABM.
#[test]
fn a_station_that_frmrs_both_xids_gets_a_sabm_after_two() {
    let mut ctx = link_context();
    let (link, asked) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let frmr = || Event::FrameReceived(remote_to_local::u_response(Unnumbered::Frmr, Final::Final));
    let (link, again) = link.handle(&mut ctx, frmr());
    let (link, then) = link.handle(&mut ctx, frmr());

    assert!(matches!(link, Link::SabmSent(_)), "{link}");
    let sent: Vec<_> = [asked, again, then]
        .into_iter()
        .flat_map(|effects| effects.transmit)
        .map(|frame| match frame.control() {
            ControlField::U { kind, .. } => Some(kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        [Some(UnnumberedKind::Xid), Some(UnnumberedKind::Xid), Some(UnnumberedKind::Sabm)]
    );
}

// --- A DM to our XID draws a tentative SABME ---

/// The kinds of the unnumbered frames `effects` puts on the air.
fn unnumbered_sent(effects: &Effects) -> Vec<UnnumberedKind> {
    effects
        .transmit
        .iter()
        .filter_map(|frame| match frame.control() {
            ControlField::U { kind, .. } => Some(kind),
            _ => None,
        })
        .collect()
}

/// The tentative SABME refused with `refusal`, which sends nothing and
/// waits out T1, and then T1: the link, and what T1 put on the air.
fn refused_and_waited(ctx: &mut LinkContext, link: Link, refusal: Unnumbered) -> (Link, Effects) {
    let (link, refused) =
        link.handle(ctx, Event::FrameReceived(remote_to_local::u_response(refusal, Final::Final)));
    assert!(matches!(link, Link::SabmeRefused(_)), "{refusal:?}: {link}");
    assert_eq!(refused, Effects::EMPTY, "{refusal:?}");
    link.handle(ctx, Event::T1Expired)
}

/// A call whose XID drew DM, with the tentative SABME out.
fn trying_sabme(ctx: &mut LinkContext) -> Link {
    let (link, _) = Link::Disconnected(Disconnected).handle(ctx, Event::ConnectRequest);
    let (link, tried) = link.handle(ctx, Event::FrameReceived(dm_response()));
    assert_eq!(unnumbered_sent(&tried), [UnnumberedKind::Sabme]);
    link
}

/// Linux and JNOS2 answer an XID with DM, having no link, and take a
/// SABME: the call comes up at modulo 128 with its defaults.
#[test]
fn a_station_that_dms_our_xid_and_takes_sabme_comes_up_at_mod_128() {
    let mut ctx = link_context();
    let link = trying_sabme(&mut ctx);
    let (link, up) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Negotiating(_)), "{link}");
    assert_eq!(up.indications, [Indication::ConnectConfirm]);
    assert_eq!(ctx.params, NegotiatedParams::defaults_at(Modulus::Mod128));
}

/// A v2.0 TNC, the KPC-3+ among them, answers the XID and the SABME
/// with DM: the call goes on with SABM and comes up at modulo 8 with
/// the v2.0 defaults.  An FRMR to the SABME is the same refusal.
#[test]
fn a_station_that_refuses_the_tentative_sabme_is_called_with_sabm() {
    for refusal in [Unnumbered::Dm, Unnumbered::Frmr] {
        let mut ctx = link_context();
        let link = trying_sabme(&mut ctx);
        let (link, asked) = refused_and_waited(&mut ctx, link, refusal);
        assert_eq!(unnumbered_sent(&asked), [UnnumberedKind::Sabm], "{refusal:?}");
        assert_eq!(asked.indications, [], "{refusal:?}");
        let (link, up) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
        assert!(matches!(link, Link::Connected(_)), "{refusal:?}: {link}");
        assert_eq!(up.indications, [Indication::ConnectConfirm]);
        assert_eq!(ctx.params, NegotiatedParams::v2_0_defaults(), "{refusal:?}");
    }
}

/// A channel that copies frames delivers the DM that answered the XID
/// twice: the copy comes after the tentative SABME went out and before
/// its UA.  Taken for a refusal at once, it would send a SABM and come
/// up at modulo 8 on that UA while the peer ran at 128.  It marks the
/// SABME refused instead, sends nothing, and the UA before T1 is the
/// link at modulo 128.
#[test]
fn a_copy_of_the_xids_dm_does_not_bring_the_link_up_at_mod_8() {
    let mut ctx = link_context();
    let link = trying_sabme(&mut ctx);
    let (link, copy) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
    assert!(matches!(link, Link::SabmeRefused(_)), "{link}");
    assert_eq!(copy, Effects::EMPTY);
    let (link, up) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Negotiating(_)), "{link}");
    assert_eq!(up.indications, [Indication::ConnectConfirm]);
    assert_eq!(ctx.params.modulus(), Modulus::Mod128);
}

#[test]
fn a_call_hung_up_while_its_refused_sabme_waits_out_t1_ends_confirmed() {
    let mut ctx = link_context();
    let link = trying_sabme(&mut ctx);
    let (link, _) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_response(Unnumbered::Dm, Final::Final)),
    );
    let (link, effects) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert_eq!((link.to_string(), effects), ("SabmeRefused".to_string(), Effects::EMPTY));
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(
        (link.to_string(), effects),
        (
            "Disconnected".to_string(),
            Effects {
                timers: Timers::stop(TimerId::T1),
                indications: vec![Indication::DisconnectConfirm],
                ..Effects::EMPTY
            }
        )
    );
}

/// A SABME the XID response settled is refused by a DM, as before: the
/// peer said it takes one, so the DM refuses the call.
#[test]
fn a_dm_to_a_sabme_the_xid_settled_refuses_the_call() {
    let mut ctx = link_context();
    let (link, _) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let answer = xid_response(&ctx);
    let (link, asked) = link.handle(&mut ctx, Event::FrameReceived(answer));
    assert_eq!(unnumbered_sent(&asked), [UnnumberedKind::Sabme]);
    let (link, refused) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    assert_eq!(unnumbered_sent(&refused), []);
    assert_eq!(refused.indications, [Indication::Disconnect { remote: remote() }]);
}

// --- What XID has no field for is the station's own ---

/// T2 and T3 as a port might configure them: neither is v2.0's.
const OWN_T2: Duration = Duration::from_millis(700);
const OWN_T3: Duration = Duration::from_secs(45);

fn with_own_timers(mut ctx: LinkContext) -> LinkContext {
    for params in [&mut ctx.params, &mut ctx.configured] {
        params.resp_delay = OWN_T2;
        params.idle_timeout = Some(OWN_T3);
    }
    ctx
}

fn own_timers(ctx: &LinkContext) -> (Duration, Option<Duration>) {
    (ctx.params.resp_delay, ctx.params.idle_timeout)
}

#[test]
fn an_xid_answer_leaves_this_stations_t2_and_t3() {
    let mut ctx = with_own_timers(link_context());
    let (link, _effects) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let answer = xid_response(&ctx);

    let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(answer));

    assert!(matches!(link, Link::SabmeSent(_)), "{link}");
    assert_eq!(own_timers(&ctx), (OWN_T2, Some(OWN_T3)));
}

#[test]
fn a_peer_that_does_no_xid_leaves_this_stations_t2_and_t3_and_the_default_set_stands() {
    let mut ctx = with_own_timers(link_context());
    let (link, _effects) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let dm = || Event::FrameReceived(remote_to_local::u_response(Unnumbered::Dm, Final::Final));

    // The DM to the XID: the tentative SABME, with the defaults at
    // modulo 128.
    let (link, _effects) = link.handle(&mut ctx, dm());
    assert!(matches!(link, Link::SabmeTried(_)), "{link}");
    assert_eq!(own_timers(&ctx), (OWN_T2, Some(OWN_T3)));
    assert_eq!((ctx.params.recovery.window_size().get(), ctx.params.max_info_len.get()), (32, 256));

    // The DM to that and T1: the SABM, with v2.0's.
    let (link, _effects) = refused_and_waited(&mut ctx, link, Unnumbered::Dm);
    assert!(matches!(link, Link::SabmSent(_)), "{link}");
    assert_eq!(own_timers(&ctx), (OWN_T2, Some(OWN_T3)));
    assert_eq!((ctx.params.recovery.window_size().get(), ctx.params.max_info_len.get()), (4, 256));
}

#[test]
fn a_peers_xid_on_a_link_that_is_up_leaves_this_stations_t2_and_t3() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    ctx = with_own_timers(ctx);
    let peer = super::super::xid::XidParams::capabilities(&ctx.params, false);
    let mut xid = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll);
    xid = xid.with_info(Bytes::from(peer.encode()));

    let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(xid));

    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(own_timers(&ctx), (OWN_T2, Some(OWN_T3)));
}

#[test]
fn a_peers_xid_on_a_link_that_is_up_leaves_the_sequence_numbers_alone() {
    // Applying negotiated parameters builds new windows, which
    // starts V(S) and V(R) over.  That is right for a link coming
    // up and wrong for one that is up: the peer goes on numbering
    // from where it was, and a receiver that has started over
    // rejects everything it is then sent.  The guard
    // that was here asked only whether our own frames were
    // acknowledged, which says nothing about what we have
    // received.
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let i_frame = remote_to_local::i_command(0, 0, b"one");
    let (mut link, _effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
    let Link::Connected(ref mut connected) = link else {
        panic!("expected Connected, got {link}");
    };
    let _ = connected.take_rx_data(&ctx).expect("the peer's frame");

    let peer = super::super::xid::XidParams::capabilities(&ctx.params, false);
    let mut xid = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll);
    xid = xid.with_info(Bytes::from(peer.encode()));
    let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(xid));

    // What we owe still names the frame we have: N(R) is 1.
    let (_link, effects) = link.handle(&mut ctx, Event::T2Expired);
    let frames = effects.transmit;
    assert_eq!(frames.len(), 1, "one acknowledgment: {frames:?}");
    let ControlField::S { kind: SupervisoryKind::Rr, nr, .. } = frames[0].control() else {
        panic!("expected an RR, got {:?}", frames[0].control());
    };
    assert_eq!(
        nr,
        Seq::new(1, Modulus::Mod8).unwrap(),
        "the acknowledgment names what was received, which the XID did not undo"
    );
}

// --- The frame lifetime guard ---

fn send(link: Link, ctx: &mut LinkContext) -> (Link, Effects) {
    let data = Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"line"));
    link.handle(ctx, data)
}

fn refused(effects: &Effects) -> bool {
    matches!(effects.indications[..], [Indication::DataRequestRejected { .. }])
}

fn busy_peer_link(ctx: &mut LinkContext) -> Link {
    let rnr = Frame::command_s(
        local(),
        remote(),
        SupervisoryKind::Rnr,
        Seq::zero(Modulus::Mod8),
        Poll::NoPoll,
    );
    connected_link(ctx).handle(ctx, Event::FrameReceived(rnr)).0
}

fn full_link(ctx: &mut LinkContext) -> Link {
    let link = connected_link(ctx);
    (0..link.window(ctx)).fold(link, |link, _| send(link, ctx).0)
}

#[test]
fn a_link_can_send_whenever_it_would_take_data_and_at_no_other_time() {
    let can_send_and_does = |made: fn(&mut LinkContext) -> Link| {
        let mut ctx = link_context();
        let link = made(&mut ctx);
        let can_send = link.can_send();
        let (_, effects) = send(link, &mut ctx);
        (can_send, !refused(&effects))
    };
    for made in [connected_link, timer_recovery_link] {
        assert_eq!(can_send_and_does(made), (true, true));
    }
    for made in [busy_peer_link, full_link, negotiating, awaiting_release_link] {
        assert_eq!(can_send_and_does(made), (false, false));
    }
}

// --- T1 adapted to the round trips the link measures ---

/// The first frame out starts T1 and the timing; its
/// acknowledgment is the sample.  A frame sent while one is being
/// timed joins it, and an acknowledgment of the later one alone
/// is no sample: it was sent after the timing began.
#[test]
fn a_fresh_frames_round_trip_is_measured_by_its_acknowledgment() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    let (link, effects) = send(link, &mut ctx);
    assert_eq!(effects.round_trip, RoundTrip::Begin);
    let (link, effects) = send(link, &mut ctx);
    assert_eq!(effects.round_trip, RoundTrip::None);

    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal)),
    );
    assert_eq!(effects.round_trip, RoundTrip::End { allowance: Duration::ZERO });
    let (_link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 2, Final::NotFinal)),
    );
    assert_eq!(effects.round_trip, RoundTrip::None);
}

/// Karn's rule: a frame sent again is acknowledged once, and the
/// acknowledgment could be for either copy.
#[test]
fn a_frame_sent_again_measures_nothing() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, _effects) = send(link, &mut ctx);

    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rej, 0, Final::NotFinal)),
    );
    assert_eq!(effects.round_trip, RoundTrip::Discard);
    let (_link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal)),
    );
    assert_eq!(effects.round_trip, RoundTrip::None);
}

/// An idle link's enquiry is timed too, and what it measures is
/// short of what a data frame's acknowledgment would: 276 octets
/// each way at 1200 baud, and the 500 ms the link allows a peer to
/// answer data.
#[test]
fn an_enquiry_measures_the_channel_and_allows_for_a_data_frame() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    let (link, effects) = link.handle(&mut ctx, Event::T3Expired);
    assert_eq!(effects.round_trip, RoundTrip::Begin);
    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 0, Final::Final)),
    );
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(effects.round_trip, RoundTrip::End { allowance: Duration::from_millis(4180) });
}

fn enquiry_answered(kind: SupervisoryKind) -> (Link, LinkContext, RoundTrip) {
    let mut ctx = link_context();
    let (link, _) = send(connected_link(&mut ctx), &mut ctx);
    let (link, _) = send(link, &mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(effects.round_trip, RoundTrip::Begin);
    let answer = remote_to_local::s_response(kind, 1, Final::Final);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(answer));
    (link, ctx, effects.round_trip)
}

#[test]
fn an_srej_with_f_set_measures_nothing_since_it_may_have_crossed_the_enquiry() {
    let (link, mut ctx, round_trip) = enquiry_answered(SupervisoryKind::Srej);
    assert_eq!(round_trip, RoundTrip::Discard);
    let rr = remote_to_local::s_response(SupervisoryKind::Rr, 2, Final::Final);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(effects.round_trip, RoundTrip::None);
}

#[test]
fn an_rr_rnr_or_rej_with_f_set_measures_the_enquiry_it_answers() {
    for kind in [SupervisoryKind::Rr, SupervisoryKind::Rnr, SupervisoryKind::Rej] {
        let (_, _, round_trip) = enquiry_answered(kind);
        let allowance = Duration::from_millis(4180);
        assert_eq!(round_trip, RoundTrip::End { allowance }, "{kind:?}");
    }
}

/// The enquiry T1 running out sends is a fresh command and is
/// timed; the next T1 sends it again, and an answer could be to
/// either.
#[test]
fn an_enquiry_asked_again_measures_nothing() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, _effects) = send(link, &mut ctx);

    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(effects.round_trip, RoundTrip::Begin);
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(effects.round_trip, RoundTrip::Discard);
    let (_link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 0, Final::Final)),
    );
    assert_eq!(effects.round_trip, RoundTrip::None);
}

#[test]
fn the_first_frame_on_a_port_with_a_frame_lifetime_starts_its_timer() {
    let lifetime = Duration::from_millis(200);
    let mut ctx = link_context().with_frame_lifetime(lifetime);
    let link = connected_link(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::LifetimeExpired);
    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(effects.timers, Timers::NONE);

    let (link, effects) = send(link, &mut ctx);
    assert_eq!(
        effects.timers,
        Timers::start(TimerId::T1, ctx.timing.t1())
            .and_stop(TimerId::T3)
            .and_start(TimerId::Lifetime, lifetime)
    );
    let (_, effects) = send(link, &mut ctx);
    assert_eq!(effects.timers, Timers::NONE, "running already");
}

#[test]
fn a_new_frame_waits_while_those_acknowledged_within_a_lifetime_and_the_window_would_wrap() {
    // Mod 8, window 4.  Four acknowledged within a lifetime and the
    // four the peer may keep ahead of V(R) make eight: the peer could
    // then keep a stale copy of one of the four as the new frame,
    // and a stale RR could fall inside the window, so
    // the frame waits until two epochs have forgotten them.
    let lifetime = Duration::from_millis(200);
    let mut ctx = link_context().with_frame_lifetime(lifetime);
    let mut link = connected_link(&mut ctx);
    for _ in 0..4 {
        let (next, effects) = send(link, &mut ctx);
        assert!(!refused(&effects));
        link = next;
    }
    let (link, _effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 4, Final::NotFinal)),
    );

    let (link, effects) = send(link, &mut ctx);
    assert!(refused(&effects), "0 outstanding + a window of 4 + 4 acknowledged is the modulus");

    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(effects.timers, Timers::start(TimerId::Lifetime, lifetime));
    let (link, effects) = send(link, &mut ctx);
    assert!(refused(&effects), "one epoch on, the four are still counted");

    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(effects.timers, Timers::NONE, "nothing outstanding or counted");
    let (_, effects) = send(link, &mut ctx);
    assert!(!refused(&effects), "two epochs on, they are forgotten");
}

#[test]
fn the_lifetime_timer_runs_on_while_a_frame_is_outstanding() {
    // An acknowledgment can only come for a frame that is out, so
    // the timer that forgets it must still be running when it does.
    let lifetime = Duration::from_millis(200);
    let mut ctx = link_context().with_frame_lifetime(lifetime);
    let link = connected_link(&mut ctx);
    let (link, _) = send(link, &mut ctx);
    let restart = Timers::start(TimerId::Lifetime, lifetime);

    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(effects.timers, restart);
    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(effects.timers, restart);

    let (link, _effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal)),
    );
    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(effects.timers, restart, "the acknowledgment is counted a lifetime more");
    let (_, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(effects.timers, Timers::NONE);
}

/// On a port whose medium repeats frames, a copy of the SABM a link
/// answered, arriving within the lifetime, is answered again and does
/// not start the link over.  Once the lifetime has gone
/// by, a SABM does, as 6.3.1 says.
#[test]
fn a_copy_of_the_sabm_a_link_answered_does_not_reset_it_within_the_lifetime() {
    let lifetime = Duration::from_millis(450);
    let mut ctx = link_context().with_frame_lifetime(lifetime);
    let answer = |effects: &Effects| {
        effects.transmit.iter().map(|frame| frame.control()).collect::<Vec<_>>()
    };
    let ua =
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) };
    let (link, effects) =
        Link::Disconnected(Disconnected).handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(
        effects.timers,
        Timers::start(TimerId::T3, ctx.params.idle_timeout).and_start(TimerId::Lifetime, lifetime)
    );
    // The peer has spoken: from here only the lifetime tells a copy.
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(first_i_frame()));

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(effects.indications, vec![], "a copy is not a reset");
    assert_eq!(answer(&effects), vec![ua]);

    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(effects.timers, Timers::start(TimerId::Lifetime, lifetime));
    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(effects.timers, Timers::NONE, "two turns: no copy is left");

    let (_, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert_eq!(effects.indications, vec![unread(), Indication::Error { code: ErrorCode::F }]);
    assert_eq!(answer(&effects), vec![ua]);
}

#[test]
fn a_sabm_that_crossed_ours_and_was_overtaken_by_the_peers_first_i_frame_does_not_reset_the_link() {
    let lifetime = Duration::from_millis(450);
    let mut ctx = link_context().with_version(Version::V20).with_frame_lifetime(lifetime);
    let answer = |effects: &Effects| {
        effects.transmit.iter().map(|frame| frame.control()).collect::<Vec<_>>()
    };
    let ua =
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) };
    let (link, _) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(
        effects.timers,
        Timers::stop(TimerId::T1)
            .and_start(TimerId::T3, ctx.params.idle_timeout)
            .and_start(TimerId::Lifetime, lifetime)
    );
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(first_i_frame()));

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(effects.indications, vec![]);
    assert_eq!(answer(&effects), vec![ua]);

    let (link, _) = link.handle(&mut ctx, Event::LifetimeExpired);
    let (link, _) = link.handle(&mut ctx, Event::LifetimeExpired);
    let (_, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert_eq!(effects.indications, vec![unread(), Indication::Error { code: ErrorCode::F }]);
    assert_eq!(answer(&effects), vec![ua]);
}

/// A copy arriving while the link polls in timer recovery is answered
/// again, and the link goes on recovering.
#[test]
fn a_copy_of_the_sabm_leaves_a_recovering_link_recovering() {
    let lifetime = Duration::from_millis(450);
    let mut ctx = link_context().with_frame_lifetime(lifetime);
    let (link, _) =
        Link::Disconnected(Disconnected).handle(&mut ctx, Event::FrameReceived(sabm_command()));
    let (link, _) = link.handle(&mut ctx, Event::T3Expired);
    assert!(matches!(link, Link::TimerRecovery(_)));

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::TimerRecovery(_)), "still recovering");
    assert_eq!(effects.indications, vec![], "a copy is not a reset");
}

/// The caller's XID reaches an answering station right after its UA,
/// while the link is untouched and the XID's window replaces the
/// windows.  What the lifetime guard remembers goes with the new
/// windows, so a copy of the SABM within the lifetime is still answered
/// again rather than starting the link over.
#[test]
fn a_copy_of_the_sabm_is_answered_again_after_an_xid_on_the_new_link() {
    let lifetime = Duration::from_millis(450);
    let mut ctx = link_context().with_frame_lifetime(lifetime);
    let (link, _) =
        Link::Disconnected(Disconnected).handle(&mut ctx, Event::FrameReceived(sabm_command()));
    // The peer's RR says it holds the link, so from here only the
    // lifetime tells a copy.
    let (link, _) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 0, Final::NotFinal)),
    );

    let mut peer = super::super::xid::XidParams::capabilities(&ctx.params, false);
    peer.window_size_rx = 2;
    let mut xid = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll);
    xid = xid.with_info(Bytes::from(peer.encode()));
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(xid));
    assert_eq!(
        effects.transmit.iter().map(|frame| frame.control()).collect::<Vec<_>>(),
        vec![ControlField::U {
            kind: UnnumberedKind::Xid,
            poll_final: PollFinal::Final(Final::Final),
        }]
    );
    assert_eq!(ctx.params.recovery.window_size().get(), 2, "the XID settled a window of 2");

    // A frame each way, so that a reset would show in V(S) and V(R).
    let (link, _) = send(link, &mut ctx);
    let reply = remote_to_local::i_command(0, 1, b"data");
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(reply));

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert_eq!(
        effects,
        Effects {
            transmit: vec![Frame::response_u(remote(), local(), Unnumbered::Ua, Final::Final)],
            ..Effects::EMPTY
        },
        "a copy is answered again and is not a reset"
    );
    let Link::Connected(connected) = link else {
        panic!("expected Connected, got {link}");
    };
    let one = Seq::new(1, Modulus::Mod8).unwrap();
    assert_eq!((connected.vs(), connected.windows.rx.vr()), (one, one));
}

/// A peer that says it is busy is asked again when T1 runs out, even
/// with nothing outstanding: an RNR that arrives after the RR that
/// withdrew it would otherwise leave the link silent.
#[test]
fn a_busy_peer_is_asked_again_when_nothing_is_outstanding() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let rnr = Frame::response_s(
        local(),
        remote(),
        urf_protocol::ax25::SupervisoryKind::Rnr,
        urf_protocol::ax25::Seq::zero(urf_protocol::ax25::Modulus::Mod8),
        Final::NotFinal,
    );
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rnr));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3));

    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)));
    assert_eq!(
        effects.transmit.iter().map(|f| f.control()).collect::<Vec<_>>(),
        vec![ControlField::S {
            kind: urf_protocol::ax25::SupervisoryKind::Rr,
            nr: urf_protocol::ax25::Seq::zero(urf_protocol::ax25::Modulus::Mod8),
            poll_final: PollFinal::Poll(Poll::Poll),
        }]
    );
}

#[test]
fn without_a_frame_lifetime_nothing_waits_for_acknowledgments_to_age() {
    let mut ctx = link_context();
    let mut link = connected_link(&mut ctx);
    for _ in 0..4 {
        link = send(link, &mut ctx).0;
    }
    let (mut link, _effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 4, Final::NotFinal)),
    );
    for _ in 0..3 {
        link = send(link, &mut ctx).0;
    }
    let (link, _effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 7, Final::NotFinal)),
    );

    let (_, effects) = send(link, &mut ctx);
    assert!(!refused(&effects));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3));
}

// --- SabmeSent: T1 expired → retry ---

#[test]
fn a_t1_with_the_sabme_out_asks_again() {
    let mut ctx = link_context();
    ctx.version = Version::V20Plus;
    let link = Link::Disconnected(Disconnected);
    let (link, _effects) = link.handle(&mut ctx, Event::ConnectRequest);
    assert!(matches!(link, Link::SabmeSent(_)));

    // T1 expired with retries remaining → the SABME again.
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::SabmeSent(_)));
    let frame = sent_alone(&effects);
    // Retransmits the SABME.
    assert!(matches!(
        frame.control(),
        ControlField::U {
            kind: UnnumberedKind::Sabme | UnnumberedKind::Sabm,
            poll_final: PollFinal::Poll(Poll::Poll),
        }
    ));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
}

// --- AwaitingRelease: T1 expired → retry ---

#[test]
fn awaiting_release_t1_expired_retry() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    // Disconnect → AwaitingRelease.
    let (link, _effects) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert!(matches!(link, Link::AwaitingRelease(_)));

    // T1 expired → retry, stays in AwaitingRelease.
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::AwaitingRelease(_)));
    let frame = sent_alone(&effects);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Disc, poll_final: PollFinal::Poll(Poll::Poll) }
    );
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
}

// --- Connected: T1 expired → TimerRecovery ---

#[test]
fn connected_t1_expired_enters_timer_recovery() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    // T1 expired in Connected → enters TimerRecovery.
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)));
    // Enquiry RR P=1 sent.
    let frame = sent_alone(&effects);
    assert!(matches!(
        frame.control(),
        ControlField::S { kind: SupervisoryKind::Rr, poll_final: PollFinal::Poll(Poll::Poll), .. }
    ));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
}

/// The N(S) of each I frame in `frames`, in order.
fn sent_ns(frames: &[Frame]) -> Vec<u8> {
    frames
        .iter()
        .filter_map(|frame| match frame.control() {
            ControlField::I { ns, .. } => Some(ns.value()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_peer_that_answers_every_enquiry_and_acknowledges_nothing_is_given_up_on_at_n2() {
    let mut ctx = link_context();
    let (mut link, _) = send(connected_link(&mut ctx), &mut ctx);
    for _ in 0..ctx.params.max_retries {
        let (asked, _) = link.handle(&mut ctx, Event::T1Expired);
        let (answered, effects) = asked.handle(
            &mut ctx,
            Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 0, Final::Final)),
        );
        assert!(matches!(answered, Link::TimerRecovery(_)), "still recovering");
        assert_eq!(sent_ns(&effects.transmit), [0]);
        assert_eq!(
            effects.timers,
            Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3)
        );
        link = answered;
    }
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::Disconnected(_)));
}

#[test]
fn a_final_response_naming_a_frame_never_sent_is_error_j_and_recovery_goes_on() {
    let mut ctx = link_context();
    let (link, _) = send(connected_link(&mut ctx), &mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);

    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 5, Final::Final)),
    );
    assert!(matches!(link, Link::TimerRecovery(_)));
    assert_eq!(
        effects,
        Effects { indications: vec![Indication::Error { code: ErrorCode::J }], ..Effects::EMPTY }
    );
}

// --- Connected: T2 expired → sends RR if ack pending ---

#[test]
fn connected_t2_expired_sends_rr_when_ack_pending() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    // Receive an I-frame to set ack_pending = true.
    let i_frame = remote_to_local::i_command(0, 0, b"data");
    let (mut link, _effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
    // Taken by the session is what makes it acknowledged.
    let Link::Connected(ref mut connected) = link else {
        panic!("expected Connected");
    };
    let _ = connected.take_rx_data(&ctx).expect("the frame");

    // T2 expired → sends RR with pending ack.
    let (link, effects) = link.handle(&mut ctx, Event::T2Expired);
    assert!(matches!(link, Link::Connected(_)));
    let frames = effects.transmit;
    assert_eq!(frames.len(), 1);
    let frame = &frames[0];
    assert!(matches!(frame.control(), ControlField::S { kind: SupervisoryKind::Rr, .. }));
}

#[test]
fn a_rej_says_what_an_owed_acknowledgment_would_and_t2_sends_nothing_after_it() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let in_sequence = remote_to_local::i_command(0, 0, b"zero");
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(in_sequence));
    let past_a_gap = remote_to_local::i_command(2, 0, b"two");
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(past_a_gap));
    let one = Seq::new(1, Modulus::Mod8).unwrap();
    assert_eq!(
        effects.transmit,
        [Frame::response_s(remote(), local(), SupervisoryKind::Rej, one, Final::NotFinal)]
    );
    let (_, effects) = link.handle(&mut ctx, Event::T2Expired);
    assert_eq!(effects, Effects::EMPTY);
}

#[test]
fn a_frame_out_of_sequence_while_a_rej_stands_is_owed_no_acknowledgment() {
    let mut ctx = link_context();
    let mut link = connected_link(&mut ctx);
    for ns in [1, 2] {
        let frame = remote_to_local::i_command(ns, 0, b"past the gap");
        link = link.handle(&mut ctx, Event::FrameReceived(frame)).0;
    }
    let (link, effects) = link.handle(&mut ctx, Event::T2Expired);
    assert_eq!(effects, Effects::EMPTY);

    let missing = remote_to_local::i_command(0, 0, b"zero");
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(missing));
    let (_, effects) = link.handle(&mut ctx, Event::T2Expired);
    let three = Seq::new(3, Modulus::Mod8).unwrap();
    assert_eq!(
        effects.transmit,
        [Frame::response_s(remote(), local(), SupervisoryKind::Rr, three, Final::NotFinal)]
    );
}

fn i_frame_with(dst_c: bool, src_c: bool) -> Frame {
    let mut octets = remote_to_local::i_command(0, 0, b"data").encode().to_vec();
    for (ssid_octet, c) in [(6, dst_c), (13, src_c)] {
        octets[ssid_octet] = octets[ssid_octet] & 0x7f | u8::from(c) << 7;
    }
    Frame::parse(&octets).unwrap()
}

#[test]
fn an_i_frame_that_is_a_response_is_discarded_as_error_s() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame_with(false, true)));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    let code = super::super::state::ErrorCode::S;
    assert_eq!(
        effects,
        Effects { indications: vec![Indication::Error { code }], ..Effects::EMPTY }
    );

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame_with(true, false)));
    assert_eq!(effects.indications, []);
    assert_eq!(link.connected().unwrap().windows.rx.vr(), Seq::new(1, Modulus::Mod8).unwrap());
}

#[test]
fn an_i_frame_that_is_a_response_leaves_a_recovering_link_recovering() {
    let mut ctx = link_context();
    let (link, _) = send(connected_link(&mut ctx), &mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame_with(false, true)));
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    let code = super::super::state::ErrorCode::S;
    assert_eq!(
        effects,
        Effects { indications: vec![Indication::Error { code }], ..Effects::EMPTY }
    );
}

#[test]
fn an_i_frame_of_a_version_1_station_is_taken() {
    for both in [false, true] {
        let mut ctx = link_context();
        let link = connected_link(&mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame_with(both, both)));
        assert_eq!(effects.indications, []);
        assert_eq!(link.connected().unwrap().windows.rx.vr(), Seq::new(1, Modulus::Mod8).unwrap());
    }
}

/// An I frame filed in timer recovery is owed an acknowledgment as one
/// filed in Connected is, and T2 sends it: SDL C4.5's LM-SEIZE confirm
/// with acknowledge pending, and Linux's ax25_std_t2timer_expiry in any
/// state.
#[test]
fn t2_acknowledges_what_arrived_in_timer_recovery() {
    let mut ctx = link_context();
    let (link, _) = send(connected_link(&mut ctx), &mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    let zero = Seq::zero(Modulus::Mod8);
    let i_frame = Frame::command_i(
        local(),
        remote(),
        zero,
        zero,
        Poll::NoPoll,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::from_static(b"data"),
    );
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(i_frame));

    let (link, effects) = link.handle(&mut ctx, Event::T2Expired);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    assert_eq!(
        effects.transmit,
        [Frame::response_s(
            remote(),
            local(),
            SupervisoryKind::Rr,
            Seq::new(1, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )]
    );
}

// --- Connected: T3 expired → enters TimerRecovery ---

#[test]
fn connected_t3_expired_enters_timer_recovery() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    // T3 expired → enters TimerRecovery, RR P=1 enquiry sent.
    let (link, effects) = link.handle(&mut ctx, Event::T3Expired);
    assert!(matches!(link, Link::TimerRecovery(_)));
    let frames = effects.transmit;
    assert_eq!(frames.len(), 1);
    let frame = &frames[0];
    assert!(matches!(
        frame.control(),
        ControlField::S { kind: SupervisoryKind::Rr, poll_final: PollFinal::Poll(Poll::Poll), .. }
    ));
    // T3 stopped, T1 started.
    assert_eq!(effects.timers, Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.timing.t1()));
}

/// How many enquiries, RR commands with P set, `frames` holds.
fn enquiries(frames: &[Frame]) -> usize {
    frames
        .iter()
        .filter(|frame| {
            matches!(
                frame.control(),
                ControlField::S {
                    kind: SupervisoryKind::Rr,
                    poll_final: PollFinal::Poll(Poll::Poll),
                    ..
                }
            )
        })
        .count()
}

/// The enquiries a link makes from `event` until it gives up on a
/// silent peer.
fn enquiries_until_given_up(event: Event) -> usize {
    let mut ctx = link_context();
    let (mut link, effects) = connected_link(&mut ctx).handle(&mut ctx, event);
    let mut asked = enquiries(&effects.transmit);
    for _ in 0..=ctx.params.max_retries {
        let (next, effects) = link.handle(&mut ctx, Event::T1Expired);
        asked += enquiries(&effects.transmit);
        link = next;
        if matches!(link, Link::Disconnected(_)) {
            return asked;
        }
    }
    panic!("never gave up");
}

#[test]
fn a_silent_peer_is_asked_n2_times_whether_t1_or_t3_began_it() {
    let ctx = link_context();
    let n2 = usize::from(ctx.params.max_retries);
    assert_eq!(enquiries_until_given_up(Event::T1Expired), n2);
    assert_eq!(enquiries_until_given_up(Event::T3Expired), n2);
}

// --- Connected: DISC received → Disconnected ---

#[test]
fn connected_disc_received_disconnects() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
    assert!(matches!(link, Link::Disconnected(_)));
    // UA sent.
    let frame = sent_alone(&effects);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );
    // Disconnect indication.
    assert!(matches!(effects.indications[..], [Indication::Disconnect { .. }]));
}

// --- Connected: SABM received → link reset ---

#[test]
fn connected_sabm_resets_link() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    // The peer has spoken on the link: a SABM now is no repeat.
    let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(first_i_frame()));

    // Send data to advance state.
    let (link, _effects) = link.handle(
        &mut ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"before")),
    );
    assert!(matches!(link, Link::Connected(_)));

    // SABM received → stays Connected but resets (error F).
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)));
    // Error F indication.
    assert_eq!(
        effects.indications,
        vec![unread(), Indication::Error { code: super::super::state::ErrorCode::F }]
    );
    // UA response sent via tx_window.
    let frames = effects.transmit;
    assert_eq!(frames.len(), 1);
    let frame = &frames[0];
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );
}

// --- A command with no link to act on (SDL state 0) ---

fn stray(frame: Frame) -> Effects {
    let mut ctx = link_context();
    Link::answer_disconnected(&mut ctx, frame)
}

fn dm_with(f: Final) -> Vec<Frame> {
    vec![Frame::response_u(remote(), local(), Unnumbered::Dm, f)]
}

fn stray_s(kind: SupervisoryKind, poll: Poll) -> Frame {
    Frame::command_s(local(), remote(), kind, Seq::zero(Modulus::Mod8), poll)
}

#[test]
fn a_stray_rr_command_is_answered_dm_with_f_copied_from_p() {
    let effects = stray(stray_s(SupervisoryKind::Rr, Poll::Poll));
    assert_eq!(effects.transmit, dm_with(Final::Final));
    assert!(effects.indications.is_empty());
    let effects = stray(stray_s(SupervisoryKind::Rr, Poll::NoPoll));
    assert_eq!(effects.transmit, dm_with(Final::NotFinal));
}

#[test]
fn stray_rnr_and_rej_commands_are_answered_dm_too() {
    for kind in [SupervisoryKind::Rnr, SupervisoryKind::Rej] {
        let effects = stray(stray_s(kind, Poll::Poll));
        assert_eq!(effects.transmit, dm_with(Final::Final), "{kind:?}");
    }
}

#[test]
fn a_stray_i_frame_is_answered_dm_with_f_copied_from_p() {
    let i_frame = remote_to_local::i_command(0, 0, b"lost");
    let effects = stray(i_frame);
    assert_eq!(effects.transmit, dm_with(Final::NotFinal));
    assert!(effects.indications.is_empty(), "nothing is delivered from a link that does not exist");
}

#[test]
fn a_stray_response_or_srej_gets_no_answer() {
    assert_eq!(stray(rr_response(Final::Final)), Effects::EMPTY);
    assert_eq!(stray(ua_response()).transmit, vec![]);
    assert_eq!(stray(dm_response()), Effects::EMPTY);
    assert_eq!(
        stray(stray_s(SupervisoryKind::Srej, Poll::Poll)),
        Effects::EMPTY,
        "an SREJ's P bit is not a poll"
    );
}

#[test]
fn unhandled_frame_while_a_sabme_is_out_is_noop() {
    let mut ctx = link_context();
    ctx.version = Version::V20Plus;
    let link = Link::Disconnected(Disconnected);
    let (link, _effects) = link.handle(&mut ctx, Event::ConnectRequest);
    assert!(matches!(link, Link::SabmeSent(_)));

    // An I-frame with no link → catch-all no-op.
    let i_frame = remote_to_local::i_command(0, 0, b"stray");
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
    assert!(matches!(link, Link::SabmeSent(_)));
    assert_eq!(effects, Effects::EMPTY);
}

// --- Helpers for new tests ---

fn sabme_command() -> Frame {
    remote_to_local::u_command(Unnumbered::Sabme, Poll::Poll)
}

/// The DM that refuses a SABME: a response to the peer, F echoing P.
fn dm_refusing() -> Frame {
    Frame::response_u(remote(), local(), Unnumbered::Dm, Final::Final)
}

/// A context for a link that speaks v2.0 only.
fn v20_only_ctx() -> LinkContext {
    link_context().with_version(Version::V20)
}

/// Drive a v2.0-only link from Disconnected to Connected: SABM, UA.
fn connected_v20_link(ctx: &mut LinkContext) -> Link {
    let link = Link::Disconnected(Disconnected);
    let (link, _effects) = link.handle(ctx, Event::ConnectRequest);
    let (link, effects) = link.handle(ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
    link
}

// --- A frame for a station with no link ---

#[test]
fn a_sabm_nobody_will_take_is_refused_with_f_copied_from_p() {
    let mut ctx = link_context();
    let sabm = Frame::command_u(local(), remote(), Unnumbered::Sabm, Poll::NoPoll);
    let effects = Link::answer_disconnected(&mut ctx, sabm);
    assert_eq!(
        effects.transmit,
        vec![Frame::response_u(remote(), local(), Unnumbered::Dm, Final::NotFinal)]
    );
    assert_eq!(effects.indications, vec![Indication::ConnectRefused]);
}

#[test]
fn a_disc_with_no_link_is_answered_dm_with_f_copied_from_p() {
    let mut ctx = link_context();
    let effects = Link::answer_disconnected(
        &mut ctx,
        remote_to_local::u_command(Unnumbered::Disc, Poll::Poll),
    );
    assert_eq!(effects.transmit, vec![dm_refusing()]);
    assert!(effects.indications.is_empty());
}

#[test]
fn a_polled_ui_frame_with_no_link_is_answered_dm() {
    let mut ctx = link_context();
    let effects = Link::answer_disconnected(&mut ctx, ui_frame(b"hello", Poll::Poll));
    assert_eq!(effects, Effects { transmit: vec![dm_refusing()], ..Effects::EMPTY });
}

#[test]
fn a_ui_frame_with_no_link_and_no_poll_is_not_answered() {
    let mut ctx = link_context();
    let effects = Link::answer_disconnected(&mut ctx, ui_frame(b"hello", Poll::NoPoll));
    assert_eq!(effects, Effects::EMPTY);
}

fn test_command(info: &'static [u8], poll: Poll) -> Frame {
    remote_to_local::u_command(Unnumbered::Test, poll).with_info(Bytes::from_static(info))
}

fn our_test_response(info: &'static [u8], f: Final) -> Effects {
    let response = Frame::response_u(remote(), local(), Unnumbered::Test, f);
    Effects { transmit: vec![response.with_info(Bytes::from_static(info))], ..Effects::EMPTY }
}

#[test]
fn a_test_command_is_answered_test_with_its_information() {
    let answer = stray(test_command(b"the quick brown fox", Poll::Poll));
    assert_eq!(answer, our_test_response(b"the quick brown fox", Final::Final));
}

#[test]
fn a_test_command_without_p_is_answered_test_without_f() {
    let answer = stray(test_command(b"the quick brown fox", Poll::NoPoll));
    assert_eq!(answer, our_test_response(b"the quick brown fox", Final::NotFinal));
}

#[test]
fn a_test_command_with_no_information_is_answered_test_with_none() {
    assert_eq!(stray(test_command(b"", Poll::Poll)), our_test_response(b"", Final::Final));
}

#[test]
fn a_test_response_is_answered_with_nothing() {
    let response = remote_to_local::u_response(Unnumbered::Test, Final::Final)
        .with_info(Bytes::from_static(b"the quick brown fox"));
    assert_eq!(stray(response), Effects::EMPTY);
}

// --- A SABME the link will not take ---

#[test]
fn a_v20_only_link_refuses_a_sabme_while_disconnected_and_says_so() {
    let mut ctx = v20_only_ctx();
    let link = Link::Disconnected(Disconnected);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme_command()));
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(effects.transmit, vec![dm_refusing()]);
    assert_eq!(effects.timers, Timers::NONE);
    assert_eq!(
        effects.indications,
        vec![Indication::ConnectRefused],
        "the daemon must hear that the call was refused"
    );
    assert_eq!(ctx.params.modulus(), Modulus::Mod8, "and nothing was renegotiated");
}

#[test]
fn a_v20_only_link_refuses_a_sabme_while_connected_and_comes_down() {
    let mut ctx = v20_only_ctx();
    let link = connected_v20_link(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme_command()));
    assert!(
        matches!(link, Link::Disconnected(_)),
        "a reset to a version we cannot speak ends the link"
    );
    assert_eq!(effects.transmit, vec![dm_refusing()]);
    assert_eq!(effects.timers, Timers::stop(TimerId::T1).and_stop(TimerId::T3));
    assert_eq!(
        effects.indications,
        vec![Indication::ConnectRefused],
        "the daemon must hear that the link was refused a reset"
    );
    assert_eq!(ctx.params.modulus(), Modulus::Mod8);
}

#[test]
fn a_v20_only_link_refuses_a_sabme_while_recovering_and_comes_down() {
    let mut ctx = v20_only_ctx();
    let link = connected_v20_link(&mut ctx);
    let (link, _effects) = link.handle(&mut ctx, Event::T3Expired);
    assert!(matches!(link, Link::TimerRecovery(_)));
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme_command()));
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(effects.transmit, vec![dm_refusing()]);
    assert_eq!(effects.timers, Timers::stop(TimerId::T1).and_stop(TimerId::T3));
    assert_eq!(effects.indications, vec![Indication::ConnectRefused]);
    assert_eq!(ctx.params.modulus(), Modulus::Mod8);
}

fn dm_response() -> Frame {
    remote_to_local::u_response(Unnumbered::Dm, Final::Final)
}

fn ui_frame(info: &[u8], poll: Poll) -> Frame {
    Frame::command_u(local(), remote(), Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3), poll)
        .with_info(Bytes::copy_from_slice(info))
}

fn rr_response(final_bit: Final) -> Frame {
    Frame::response_s(
        local(),
        remote(),
        urf_protocol::ax25::SupervisoryKind::Rr,
        urf_protocol::ax25::Seq::zero(urf_protocol::ax25::Modulus::Mod8),
        final_bit,
    )
}

fn rr_command() -> Frame {
    Frame::command_s(
        local(),
        remote(),
        urf_protocol::ax25::SupervisoryKind::Rr,
        urf_protocol::ax25::Seq::zero(urf_protocol::ax25::Modulus::Mod8),
        Poll::NoPoll,
    )
}

/// Drive link into AwaitingRelease via connected_link → DisconnectRequest.
fn awaiting_release_link(ctx: &mut LinkContext) -> Link {
    let link = connected_link(ctx);
    let (link, _effects) = link.handle(ctx, Event::DisconnectRequest);
    assert!(matches!(link, Link::AwaitingRelease(_)));
    link
}

/// Drive link into TimerRecovery via connected_link → T1Expired.
fn timer_recovery_link(ctx: &mut LinkContext) -> Link {
    let link = connected_link(ctx);
    let (link, _effects) = link.handle(ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)));
    link
}

#[test]
fn a_recovering_link_sends_new_data_while_its_window_is_open() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, data(b"one"));
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    assert_eq!(said(&effects.transmit), vec![our_text(0, b"one")]);
    assert_eq!(effects.timers, Timers::NONE);
    assert_eq!(effects.round_trip, RoundTrip::None);
    assert_eq!(effects.indications, vec![]);
}

#[test]
fn a_recovering_link_hands_back_data_for_a_busy_peer() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);
    let rnr = Frame::command_s(
        local(),
        remote(),
        SupervisoryKind::Rnr,
        Seq::zero(Modulus::Mod8),
        Poll::NoPoll,
    );
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(rnr));
    let (link, effects) = link.handle(&mut ctx, data(b"one"));
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    assert_eq!(effects.transmit, vec![]);
    assert_eq!(
        effects.indications,
        vec![Indication::DataRequestRejected {
            pid: urf_protocol::ax25::Pid::NoLayer3,
            data: Bytes::from_static(b"one"),
        }]
    );
}

// --- Disconnected + XID: what this station can do ---

/// LinBPQ's XID command as L2SENDXID writes it, with a window of 2: its
/// classes and HDLC field most significant octet first, and its receive
/// limit, 256 octets, in two.
const LINBPQ_XID: [u8; 20] = [
    0x82, 0x80, 0x00, 0x10, //
    0x02, 0x02, 0x00, 0x21, //
    0x03, 0x03, 0x22, 0xA4, 0x86, //
    0x06, 0x02, 0x08, 0x00, //
    0x08, 0x01, 0x02,
];

/// Section 6.3.2: the responder answers with what both accept, the
/// lesser of the two, and both set up from the answer.  A peer that
/// XIDs before its SABM, as LinBPQ opens every link, gets a link with
/// its window and modulus, and our answer says them.
#[test]
fn a_peer_that_xids_first_gets_the_lesser_of_the_two_and_its_sabm_makes_the_link_with_it() {
    let mut ctx = LinkContext::new(
        local(),
        remote(),
        NegotiatedParams::from(Configured {
            window_size: Mod8Window::new(7).unwrap(),
            max_info_len: NonZeroU16::new(512).unwrap(),
            ..Default::default()
        }),
        NonZeroU32::new(1200).unwrap(),
    );
    let mut xid = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll);
    xid = xid.with_info(Bytes::from_static(&LINBPQ_XID));

    let (link, effects) =
        Link::Disconnected(Disconnected).handle(&mut ctx, Event::FrameReceived(xid));

    assert!(matches!(link, Link::XidAnswered(_)), "{link}");
    let [answer] = &effects.transmit[..] else {
        panic!("an XID response, got {:?}", effects.transmit);
    };
    let said = super::super::xid::XidParams::parse(answer.info()).expect("our own XID");
    assert_eq!(
        (said.supports_mod128(), said.window_size_rx, said.i_field_length_rx),
        (false, 2, 256),
        "the answer says modulo 8, its window and its I field"
    );

    let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    let Link::Connected(connected) = &link else {
        panic!("connected, got {link}");
    };
    assert_eq!(connected.windows.rx.capacity(), 2);
    assert_eq!(
        (
            ctx.params.modulus(),
            ctx.params.recovery.window_size().get(),
            ctx.params.max_info_len.get()
        ),
        (Modulus::Mod8, 2, 256)
    );
}

#[test]
fn an_xid_command_with_no_link_is_answered_with_what_this_station_can_do() {
    // LinBPQ opens a link to a node it has heard by asking with
    // XID before any SABM, which is what AX.25 2.2 has XID for.
    // Ignoring it left LinBPQ asking to its retry limit and no
    // link was ever made.
    let mut ctx = link_context();
    let link = Link::Disconnected(Disconnected);

    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_command(Unnumbered::Xid, Poll::Poll)),
    );
    assert!(matches!(link, Link::XidAnswered(_)), "the link waits for the SABM(E)");
    let [answer] = &effects.transmit[..] else {
        panic!("an XID response, got {:?}", effects.transmit);
    };
    assert_eq!(
        answer.control(),
        ControlField::U { kind: UnnumberedKind::Xid, poll_final: PollFinal::Final(Final::Final) }
    );
    assert_eq!(answer.command_response(), CommandResponse::Response);

    // What it says is what we would bring to a link, not what the
    // port's defaults happen to run at: this station opens with
    // SABME, so it says modulo 128.
    let said = super::super::xid::XidParams::parse(answer.info()).expect("our own XID");
    assert!(said.supports_mod128(), "we would take a v2.2 link");
    assert_eq!(said.window_size_rx, ctx.params.recovery.window_size().get());
    assert_eq!(said.i_field_length_rx, ctx.params.max_info_len.get());

    // And an XID with nothing in it settles nothing: the modulus is
    // still what the SABM(E) that follows will say.
    assert_eq!(ctx.params.modulus(), Modulus::Mod8);
    assert!(effects.indications.is_empty());
}

#[test]
fn an_xid_command_with_no_link_says_v2_0_where_that_is_all_we_speak() {
    let mut ctx = v20_only_ctx();
    let link = Link::Disconnected(Disconnected);

    let (_link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_command(Unnumbered::Xid, Poll::Poll)),
    );
    let [answer] = &effects.transmit[..] else {
        panic!("an XID response, got {:?}", effects.transmit);
    };
    let said = super::super::xid::XidParams::parse(answer.info()).expect("our own XID");
    assert!(!said.supports_mod128(), "a peer we speak v2.0 to is not offered v2.2");
}

#[test]
fn an_xid_response_with_no_link_is_answered_with_nothing() {
    // Nothing asked for it, so there is nothing to say.
    let mut ctx = link_context();
    let link = Link::Disconnected(Disconnected);

    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_response(Unnumbered::Xid, Final::Final)),
    );
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(effects, Effects::EMPTY);
}

/// A UA that arrives on a link it is already the answer to is
/// reported as error C, "unexpected UA in states 3, 4 or 5", and
/// nothing else happens: the numbers stand, nothing is sent, and no
/// connection is established that is established already.  A
/// packet-switched network duplicates and reorders, and JNOS2's own
/// lapb.c records what acting on the duplicate costs.
#[test]
fn a_second_ua_on_a_link_that_is_up_is_reported_and_changes_nothing() {
    fn numbers(link: &Link) -> (u8, u8) {
        match link {
            Link::Connected(c) => (c.vs().value(), c.va().value()),
            _ => panic!("expected a link that is up"),
        }
    }

    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let before = numbers(&link);

    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_response(Unnumbered::Ua, Final::Final)),
    );
    assert!(matches!(link, Link::Connected(_)), "still the same link");
    assert_eq!(
        effects,
        Effects { indications: vec![Indication::Error { code: ErrorCode::C }], ..Effects::EMPTY },
        "reported, and nothing sent"
    );
    assert_eq!(numbers(&link), before, "and nothing renumbered");
    assert!(effects.transmit.is_empty(), "and nothing asked again");

    // The same during timer recovery, where a duplicate is likeliest.
    let link = timer_recovery_link(&mut ctx);
    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_response(Unnumbered::Ua, Final::Final)),
    );
    assert!(matches!(link, Link::TimerRecovery(_)));
    assert_eq!(
        effects,
        Effects { indications: vec![Indication::Error { code: ErrorCode::C }], ..Effects::EMPTY }
    );
}

// --- Arm 1: Disconnected + SABME received → Connected ---

#[test]
fn disconnected_sabme_received_connects() {
    let mut ctx = link_context();
    let link = Link::Disconnected(Disconnected);

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme_command()));
    assert!(matches!(link, Link::Connected(_)));
    // The UA, and nothing else: the station that answered a SABME
    // asks nothing, 4.3.3.2 making its UA the acceptance of modulo
    // 128 and the defaults standing for the rest.
    assert!(!effects.transmit.is_empty());
    let frames = effects.transmit;
    assert_eq!(frames.len(), 1);
    assert_eq!(
        frames[0].control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );
    assert_eq!(effects.indications, vec![Indication::Connect { remote: id("N7LEM") }]);
    // T3 started for idle supervision.
    assert_eq!(effects.timers, Timers::start(TimerId::T3, ctx.params.idle_timeout));
}

/// A SABM is answered with the UA and nothing else.
#[test]
fn disconnected_sabm_received_sends_only_the_ua() {
    let mut ctx = link_context();
    let link = Link::Disconnected(Disconnected);

    let (_link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll)),
    );
    let frames = effects.transmit;
    assert_eq!(frames.len(), 1);
    assert_eq!(
        frames[0].control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );
}

// --- Arm 2: Disconnected + DISC received → stays Disconnected, DM sent ---

#[test]
fn disconnected_disc_received_sends_dm() {
    let mut ctx = link_context();
    let link = Link::Disconnected(Disconnected);

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
    assert!(matches!(link, Link::Disconnected(_)));
    // DM response sent.
    let frame = sent_alone(&effects);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Dm, poll_final: PollFinal::Final(Final::Final) }
    );
    // No indication — peer sent DISC but we were already disconnected.
    assert!(effects.indications.is_empty());
}

// --- Arm 4: a DM to the SABME falls back, and a DM to the SABM refuses ---

#[test]
fn awaiting_connection_dm_mod8_disconnects() {
    let mut ctx = link_context();
    // The XID drew DM and the tentative SABME is out.
    let link = trying_sabme(&mut ctx);
    // DM, and T1 → falls back to the SABM.
    let (link, effects) = refused_and_waited(&mut ctx, link, Unnumbered::Dm);
    assert!(matches!(link, Link::SabmSent(_)));
    // SABM fallback command sent.
    let frame = sent_alone(&effects);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) }
    );
    // Second DM when already in Mod8: the peer has refused, and
    // that is a disconnect the peer began.
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(effects.indications, vec![Indication::Disconnect { remote: remote() }]);
}

// --- Arm 5: T1 to the retry limit → GiveUp ---

fn sent_kinds(effects: &Effects) -> Vec<Option<UnnumberedKind>> {
    effects
        .transmit
        .iter()
        .map(|frame| match frame.control() {
            ControlField::U { kind, .. } => Some(kind),
            _ => None,
        })
        .collect()
}

#[test]
fn a_call_given_two_tries_sends_its_xid_twice_and_gives_up_at_the_second_t1() {
    let mut ctx = link_context().with_call_tries(std::num::NonZeroU8::new(2));
    let (link, first) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let (link, second) = link.handle(&mut ctx, Event::T1Expired);
    let (link, last) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(sent_kinds(&first), vec![Some(UnnumberedKind::Xid)]);
    assert_eq!(sent_kinds(&second), vec![Some(UnnumberedKind::Xid)]);
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(sent_kinds(&last), vec![]);
    assert_eq!(
        last.indications,
        vec![Indication::Error { code: super::super::state::ErrorCode::G }]
    );
}

#[test]
fn a_call_given_two_tries_counts_the_t1_expiries_of_its_xid_and_its_sabm_together() {
    let mut ctx = link_context().with_call_tries(std::num::NonZeroU8::new(2));
    let (link, _xid) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let (link, _xid_again) = link.handle(&mut ctx, Event::T1Expired);
    let answer = xid_response(&ctx);
    let (link, asked) = link.handle(&mut ctx, Event::FrameReceived(answer));
    assert_eq!(sent_kinds(&asked), vec![Some(UnnumberedKind::Sabme)]);
    let (link, last) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(sent_kinds(&last), vec![]);
}

#[test]
fn a_link_asking_for_a_connection_says_which_attempt_is_out_and_how_many_there_can_be() {
    let mut ctx = link_context().with_version(Version::V20);
    let idle = Link::Disconnected(Disconnected);
    assert_eq!(idle.attempt(&ctx), None);
    let (link, _sabm) = idle.handle(&mut ctx, Event::ConnectRequest);
    assert_eq!(link.attempt(&ctx), Some(Attempt { number: 1, of: 10 }));
    let (link, _sabm) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(link.attempt(&ctx), Some(Attempt { number: 2, of: 10 }));
    let (link, _up) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert_eq!(link.attempt(&ctx), None);
}

#[test]
fn a_window_set_on_a_link_bounds_what_is_out_and_never_passes_the_one_agreed() {
    let asked = |k| crate::seq::Window::new(k).unwrap();
    let mut ctx = link_context();
    assert_eq!(Link::Disconnected(Disconnected).window(&ctx), 4, "what the port gives");
    let mut link = connected_link(&mut ctx);
    assert_eq!(link.window(&ctx), 4);

    link.hold_at_most(&mut ctx, asked(2));
    assert_eq!(link.window(&ctx), 2);
    assert_eq!(link.at_once(), std::num::NonZeroU8::new(2));
    assert_eq!(Link::Disconnected(Disconnected).at_once(), None);
    let mut out = Vec::new();
    for _ in 0..3 {
        let (next, effects) = send(link, &mut ctx);
        link = next;
        out.push(effects.transmit.len());
    }
    assert_eq!(out, [1, 1, 0]);

    link.hold_at_most(&mut ctx, asked(100));
    assert_eq!(link.window(&ctx), 4);
}

#[test]
fn a_link_counts_the_frames_it_sends_again_once() {
    let mut ctx = link_context();
    assert_eq!(Link::Disconnected(Disconnected).take_sent_again(), 0);
    let mut link = connected_link(&mut ctx);
    for _ in 0..3 {
        link = send(link, &mut ctx).0;
    }
    assert_eq!(link.take_sent_again(), 0);
    let rej = remote_to_local::s_response(SupervisoryKind::Rej, 1, Final::NotFinal);
    let (mut link, again) = link.handle(&mut ctx, Event::FrameReceived(rej));
    assert_eq!(again.transmit.len(), 2);
    assert_eq!((link.take_sent_again(), link.take_sent_again()), (2, 0));
}

#[test]
fn the_tries_a_call_is_given_bound_its_attempts_and_its_xid_spends_them() {
    let mut ctx = link_context().with_call_tries(std::num::NonZeroU8::new(4));
    let (link, _xid) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    assert_eq!(link.attempt(&ctx), None);
    let (link, _xid_again) = link.handle(&mut ctx, Event::T1Expired);
    let answer = xid_response(&ctx);
    let (link, _sabme) = link.handle(&mut ctx, Event::FrameReceived(answer));
    assert_eq!(link.attempt(&ctx), Some(Attempt { number: 1, of: 3 }));
    let (link, _sabme) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(link.attempt(&ctx), Some(Attempt { number: 2, of: 3 }));
}

// --- Arm 6: AwaitingRelease + UA received → Disconnected ---

#[test]
fn awaiting_release_ua_received_disconnects() {
    let mut ctx = link_context();
    let link = awaiting_release_link(&mut ctx);

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(effects.indications, vec![Indication::DisconnectConfirm]);
    assert_eq!(effects.timers, Timers::stop(TimerId::T1));
}

// --- Arm 7: AwaitingRelease + DM received → Disconnected ---

#[test]
fn awaiting_release_dm_received_disconnects() {
    let mut ctx = link_context();
    let link = awaiting_release_link(&mut ctx);

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(effects.indications, vec![Indication::DisconnectConfirm]);
    assert_eq!(effects.timers, Timers::stop(TimerId::T1));
}

/// Both ends hung up at once: our DISC and the peer's crossed.  The
/// peer's is answered UA, F as its P, and the link still waits for the
/// answer to ours (AX.25 2.2 C4.3; JNOS2 does it), so the
/// peer is not left to retry its DISC into silence.
#[test]
fn awaiting_release_answers_a_crossing_disc_with_ua_and_keeps_waiting() {
    let mut ctx = link_context();
    let link = awaiting_release_link(&mut ctx);

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
    assert!(matches!(link, Link::AwaitingRelease(_)), "{link}");
    assert_eq!(
        effects,
        Effects {
            transmit: vec![Frame::response_u(remote(), local(), Unnumbered::Ua, Final::Final)],
            ..Effects::EMPTY
        }
    );
}

// --- Arm 8: AwaitingRelease + unhandled frame → no-op ---

#[test]
fn awaiting_release_unhandled_frame_is_noop() {
    let mut ctx = link_context();
    let link = awaiting_release_link(&mut ctx);

    // An I-frame that does not poll gets no answer → stays, empty effects.
    let i_frame = remote_to_local::i_command(0, 0, b"stray");
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
    assert!(matches!(link, Link::AwaitingRelease(_)));
    assert_eq!(effects, Effects::EMPTY);
}

#[test]
fn a_link_being_released_answers_the_peers_commands_and_stays() {
    let polled_i = Frame::command_i(
        local(),
        remote(),
        Seq::zero(Modulus::Mod8),
        Seq::zero(Modulus::Mod8),
        Poll::Poll,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::from_static(b"late"),
    );
    for (frame, answer) in [
        (disc_command(), ua_answer()),
        (sabm_command(), dm_refusing()),
        (sabme_command(), dm_refusing()),
        (stray_s(SupervisoryKind::Rr, Poll::Poll), dm_refusing()),
        (stray_s(SupervisoryKind::Rnr, Poll::Poll), dm_refusing()),
        (stray_s(SupervisoryKind::Rej, Poll::Poll), dm_refusing()),
        (polled_i, dm_refusing()),
    ] {
        let mut ctx = link_context();
        let link = awaiting_release_link(&mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
        let expected = Effects { transmit: vec![answer], ..Effects::EMPTY };
        assert_eq!((link.to_string(), effects), ("AwaitingRelease".to_string(), expected));
    }
}

// --- Arm 9: AwaitingRelease + T1 → GiveUp ---

#[test]
fn awaiting_release_t1_expired_gives_up_after_max_retries() {
    let mut ctx = link_context();
    let mut link = awaiting_release_link(&mut ctx);

    // Exhaust all retries (max_retries = 10).
    for _ in 0..ctx.params.max_retries {
        let (next, _effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(next, Link::AwaitingRelease(_)));
        link = next;
    }

    // One more T1 → give up.
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(
        effects.indications,
        vec![Indication::Error { code: super::super::state::ErrorCode::H }]
    );
}

// --- Arm 10: Connected + S-frame dispatch ---

#[test]
fn connected_s_frame_rr_processes_ack() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    // Send data to have an outstanding I-frame.
    let (link, _effects) = link.handle(
        &mut ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"test")),
    );
    assert!(matches!(link, Link::Connected(_)));

    // RR acknowledging our frame — stays Connected, stops T1.
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr_command()));
    assert!(matches!(link, Link::Connected(_)));
    // No error indication.
    assert!(effects.indications.is_empty());
}

// --- Arm 11: Connected + unhandled frame (e.g. DM) ---

#[test]
fn connected_unhandled_u_frame_is_noop() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    // A TEST response in Connected is not handled by any specific
    // arm and reaches the catch-all.  A UA does not: it is error C
    // (see a_second_ua_on_a_link_that_is_up_is_reported_and_changes_nothing).
    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_response(Unnumbered::Test, Final::NotFinal)),
    );
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(effects, Effects::EMPTY);
}

// --- Arm 12: Connected + DataRequest rejected (peer busy / xid pending) ---

#[test]
fn connected_data_request_rejected_when_peer_busy() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);

    // Receive RNR to set peer_busy.
    let rnr = Frame::command_s(
        id("NJ7P"),
        id("N7LEM"),
        urf_protocol::ax25::SupervisoryKind::Rnr,
        urf_protocol::ax25::Seq::zero(urf_protocol::ax25::Modulus::Mod8),
        Poll::NoPoll,
    );
    let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(rnr));
    assert!(matches!(link, Link::Connected(_)));

    // DataRequest when peer is busy → rejected.
    let (link, effects) = link.handle(
        &mut ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"rejected")),
    );
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(
        effects.indications,
        vec![Indication::DataRequestRejected {
            pid: urf_protocol::ax25::Pid::NoLayer3,
            data: Bytes::from_static(b"rejected"),
        }]
    );
    assert!(effects.transmit.is_empty());
}

// --- Arm 13: TimerRecovery + FrameReceived dispatch ---

#[test]
fn timer_recovery_i_frame_received() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);

    // I-frame during recovery → processed, stays in TimerRecovery.
    let i_frame = remote_to_local::i_command(0, 0, b"recovery-data");
    let (mut link, _effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
    assert!(matches!(link, Link::TimerRecovery(_)));
    // Data is in the receive window, where the session reads it.
    assert_eq!(link.windows_mut().expect("a link that is up").rx.occupancy(), 1);
}

#[test]
fn timer_recovery_s_frame_f1_completes_recovery() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);

    // RR F=1 → recovery complete, back to Connected.
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr_response(Final::Final)));
    assert!(matches!(link, Link::Connected(_)));
    // T3 restarted for idle supervision.
    assert_eq!(
        effects.timers.t3,
        ctx.params.idle_timeout.map(TimerChange::Start),
        "expected T3 start, got {:?}",
        effects.timers
    );
}

#[test]
fn timer_recovery_s_frame_no_f_stays_in_recovery() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);

    // S-frame without F=1 → stays in TimerRecovery, ack processed.
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr_response(Final::NotFinal)));
    assert!(matches!(link, Link::TimerRecovery(_)));
    // No error.
    assert!(effects.indications.is_empty());
}

#[test]
fn an_rr_without_final_leaves_t1_running_through_timer_recovery() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr_response(Final::NotFinal)));
    assert!(matches!(link, Link::TimerRecovery(_)));
    assert_eq!(effects.timers.t1, None);
}

#[test]
fn timer_recovery_answers_the_peers_poll_without_ending_its_own() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);

    let poll = Frame::command_s(
        local(),
        remote(),
        urf_protocol::ax25::SupervisoryKind::Rr,
        urf_protocol::ax25::Seq::zero(urf_protocol::ax25::Modulus::Mod8),
        Poll::Poll,
    );
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(poll));
    assert!(matches!(link, Link::TimerRecovery(_)));
    assert!(!effects.transmit.is_empty());
    let answer = Frame::response_s(
        remote(),
        local(),
        urf_protocol::ax25::SupervisoryKind::Rr,
        urf_protocol::ax25::Seq::zero(urf_protocol::ax25::Modulus::Mod8),
        Final::Final,
    );
    assert_eq!(effects.transmit, vec![answer]);
}

#[test]
fn a_disconnect_request_while_recovering_sends_disc_as_from_connected() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert!(matches!(link, Link::AwaitingRelease(_)));
    let frame = sent_alone(&effects);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Disc, poll_final: PollFinal::Poll(Poll::Poll) }
    );
}

#[test]
fn a_dm_while_connected_or_recovering_brings_the_link_down() {
    for (name, make) in [
        ("connected", connected_link as fn(&mut LinkContext) -> Link),
        ("recovering", timer_recovery_link),
    ] {
        let mut ctx = link_context();
        let link = make(&mut ctx);
        let dm = Frame::response_u(local(), remote(), Unnumbered::Dm, Final::Final);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm));
        assert!(matches!(link, Link::Disconnected(_)), "{name}");
        assert!(effects.transmit.is_empty(), "{name}: nobody to answer");
        assert_eq!(effects.timers, Timers::stop(TimerId::T1).and_stop(TimerId::T3), "{name}");
        let hung_up = Indication::NoLink { remote: remote() };
        assert_eq!(effects.indications, vec![hung_up], "{name}");
    }
}

#[test]
fn a_dm_with_a_frame_of_ours_unacknowledged_says_the_peer_has_no_link() {
    let mut ctx = link_context();
    let (sending, _) = send(connected_link(&mut ctx), &mut ctx);
    let (link, effects) = sending.handle(&mut ctx, Event::FrameReceived(dm_response()));
    assert_eq!(link.to_string(), "Disconnected");
    assert_eq!(effects.indications, vec![Indication::NoLink { remote: remote() }]);

    let mut ctx = link_context();
    let (sending, _) = send(connected_link(&mut ctx), &mut ctx);
    let (recovering, _) = sending.handle(&mut ctx, Event::T1Expired);
    let (link, effects) = recovering.handle(&mut ctx, Event::FrameReceived(dm_response()));
    assert_eq!(link.to_string(), "Disconnected");
    assert_eq!(effects.indications, vec![Indication::NoLink { remote: remote() }]);
}

#[test]
fn timer_recovery_disc_received_disconnects() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
    assert!(matches!(link, Link::Disconnected(_)));
    let frame = sent_alone(&effects);
    assert_eq!(
        frame.control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );
    assert!(matches!(effects.indications[..], [Indication::Disconnect { .. }]));
}

#[test]
fn timer_recovery_unhandled_frame_is_noop() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);

    // TEST in TimerRecovery reaches the catch-all; a UA is error C.
    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_response(Unnumbered::Test, Final::NotFinal)),
    );
    assert!(matches!(link, Link::TimerRecovery(_)));
    assert_eq!(effects, Effects::EMPTY);
}

/// Nothing of ours is out on a live link, so an XID response while
/// recovering answers nothing and settles nothing, as when connected.
#[test]
fn an_xid_response_while_recovering_is_answered_with_nothing() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);
    let before = ctx.clone();

    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_response(Unnumbered::Xid, Final::Final)),
    );
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    assert_eq!(effects, Effects::EMPTY);
    assert_eq!(ctx, before, "nothing negotiated");
}

#[test]
fn timer_recovery_t1_expired_retry() {
    let mut ctx = link_context();
    let link = timer_recovery_link(&mut ctx);

    // T1 expired with retries remaining → stays in TimerRecovery.
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)));
    let frame = sent_alone(&effects);
    assert!(matches!(
        frame.control(),
        ControlField::S { kind: SupervisoryKind::Rr, poll_final: PollFinal::Poll(Poll::Poll), .. }
    ));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.timing.t1()));
}

// --- Display impls ---

#[test]
fn link_display_shows_state_name() {
    assert_eq!(Link::Disconnected(Disconnected).to_string(), "Disconnected");
}

#[test]
fn event_display_shows_variant() {
    assert_eq!(Event::ConnectRequest.to_string(), "ConnectRequest");
    assert_eq!(Event::T1Expired.to_string(), "T1Expired");
    assert_eq!(
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"x")).to_string(),
        "DataRequest"
    );
}

#[test]
fn timer_recovery_t1_expired_gives_up_after_max_retries() {
    let mut ctx = link_context();
    let mut link = timer_recovery_link(&mut ctx);

    // Entering TimerRecovery via Connected::T1Expired already consumed
    // one retry (retry_count = 1).  Exhaust the remaining retries.
    for _ in 1..ctx.params.max_retries {
        let (next, _effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(next, Link::TimerRecovery(_)));
        link = next;
    }

    // One more T1 → give up (retry_count == max_retries).
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(
        effects.indications,
        vec![Indication::Error { code: super::super::state::ErrorCode::T }]
    );
}

// --- DAMA slave ---

/// The same frame, as a DAMA master sends it: the low reserved bit
/// of its source address clear.
fn as_master(frame: Frame) -> Frame {
    frame.as_dama_master()
}

/// The master's poll: an RR command with P set, acknowledging `nr`.
fn poll(nr: u8) -> Frame {
    as_master(Frame::command_s(
        local(),
        remote(),
        SupervisoryKind::Rr,
        Seq::new(nr, Modulus::Mod8).unwrap(),
        Poll::Poll,
    ))
}

fn turn(link: Link, ctx: &mut LinkContext, polls: Frame) -> (Link, Effects) {
    let (link, heard) = link.handle(ctx, Event::FrameReceived(polls));
    assert_eq!(heard.transmit, vec![]);
    link.take_turn(ctx)
}

/// A link on a port that is a DAMA slave, connected by a master's
/// SABM, which is a poll and so is answered at once.
fn under_master() -> (Link, LinkContext) {
    let mut ctx = link_context().with_dama_slave(SLAVE);
    let sabm = as_master(remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll));
    let (link, effects) = turn(Link::Disconnected(Disconnected), &mut ctx, sabm);
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(
        said(&effects.transmit),
        vec![(
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            },
            vec![]
        )],
        "the UA answers the poll, and nothing else goes in the turn"
    );
    (link, ctx)
}

/// What each frame says: its control field and its information.
fn said(frames: &[Frame]) -> Vec<(ControlField, Vec<u8>)> {
    frames.iter().map(|f| (f.control(), f.info().to_vec())).collect()
}

fn data(text: &'static [u8]) -> Event {
    Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(text))
}

/// What the answer to a master's poll says: an RR with F set,
/// acknowledging `nr`.
fn poll_answered(nr: u8) -> (ControlField, Vec<u8>) {
    (
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::new(nr, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::Final),
        },
        vec![],
    )
}

/// What our I frame `ns` says, acknowledging nothing of the master's.
fn our_text(ns: u8, text: &[u8]) -> (ControlField, Vec<u8>) {
    (
        ControlField::I {
            ns: Seq::new(ns, Modulus::Mod8).unwrap(),
            nr: Seq::zero(Modulus::Mod8),
            poll: Poll::NoPoll,
        },
        text.to_vec(),
    )
}

#[test]
fn a_link_under_a_dama_master_holds_what_it_sends_until_a_poll() {
    let (link, mut ctx) = under_master();
    let (link, effects) = link.handle(&mut ctx, data(b"one"));
    assert_eq!(effects.transmit, vec![], "nothing goes unpolled");
    let (link, effects) = link.handle(&mut ctx, data(b"two"));
    assert_eq!(effects.transmit, vec![]);

    let (link, effects) = turn(link, &mut ctx, poll(0));
    assert_eq!(
        said(&effects.transmit),
        vec![
            (
                ControlField::S {
                    kind: SupervisoryKind::Rr,
                    nr: Seq::new(0, Modulus::Mod8).unwrap(),
                    poll_final: PollFinal::Final(Final::Final),
                },
                vec![]
            ),
            (
                ControlField::I {
                    ns: Seq::new(0, Modulus::Mod8).unwrap(),
                    nr: Seq::new(0, Modulus::Mod8).unwrap(),
                    poll: Poll::NoPoll,
                },
                b"one".to_vec()
            ),
            (
                ControlField::I {
                    ns: Seq::new(1, Modulus::Mod8).unwrap(),
                    nr: Seq::new(0, Modulus::Mod8).unwrap(),
                    poll: Poll::NoPoll,
                },
                b"two".to_vec()
            ),
        ],
        "the poll is answered first, then the turn is used"
    );

    // The turn is over: what comes after waits for the next poll.
    let (link, effects) = link.handle(&mut ctx, data(b"three"));
    assert_eq!(effects.transmit, vec![]);
    let (_link, effects) = turn(link, &mut ctx, poll(2));
    assert_eq!(said(&effects.transmit), vec![poll_answered(0), our_text(2, b"three")]);
}

#[test]
fn data_the_link_takes_once_it_is_polled_goes_in_that_turn() {
    let (link, mut ctx) = under_master();
    let (link, heard) = link.handle(&mut ctx, Event::FrameReceived(poll(0)));
    assert_eq!(heard.transmit, vec![]);
    let (link, _) = link.handle(&mut ctx, data(b"one"));
    let (link, effects) = link.take_turn(&mut ctx);
    assert_eq!(said(&effects.transmit), vec![poll_answered(0), our_text(0, b"one")]);
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });

    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(poll(1)));
    let (link, _) = link.handle(&mut ctx, data(b"two"));
    let (_link, effects) = link.take_turn(&mut ctx);
    assert_eq!(said(&effects.transmit), vec![poll_answered(0), our_text(1, b"two")]);
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });
}

#[test]
fn a_link_a_master_frmrs_is_asked_for_again_as_with_no_master() {
    let (link, mut ctx) = under_master();
    let (link, _) = link.handle(&mut ctx, data(b"one"));
    let (link, _) = turn(link, &mut ctx, poll(0));
    let (link, _) = turn(link, &mut ctx, poll(1));
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(as_master(frmr_response())));
    assert_eq!((link.to_string().as_str(), effects.transmit), ("SabmSent", vec![sabm_out()]));
    assert_eq!(ctx.dama(), Dama::Slave(SLAVE));

    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!((link.to_string().as_str(), effects.transmit), ("SabmSent", vec![sabm_out()]));

    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(as_master(ua_response())));
    assert_eq!(link.to_string(), "Connected");
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });
}

#[test]
fn a_link_released_to_a_master_to_be_asked_for_again_is_asked_for_as_with_no_master() {
    let (link, mut ctx) = under_master();
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(as_master(frmr_response())));
    assert_eq!((link.to_string().as_str(), effects.transmit), ("AwaitingRelease", vec![]));
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });
    let (link, effects) = link.take_turn(&mut ctx);
    assert_eq!(effects.transmit, vec![disc_out()]);

    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(as_master(ua_response())));
    assert_eq!((link.to_string().as_str(), effects.transmit), ("SabmSent", vec![sabm_out()]));
    assert_eq!(effects.timers, Timers::start(TimerId::T1, ctx.t1()));
    assert_eq!(ctx.dama(), Dama::Slave(SLAVE));
}

#[test]
fn a_link_that_has_ended_is_under_no_master() {
    for ends in [
        Event::FrameReceived(as_master(remote_to_local::u_command(Unnumbered::Disc, Poll::Poll))),
        Event::T3Expired,
    ] {
        let (link, mut ctx) = under_master();
        let (link, _) = link.handle(&mut ctx, ends);
        assert_eq!(link.to_string(), "Disconnected");
        assert_eq!(ctx.dama(), Dama::Slave(SLAVE));
    }
}

#[test]
fn a_turn_sends_what_the_master_has_not_acknowledged_before_new_data() {
    let (link, mut ctx) = under_master();
    let (link, _) = link.handle(&mut ctx, data(b"one"));
    let (link, _) = turn(link, &mut ctx, poll(0));
    let (link, _) = link.handle(&mut ctx, data(b"two"));
    let (_link, effects) = turn(link, &mut ctx, poll(0));
    assert_eq!(
        said(&effects.transmit),
        vec![poll_answered(0), our_text(0, b"one"), our_text(1, b"two")],
        "the answer, then every frame from V(A) in N(S) order, as Linux's ax25_ds_enquiry_response requeues them"
    );
}

/// The master's RNR, polling: its receiver is busy.
fn busy_poll() -> Frame {
    as_master(Frame::command_s(
        local(),
        remote(),
        SupervisoryKind::Rnr,
        Seq::zero(Modulus::Mod8),
        Poll::Poll,
    ))
}

#[test]
fn a_busy_master_gets_no_i_frames_and_ends_the_link_only_while_a_disconnect_is_pending() {
    let (link, mut ctx) = under_master();
    let (link, _) = link.handle(&mut ctx, data(b"one"));
    let (mut link, _) = turn(link, &mut ctx, poll(0));
    for _ in 0..2 * ctx.params.max_retries {
        let (next, effects) = turn(link, &mut ctx, busy_poll());
        assert!(matches!(next, Link::Connected(_)), "{next}");
        assert_eq!(
            said(&effects.transmit),
            vec![poll_answered(0)],
            "the answer alone, as Linux requeues nothing while the peer is busy"
        );
        assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });
        link = next;
    }
    ctx.set_disconnect(Disconnect::Pending);
    for unanswered in 1..ctx.params.max_retries {
        link = turn(link, &mut ctx, busy_poll()).0;
        assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered });
    }
    let (link, effects) = turn(link, &mut ctx, busy_poll());
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    assert_eq!(
        effects,
        Effects {
            indications: vec![Indication::Error { code: super::super::state::ErrorCode::U }],
            ..Effects::EMPTY
        },
        "N2 turns with the frame unacknowledged: an extended peer busy"
    );
}

#[test]
fn a_master_that_stays_busy_with_nothing_out_ends_the_link_only_while_a_disconnect_is_pending() {
    let (mut link, mut ctx) = under_master();
    for _ in 0..2 * ctx.params.max_retries {
        link = turn(link, &mut ctx, busy_poll()).0;
        assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });
    }
    ctx.set_disconnect(Disconnect::Pending);
    for unanswered in 1..ctx.params.max_retries {
        link = turn(link, &mut ctx, busy_poll()).0;
        assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered });
    }
    let (link, effects) = turn(link, &mut ctx, busy_poll());
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    let code = super::super::state::ErrorCode::U;
    assert_eq!(effects.indications, vec![Indication::Error { code }]);
}

#[test]
fn a_turn_counts_as_a_poll_when_the_master_is_busy_or_has_left_a_frame_unacknowledged() {
    let (link, mut ctx) = under_master();
    let (mut link, _) = turn(link, &mut ctx, poll(0));
    assert!(!link.take_polled(), "nothing sent and the master ready");
    let (mut link, _) = turn(link, &mut ctx, busy_poll());
    assert!(link.take_polled(), "the master busy");
    let (link, _) = turn(link, &mut ctx, poll(0));
    let (link, _) = link.handle(&mut ctx, data(b"one"));
    let (mut link, _) = turn(link, &mut ctx, poll(0));
    assert!(!link.take_polled(), "the frame's first turn");
    let (mut link, _) = turn(link, &mut ctx, poll(0));
    assert!(link.take_polled(), "the frame sent and not acknowledged");
}

#[test]
fn a_master_that_is_no_longer_busy_gets_the_frame_again() {
    let (link, mut ctx) = under_master();
    let (link, _) = link.handle(&mut ctx, data(b"one"));
    let (link, _) = turn(link, &mut ctx, poll(0));
    let (link, _) = turn(link, &mut ctx, busy_poll());
    let (_link, effects) = turn(link, &mut ctx, poll(0));
    assert_eq!(
        said(&effects.transmit),
        vec![poll_answered(0), our_text(0, b"one")],
        "an RR clears the busy condition, and the frame goes again"
    );
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 1 });
}

/// The master's I frame `ns`, unpolled, acknowledging nothing of ours.
fn masters_text(ns: u8, text: &'static [u8]) -> Frame {
    as_master(Frame::command_i(
        local(),
        remote(),
        Seq::new(ns, Modulus::Mod8).unwrap(),
        Seq::zero(Modulus::Mod8),
        Poll::NoPoll,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::from_static(text),
    ))
}

#[test]
fn a_frame_the_session_takes_under_a_master_waits_for_the_turn() {
    let (link, mut ctx) = under_master();
    let (mut link, _) = link.handle(&mut ctx, data(b"one"));
    for (ns, text) in [(0, b"a"), (1, b"b"), (2, b"c"), (3, b"d")] {
        let (next, _) = link.handle(&mut ctx, Event::FrameReceived(masters_text(ns, text)));
        link = next;
    }

    let taken = link.take_rx_data(&ctx);
    assert_eq!(
        taken,
        Some((urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"a"), Effects::EMPTY))
    );

    let (_link, effects) = turn(link, &mut ctx, poll(0));
    assert_eq!(
        said(&effects.transmit),
        vec![
            (
                ControlField::S {
                    kind: SupervisoryKind::Rr,
                    nr: Seq::new(4, Modulus::Mod8).unwrap(),
                    poll_final: PollFinal::Final(Final::Final),
                },
                vec![]
            ),
            (
                ControlField::I {
                    ns: Seq::zero(Modulus::Mod8),
                    nr: Seq::new(4, Modulus::Mod8).unwrap(),
                    poll: Poll::NoPoll,
                },
                b"one".to_vec()
            ),
        ],
        "the poll's turn has its answer, then the data, whose N(R) is V(R) when the turn sends it"
    );
}

#[test]
fn a_turn_while_busy_carries_one_rnr_however_many_frames_were_refused() {
    let (link, mut ctx) = under_master();
    let (mut link, _) = link.handle(&mut ctx, data(b"one"));
    for (ns, text) in [(0, b"a"), (1, b"b"), (2, b"c"), (3, b"d"), (4, b"e"), (5, b"f")] {
        let (next, _) = link.handle(&mut ctx, Event::FrameReceived(masters_text(ns, text)));
        link = next;
    }
    let (link, _) = link.handle(&mut ctx, Event::T2Expired);

    let (_link, effects) = turn(link, &mut ctx, poll(0));
    let rnr = |poll_final| ControlField::S {
        kind: SupervisoryKind::Rnr,
        nr: Seq::new(4, Modulus::Mod8).unwrap(),
        poll_final,
    };
    assert_eq!(
        said(&effects.transmit),
        vec![
            (rnr(PollFinal::Final(Final::NotFinal)), vec![]),
            (rnr(PollFinal::Final(Final::Final)), vec![]),
            (
                ControlField::I {
                    ns: Seq::zero(Modulus::Mod8),
                    nr: Seq::new(4, Modulus::Mod8).unwrap(),
                    poll: Poll::NoPoll,
                },
                b"one".to_vec()
            ),
        ]
    );
}

#[test]
fn a_frame_the_session_takes_off_dama_withdraws_the_rnr_at_once() {
    let mut ctx = link_context();
    let mut link = connected_link(&mut ctx);
    for ns in 0..4 {
        let frame = Frame::command_i(
            local(),
            remote(),
            Seq::new(ns, Modulus::Mod8).unwrap(),
            Seq::zero(Modulus::Mod8),
            Poll::NoPoll,
            urf_protocol::ax25::Pid::NoLayer3,
            Bytes::from_static(b"x"),
        );
        let (next, _) = link.handle(&mut ctx, Event::FrameReceived(frame));
        link = next;
    }

    let (_, _, effects) = link.take_rx_data(&ctx).expect("the first frame");
    assert_eq!(
        said(&effects.transmit),
        vec![(
            ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(4, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::NotFinal),
            },
            vec![]
        )]
    );
}

#[test]
fn a_link_under_a_master_sends_when_another_link_of_the_port_is_polled() {
    let (link, mut ctx) = under_master();
    let (link, _effects) = link.handle(&mut ctx, data(b"held"));
    let (_link, effects) = link.take_turn(&mut ctx);
    assert_eq!(said(&effects.transmit), vec![our_text(0, b"held")]);
}

#[test]
fn a_link_under_a_master_lets_its_own_timers_lie_and_ends_when_the_master_stops() {
    let (link, mut ctx) = under_master();
    let (mut link, _effects) = link.handle(&mut ctx, data(b"held"));
    // T1 says nothing: the poll is what sends again what the
    // master has not acknowledged.
    let (next, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert!(effects.transmit.is_empty(), "a poll is what sends");
    assert_eq!(effects.timers, Timers::NONE);
    assert!(effects.indications.is_empty());
    assert!(matches!(next, Link::Connected(_)));
    link = next;

    // T2 builds the acknowledgment it owes, which waits for a turn
    // like everything else.
    let (next, effects) = link.handle(&mut ctx, Event::T2Expired);
    assert_eq!(effects.transmit, vec![]);
    link = next;

    // T3 says no master has polled: the link is gone.
    let (link, effects) = link.handle(&mut ctx, Event::T3Expired);
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(
        effects.indications,
        vec![Indication::Error { code: super::super::state::ErrorCode::T }]
    );
}

/// Under a master T3 is what notices the master has gone, T1 saying
/// nothing, so the first frame out, which stops T3 on a standard link
/// (SDL C4.4, I frame pops off queue), leaves it watching.
#[test]
fn under_a_master_the_first_frame_out_leaves_t3_watching_the_master() {
    let (link, mut ctx) = under_master();
    let (_, effects) = link.handle(&mut ctx, data(b"held"));
    assert_eq!(effects.timers.t3, None);
}

#[test]
fn a_link_gives_up_on_a_silent_master_after_t3_and_no_later_than_its_port_says() {
    let a_minute = Duration::from_secs(60);
    let ten_minutes = Duration::from_secs(600);
    let a_day = Duration::from_secs(86_400);
    for (master_silence, t3, silence) in [
        (a_minute, Some(OWN_T3), OWN_T3),
        (a_minute, Some(a_day), a_minute),
        (a_minute, None, a_minute),
        (ten_minutes, Some(a_day), ten_minutes),
    ] {
        let mut ctx = link_context().with_dama_slave(DamaSlave { master_silence });
        for params in [&mut ctx.params, &mut ctx.configured] {
            params.idle_timeout = t3;
        }
        let (link, _) = send(connected_link(&mut ctx), &mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(masters_text(0, b"a")));
        let starts = Some(TimerChange::Start(silence));
        assert_eq!(effects.timers.t3, starts, "its first frame, which is no poll");
        let (link, effects) = turn(link, &mut ctx, poll(1));
        assert_eq!(effects.timers.t3, starts);

        let (link, _) = link.handle(&mut ctx, Event::DisconnectRequest);
        let (_link, effects) = link.handle(&mut ctx, Event::FrameReceived(masters_text(1, b"b")));
        assert_eq!(
            effects,
            Effects { timers: Timers::start(TimerId::T3, silence), ..Effects::EMPTY }
        );
    }
}

#[test]
fn a_poll_that_acknowledges_nothing_sends_the_frames_again_and_gives_up_at_n2() {
    let (link, mut ctx) = under_master();
    let (mut link, _effects) = link.handle(&mut ctx, data(b"one"));
    let (next, effects) = turn(link, &mut ctx, poll(0));
    link = next;
    assert_eq!(effects.transmit.len(), 2, "the answer and the frame");

    // Polled again with nothing acknowledged: the frame goes again.
    for _ in 1..ctx.params.max_retries {
        let (next, effects) = turn(link, &mut ctx, poll(0));
        link = next;
        assert!(!effects.transmit.is_empty());
        assert_eq!(
            said(&effects.transmit).into_iter().map(|(_, info)| info).collect::<Vec<_>>(),
            vec![vec![], b"one".to_vec()],
            "the answer, and the frame the master did not acknowledge"
        );
    }

    // The last poll that acknowledges nothing: the master is not
    // hearing us, and the link goes.
    let (link, effects) = turn(link, &mut ctx, poll(0));
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(
        effects.indications,
        vec![Indication::Error { code: super::super::state::ErrorCode::T }]
    );
}

#[test]
fn a_dama_port_answers_a_station_it_has_no_link_to() {
    // No link means no windows, and a DAMA port holds what it
    // sends in the window.  So the answer to a station we have no
    // link to must be in the effects themselves, where the switch
    // reads it: a window that is never drained would lose it, and
    // holding makes no sense for a link that does not exist.
    let mut ctx = link_context().with_dama_slave(SLAVE);

    // A master's SABM this station will not take.
    let refused = Link::answer_disconnected(
        &mut ctx,
        as_master(remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll)),
    );
    let [ref dm] = refused.transmit[..] else {
        panic!("the refusal must be in hand, not held: {:?}", refused.transmit);
    };
    assert!(
        matches!(dm.control(), ControlField::U { kind: UnnumberedKind::Dm, .. }),
        "a DM refuses it: {:?}",
        dm.control()
    );

    // And a master's frame for a link that has already gone.
    let stale = Link::answer_disconnected(
        &mut ctx,
        as_master(remote_to_local::u_command(Unnumbered::Disc, Poll::Poll)),
    );
    assert!(
        stale.transmit.len() == 1,
        "the answer to a stale frame is in hand too: {:?}",
        stale.transmit
    );
}

#[test]
fn a_disc_whose_ua_is_lost_is_sent_again_in_the_masters_turn() {
    let (link, mut ctx) = under_master();
    let (link, _) = link.handle(&mut ctx, Event::DisconnectRequest);
    let (link, effects) = turn(link, &mut ctx, poll(0));
    assert!(matches!(link, Link::AwaitingRelease(_)), "{link}");
    assert_eq!(
        effects.transmit,
        vec![Frame::command_u(remote(), local(), Unnumbered::Disc, Poll::Poll)],
        "T1 says nothing under a master, so the turn asks again"
    );
}

#[test]
fn a_link_released_under_a_master_sends_its_disc_in_each_turn_until_n2() {
    let (link, mut ctx) = under_master();
    ctx.params.idle_timeout = Some(OWN_T3);
    let disc = Frame::command_u(remote(), local(), Unnumbered::Disc, Poll::Poll);
    let (link, effects) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert!(matches!(link, Link::AwaitingRelease(_)), "{link}");
    assert_eq!(
        effects,
        Effects::EMPTY,
        "the DISC waits for a turn, and T3 still watches the master"
    );

    let (mut link, effects) = turn(link, &mut ctx, poll(0));
    assert_eq!(
        effects,
        Effects {
            transmit: vec![disc.clone()],
            timers: Timers::start(TimerId::T3, OWN_T3),
            ..Effects::EMPTY
        },
        "the master's poll is the turn, which sends the DISC as T1 would"
    );
    for _ in 1..ctx.params.max_retries {
        let (next, effects) = link.take_turn(&mut ctx);
        assert!(matches!(next, Link::AwaitingRelease(_)), "{next}");
        assert_eq!(effects.transmit, vec![disc.clone()]);
        link = next;
    }

    let (link, effects) = link.take_turn(&mut ctx);
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    assert_eq!(
        effects,
        Effects {
            indications: vec![Indication::Error { code: super::super::state::ErrorCode::H }],
            ..Effects::EMPTY
        },
        "N2 DISCs unanswered, as Linux's ax25_ds_t1_timeout counts them in state 2"
    );
}

#[test]
fn a_peers_disc_does_not_drop_what_it_sent_first() {
    // The receive window goes with the state the teardown
    // consumes, so a peer that sends and then hangs up before the
    // session has read loses what it sent.
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let i_frame = remote_to_local::i_command(0, 0, b"the last thing said");
    // Received, and not taken by the session.
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(i_frame));

    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_command(Unnumbered::Disc, Poll::Poll)),
    );
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    assert_eq!(
        effects.indications,
        vec![
            Indication::Data {
                pid: urf_protocol::ax25::Pid::NoLayer3,
                data: Bytes::from_static(b"the last thing said"),
            },
            Indication::Disconnect { remote: ctx.remote_id },
        ],
        "what the peer sent comes out before the link is reported gone"
    );
}

#[test]
fn a_link_that_gives_up_hands_out_what_the_master_sent() {
    let (link, mut ctx) = under_master();
    let (mut link, _) = link.handle(&mut ctx, data(b"one"));
    let (next, _) = turn(link, &mut ctx, poll(0));
    link = next;
    for _ in 1..ctx.params.max_retries {
        let (next, _) = turn(link, &mut ctx, poll(0));
        link = next;
    }
    // The last poll is an I-frame: it polls and delivers at once,
    // and the link gives up in the same event.
    let last = as_master(Frame::command_i(
        local(),
        remote(),
        Seq::zero(Modulus::Mod8),
        Seq::zero(Modulus::Mod8),
        Poll::Poll,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::from_static(b"last word"),
    ));
    let (link, effects) = turn(link, &mut ctx, last);
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    assert_eq!(
        effects.indications,
        vec![
            Indication::Data {
                pid: urf_protocol::ax25::Pid::NoLayer3,
                data: Bytes::from_static(b"last word"),
            },
            Indication::Error { code: super::super::state::ErrorCode::T },
        ],
        "the master's last frame is handed over, then the link is reported gone"
    );
}

#[test]
fn a_link_on_a_dama_slave_port_is_standard_ax25_until_a_master_speaks() {
    let mut ctx = link_context().with_dama_slave(SLAVE);
    // A station that is no master: its SABM is answered and its
    // link sends without waiting to be polled.
    let (link, effects) = Link::Disconnected(Disconnected).handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll)),
    );
    assert_eq!(effects.transmit.len(), 1, "the UA");
    let (_link, effects) = link.handle(&mut ctx, data(b"at once"));
    assert!(!effects.transmit.is_empty());
    assert_eq!(
        said(&effects.transmit).into_iter().map(|(_, info)| info).collect::<Vec<_>>(),
        vec![b"at once".to_vec()]
    );
}

#[test]
fn a_link_and_an_event_display_as_their_state_and_kind() {
    assert_eq!(Link::Disconnected(Disconnected).to_string(), "Disconnected");
    assert_eq!(Event::T1Expired.to_string(), "T1Expired");
}

// --- A piece a link cannot take goes back to the caller ---

fn handed_back() -> Effects {
    Effects {
        indications: vec![Indication::DataRequestRejected {
            pid: urf_protocol::ax25::Pid::NoLayer3,
            data: Bytes::from_static(b"line"),
        }],
        ..Effects::EMPTY
    }
}

#[test]
fn a_disconnected_link_hands_a_piece_back() {
    let mut ctx = link_context();
    let (link, effects) = send(Link::Disconnected(Disconnected), &mut ctx);
    assert!(matches!(link, Link::Disconnected(_)));
    assert_eq!(effects, handed_back());
}

#[test]
fn a_link_negotiating_hands_a_piece_back() {
    let mut ctx = link_context();
    let (link, _) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    assert!(matches!(link, Link::XidSent(_)));
    let (link, effects) = send(link, &mut ctx);
    assert!(matches!(link, Link::XidSent(_)));
    assert_eq!(effects, handed_back());
}

#[test]
fn a_link_asking_with_sabm_hands_a_piece_back() {
    let mut ctx = link_context();
    let link = asking_with_sabm(&mut ctx);
    let (link, effects) = send(link, &mut ctx);
    assert!(matches!(link, Link::SabmSent(_)));
    assert_eq!(effects, handed_back());
}

#[test]
fn a_link_asking_with_sabme_hands_a_piece_back() {
    let mut ctx = link_context();
    ctx.version = Version::V20Plus;
    let (link, _) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    assert!(matches!(link, Link::SabmeSent(_)));
    let (link, effects) = send(link, &mut ctx);
    assert!(matches!(link, Link::SabmeSent(_)));
    assert_eq!(effects, handed_back());
}

#[test]
fn a_link_being_released_hands_a_piece_back() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert!(matches!(link, Link::AwaitingRelease(_)));
    let (link, effects) = send(link, &mut ctx);
    assert!(matches!(link, Link::AwaitingRelease(_)));
    assert_eq!(effects, handed_back());
}

// --- A SABM repeated before the peer's first I frame ---

/// The peer's first I frame on a link at modulus 8.
fn first_i_frame() -> Frame {
    remote_to_local::i_command(0, 0, b"data")
}

/// A link that answered the peer's SABM and has sent a frame of its
/// own, which the peer, not having heard the UA, has not taken.
fn answered_and_sending(ctx: &mut LinkContext) -> Link {
    let (link, _) =
        Link::Disconnected(Disconnected).handle(ctx, Event::FrameReceived(sabm_command()));
    let (link, effects) = send(link, ctx);
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(effects.transmit.len(), 1, "the I frame");
    link
}

#[test]
fn a_sabm_repeated_before_the_peers_first_i_frame_is_answered_again() {
    let mut ctx = link_context();
    let link = answered_and_sending(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)), "no reset");
    assert_eq!(effects.indications, vec![], "no error F");
    let [ref ua] = effects.transmit[..] else {
        panic!("the UA again");
    };
    assert_eq!(
        ua.control(),
        ControlField::U { kind: UnnumberedKind::Ua, poll_final: PollFinal::Final(Final::Final) }
    );
    assert_eq!(link.outstanding(), 1, "the I frame is still out, to send again");
}

#[test]
fn a_sabm_repeated_before_the_peers_first_i_frame_leaves_a_recovering_link_recovering() {
    let mut ctx = link_context();
    let link = answered_and_sending(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)));
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::TimerRecovery(_)), "still recovering");
    assert_eq!(effects.indications, vec![], "no error F");
}

#[test]
fn a_sabm_after_the_peers_first_i_frame_resets_the_link() {
    let mut ctx = link_context();
    let link = answered_and_sending(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(first_i_frame()));
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(
        effects.indications,
        vec![unread(), Indication::Error { code: super::super::state::ErrorCode::F }]
    );
    assert_eq!(link.outstanding(), 0, "started over");
}

// --- What each state answers, as a mutation run asks ---

/// Our UA to the peer's SABM(E), F echoing P.
fn ua_answer() -> Frame {
    Frame::response_u(remote(), local(), Unnumbered::Ua, Final::Final)
}

/// A link that came up on the peer's request while ours was out.
fn came_up() -> Effects {
    Effects {
        transmit: vec![ua_answer()],
        timers: Timers::stop(TimerId::T1)
            .and_start(TimerId::T3, NegotiatedParams::v2_0_defaults().idle_timeout),
        indications: vec![Indication::ConnectConfirm],
        ..Effects::EMPTY
    }
}

/// Both asked at once, for different things: DM, and both start over.
fn collided() -> Effects {
    Effects {
        transmit: vec![dm_refusing()],
        timers: Timers::stop(TimerId::T1),
        indications: vec![Indication::Disconnect { remote: remote() }],
        ..Effects::EMPTY
    }
}

/// The peer refused our SABM(E).
fn refused_call() -> Effects {
    Effects {
        timers: Timers::stop(TimerId::T1),
        indications: vec![Indication::Disconnect { remote: remote() }],
        ..Effects::EMPTY
    }
}

fn frmr_response() -> Frame {
    remote_to_local::u_response(Unnumbered::Frmr, Final::Final)
}

/// The state, the modulus and the effects `frame` leaves `link` with.
fn answered(link: Link, ctx: &mut LinkContext, frame: Frame) -> (String, Modulus, Effects) {
    let (link, effects) = link.handle(ctx, Event::FrameReceived(frame));
    (link.to_string(), ctx.params.modulus(), effects)
}

/// A call whose XID and tentative SABME drew DMs, so that once T1 ran
/// out its SABM is out.
fn asking_with_sabm(ctx: &mut LinkContext) -> Link {
    let link = trying_sabme(ctx);
    let (link, _) = refused_and_waited(ctx, link, Unnumbered::Dm);
    assert!(matches!(link, Link::SabmSent(_)), "{link}");
    link
}

/// A call to a `v20+` station, whose SABME is out.
fn asking_with_sabme(ctx: &mut LinkContext) -> Link {
    ctx.version = Version::V20Plus;
    let (link, _) = Link::Disconnected(Disconnected).handle(ctx, Event::ConnectRequest);
    assert!(matches!(link, Link::SabmeSent(_)), "{link}");
    link
}

/// A call whose XID is out.
fn negotiating(ctx: &mut LinkContext) -> Link {
    let (link, _) = Link::Disconnected(Disconnected).handle(ctx, Event::ConnectRequest);
    assert!(matches!(link, Link::XidSent(_)), "{link}");
    link
}

#[test]
fn a_link_asking_with_sabm_answers_each_frame_the_peer_may_send() {
    let taught = Effects { lesson: Some(Lesson::Negotiated(Opening::V20)), ..came_up() };
    for (frame, expected) in [
        (sabm_command(), ("Connected".to_string(), Modulus::Mod8, taught)),
        (sabme_command(), ("Disconnected".to_string(), Modulus::Mod8, collided())),
        (frmr_response(), ("Disconnected".to_string(), Modulus::Mod8, refused_call())),
    ] {
        let mut ctx = link_context();
        let link = asking_with_sabm(&mut ctx);
        assert_eq!(answered(link, &mut ctx, frame), expected);
    }
}

#[test]
fn a_link_asking_with_sabme_answers_each_frame_the_peer_may_send() {
    for (frame, expected) in [
        (sabme_command(), ("Connected".to_string(), Modulus::Mod128, came_up())),
        (sabm_command(), ("Disconnected".to_string(), Modulus::Mod128, collided())),
        (frmr_response(), ("Disconnected".to_string(), Modulus::Mod128, refused_call())),
    ] {
        let mut ctx = link_context();
        let link = asking_with_sabme(&mut ctx);
        assert_eq!(answered(link, &mut ctx, frame), expected);
    }
}

#[test]
fn a_link_negotiating_answers_each_frame_the_peer_may_send() {
    let t1 = link_context().t1();
    let tentative = Effects {
        transmit: vec![Frame::command_u(remote(), local(), Unnumbered::Sabme, Poll::Poll)],
        timers: Timers::start(TimerId::T1, t1),
        ..Effects::EMPTY
    };
    let ours = xid_answer(&[
        0x82, 0x80, 0x00, 0x1B, //
        0x02, 0x02, 0x21, 0x00, //
        0x03, 0x03, 0x82, 0xA8, 0x02, //
        0x06, 0x04, 0x00, 0x00, 0x08, 0x00, //
        0x08, 0x01, 0x04, //
        0x09, 0x04, 0x00, 0x00, 0x0B, 0xB8, //
        0x0A, 0x01, 0x0A,
    ]);
    let answer = Effects {
        transmit: vec![ours],
        lesson: Some(Lesson::Called(Opening::V22)),
        ..Effects::EMPTY
    };
    let called = Effects { lesson: Some(Lesson::Called(Opening::V22Minus)), ..came_up() };
    for (frame, expected) in [
        (
            remote_to_local::u_response(Unnumbered::Dm, Final::Final),
            ("SabmeTried".to_string(), Modulus::Mod128, tentative),
        ),
        (sabm_command(), ("Connected".to_string(), Modulus::Mod8, came_up())),
        (sabme_command(), ("Connected".to_string(), Modulus::Mod128, called)),
        (
            remote_to_local::u_command(Unnumbered::Xid, Poll::Poll),
            ("XidSent".to_string(), Modulus::Mod8, answer),
        ),
    ] {
        let mut ctx = link_context();
        let link = negotiating(&mut ctx);
        assert_eq!(answered(link, &mut ctx, frame), expected);
    }
}

#[test]
fn a_link_that_is_up_or_recovering_answers_an_xid_command_and_not_a_response() {
    for (state, make) in [
        ("Connected", connected_link as fn(&mut LinkContext) -> Link),
        ("TimerRecovery", timer_recovery_link),
    ] {
        let mut ctx = link_context();
        let link = make(&mut ctx);
        let (link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(remote_to_local::u_command(Unnumbered::Xid, Poll::Poll)),
        );
        assert_eq!(link.to_string(), state);
        assert_eq!(
            effects
                .transmit
                .iter()
                .map(|f| (f.control(), f.command_response()))
                .collect::<Vec<_>>(),
            vec![(
                ControlField::U {
                    kind: UnnumberedKind::Xid,
                    poll_final: PollFinal::Final(Final::Final),
                },
                CommandResponse::Response
            )],
            "{state}"
        );

        let (link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(remote_to_local::u_response(Unnumbered::Xid, Final::Final)),
        );
        assert_eq!(link.to_string(), state);
        assert_eq!(effects, Effects::EMPTY, "{state}");
    }
}

#[test]
fn a_sabme_resets_a_v22_link_whether_up_or_recovering() {
    for make in [connected_link as fn(&mut LinkContext) -> Link, timer_recovery_link] {
        let mut ctx = with_own_timers(link_context());
        let link = make(&mut ctx);
        assert_eq!(
            answered(link, &mut ctx, sabme_command()),
            (
                "Connected".to_string(),
                Modulus::Mod128,
                Effects {
                    transmit: vec![ua_answer()],
                    timers: Timers::stop(TimerId::T1).and_start(TimerId::T3, OWN_T3),
                    indications: vec![Indication::Error { code: ErrorCode::F }],
                    ..Effects::EMPTY
                }
            )
        );
    }
}

#[test]
fn a_poll_of_another_link_starts_the_idle_timer_over() {
    let (link, mut ctx) = under_master();
    ctx.params.idle_timeout = Some(OWN_T3);
    let (link, effects) = link.take_turn(&mut ctx);
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(effects, Effects { timers: Timers::start(TimerId::T3, OWN_T3), ..Effects::EMPTY });
}

#[test]
fn a_masters_frame_without_a_poll_is_no_turn() {
    let (link, mut ctx) = under_master();
    let (link, _) = link.handle(&mut ctx, data(b"one"));
    let rr = as_master(Frame::command_s(
        local(),
        remote(),
        SupervisoryKind::Rr,
        Seq::zero(Modulus::Mod8),
        Poll::NoPoll,
    ));
    let (_link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr));
    assert_eq!(effects.transmit, vec![]);
}

#[test]
fn a_poll_that_acknowledges_everything_clears_the_unanswered_count() {
    let (link, mut ctx) = under_master();
    let (link, _) = link.handle(&mut ctx, data(b"one"));
    let (link, _) = turn(link, &mut ctx, poll(0));
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });
    let (link, _) = turn(link, &mut ctx, poll(0));
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 1 });
    let _ = turn(link, &mut ctx, poll(1));
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });
}

#[test]
fn a_second_turn_with_nothing_new_to_say_is_empty() {
    let (link, mut ctx) = under_master();
    let (_link, effects) = link.take_turn(&mut ctx);
    assert_eq!(effects.transmit, vec![], "the UA went in the first");
}

#[test]
fn only_a_link_that_is_up_has_a_connected_state() {
    let vs = |link: &Link| link.connected().map(Connected::vs);
    assert_eq!(vs(&Link::Disconnected(Disconnected)), None);
    let mut ctx = link_context();
    assert_eq!(vs(&negotiating(&mut ctx)), None);

    let mut ctx = link_context();
    let (link, _) = send(connected_link(&mut ctx), &mut ctx);
    assert_eq!(vs(&link), Some(Seq::new(1, Modulus::Mod8).unwrap()));
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    assert_eq!(vs(&link), Some(Seq::new(1, Modulus::Mod8).unwrap()));
}

#[test]
fn a_link_recovering_when_a_master_first_speaks_leaves_recovery() {
    let mut ctx = link_context().with_dama_slave(SLAVE);
    let (link, _) =
        Link::Disconnected(Disconnected).handle(&mut ctx, Event::FrameReceived(sabm_command()));
    let (link, effects) = link.handle(&mut ctx, data(b"one"));
    assert_eq!(effects.transmit.len(), 1, "sent at once, no master yet");
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");

    let (link, effects) = turn(link, &mut ctx, poll(0));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(
        said(&effects.transmit),
        vec![
            (
                ControlField::S {
                    kind: SupervisoryKind::Rr,
                    nr: Seq::new(0, Modulus::Mod8).unwrap(),
                    poll_final: PollFinal::Final(Final::Final),
                },
                vec![]
            ),
            (
                ControlField::I {
                    ns: Seq::new(0, Modulus::Mod8).unwrap(),
                    nr: Seq::new(0, Modulus::Mod8).unwrap(),
                    poll: Poll::NoPoll,
                },
                b"one".to_vec()
            ),
        ],
        "the poll is answered, and what the master has not acknowledged goes again"
    );
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 1 });

    let (link, effects) = turn(link, &mut ctx, poll(1));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(
        said(&effects.transmit),
        vec![(
            ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(0, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::Final),
            },
            vec![]
        )]
    );
    assert_eq!(ctx.dama(), Dama::UnderMaster { slave: SLAVE, unanswered: 0 });

    let (link, effects) = link.handle(&mut ctx, data(b"two"));
    assert_eq!(effects.indications, vec![], "taken, not handed back");
    assert_eq!(effects.transmit, vec![]);
    let (_link, effects) = turn(link, &mut ctx, poll(1));
    assert_eq!(said(&effects.transmit), vec![poll_answered(0), our_text(1, b"two")]);
}

/// A port that offers compression asks with PI 0x10 and, answering a
/// peer's XID that offers it, accepts with PI 0x11, which is what
/// LinBPQ reads in a response (L2Code.c, its XID response's case 17);
/// the link then compresses.
#[test]
fn a_port_that_offers_compression_asks_for_it_and_accepts_it() {
    let compressing = || {
        LinkContext::new(
            local(),
            remote(),
            NegotiatedParams::from(super::super::state::Configured {
                compression: true,
                ..Default::default()
            }),
            NonZeroU32::new(1200).unwrap(),
        )
    };
    let mut ctx = compressing();
    let (_, asked) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    assert!(asked.transmit[0].info().ends_with(&[0x10, 0x00]), "{:02X?}", asked.transmit[0].info());

    let mut ctx = compressing();
    let mut xid = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll);
    let mut offer = LINBPQ_XID.to_vec();
    offer[3] += 2;
    offer.extend_from_slice(&[0x10, 0x00]);
    xid = xid.with_info(Bytes::from(offer));
    let (_, answered) =
        Link::Disconnected(Disconnected).handle(&mut ctx, Event::FrameReceived(xid));
    assert!(
        answered.transmit[0].info().ends_with(&[0x11, 0x00]),
        "{:02X?}",
        answered.transmit[0].info()
    );
    assert!(ctx.compression());
}

/// A link whose peer's XID was answered and whose SABM(E) has not come.
fn answered_xid(ctx: &mut LinkContext) -> Link {
    let (link, _) = Link::Disconnected(Disconnected)
        .handle(ctx, Event::FrameReceived(remote_to_local::u_command(Unnumbered::Xid, Poll::Poll)));
    assert!(matches!(link, Link::XidAnswered(_)), "{link}");
    link
}

/// While the SABM(E) is awaited, a UI frame's poll is
/// answered as with no link, and the agreement kept; a disconnect
/// request, the kill timer's, ends it with
/// nothing sent; data is handed back, there being no link; and any
/// other command is the Disconnected state's, DM and no link.
#[test]
fn an_answered_xid_waits_for_its_sabm_and_nothing_else() {
    let mut ctx = link_context();
    let ui = ui_frame(b"beacon", Poll::Poll);
    let (link, effects) = answered_xid(&mut ctx).handle(&mut ctx, Event::FrameReceived(ui));
    assert!(matches!(link, Link::XidAnswered(_)), "{link}");
    assert_eq!(
        effects,
        Effects {
            transmit: vec![Frame::response_u(remote(), local(), Unnumbered::Dm, Final::Final,)],
            ..Effects::EMPTY
        }
    );

    let (link, effects) = answered_xid(&mut ctx).handle(&mut ctx, Event::DisconnectRequest);
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    assert_eq!(effects, Effects::EMPTY);

    let (link, effects) = answered_xid(&mut ctx).handle(
        &mut ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"x")),
    );
    assert!(matches!(link, Link::XidAnswered(_)), "{link}");
    assert_eq!(
        effects.indications,
        vec![Indication::DataRequestRejected {
            pid: urf_protocol::ax25::Pid::NoLayer3,
            data: Bytes::from_static(b"x"),
        }]
    );

    let link = answered_xid(&mut ctx);
    assert_eq!(
        answered(link, &mut ctx, remote_to_local::u_command(Unnumbered::Disc, Poll::Poll)),
        (
            "Disconnected".to_string(),
            Modulus::Mod8,
            Effects {
                transmit: vec![Frame::response_u(remote(), local(), Unnumbered::Dm, Final::Final,)],
                ..Effects::EMPTY
            }
        )
    );
}

// --- A DISC or a hang-up while the link asks ---

/// What drives a new link to one of the states asking the peer.
type Ask = fn(&mut LinkContext) -> Link;

/// A link asking with SABM, with SABME, or with XID, and its state's name.
fn asking() -> [(Ask, &'static str); 3] {
    [(asking_with_sabm, "SabmSent"), (asking_with_sabme, "SabmeSent"), (negotiating, "XidSent")]
}

#[test]
fn a_link_asking_answers_the_peers_disc_with_dm_and_keeps_asking() {
    for (ask, state) in asking() {
        let mut ctx = link_context();
        let link = ask(&mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
        let expected = Effects { transmit: vec![dm_refusing()], ..Effects::EMPTY };
        assert_eq!((link.to_string(), effects), (state.to_string(), expected));
    }
}

#[test]
fn a_session_that_hangs_up_while_the_xid_is_out_is_released_at_once() {
    let mut ctx = link_context();
    let link = negotiating(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::DisconnectRequest);
    let expected = Effects {
        timers: Timers::stop(TimerId::T1),
        indications: vec![Indication::DisconnectConfirm],
        ..Effects::EMPTY
    };
    assert_eq!((link.to_string(), effects), ("Disconnected".to_string(), expected));
}

/// Our DISC, P set.
fn disc_out() -> Frame {
    Frame::command_u(remote(), local(), Unnumbered::Disc, Poll::Poll)
}

#[test]
fn a_session_that_hangs_up_while_the_sabm_is_out_is_released_when_the_link_comes_up() {
    for (ask, state) in &asking()[..2] {
        for expiries in 0..2 {
            let mut ctx = link_context();
            let mut link = ask(&mut ctx);
            let (next, effects) = link.handle(&mut ctx, Event::DisconnectRequest);
            assert_eq!((next.to_string(), effects), (state.to_string(), Effects::EMPTY));
            link = next;
            for _ in 0..expiries {
                let (next, _) = link.handle(&mut ctx, Event::T1Expired);
                link = next;
            }
            let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
            let expected = Effects {
                transmit: vec![disc_out()],
                timers: Timers::start(TimerId::T1, ctx.t1()),
                ..Effects::EMPTY
            };
            assert_eq!(
                (link.to_string(), effects),
                ("AwaitingRelease".to_string(), expected),
                "{state} after {expiries} T1 expiries"
            );
        }
    }
}

#[test]
fn a_link_asked_to_hang_up_answers_the_peers_same_request_and_keeps_asking() {
    for (ask, state, same) in [
        (asking_with_sabm as Ask, "SabmSent", sabm_command()),
        (asking_with_sabme, "SabmeSent", sabme_command()),
    ] {
        let mut ctx = link_context();
        let link = ask(&mut ctx);
        let (link, _) = link.handle(&mut ctx, Event::DisconnectRequest);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(same));
        let expected = Effects { transmit: vec![ua_answer()], ..Effects::EMPTY };
        assert_eq!((link.to_string(), effects), (state.to_string(), expected));
    }
}

// --- F on the answer to a SABM(E) or an XID ---

#[test]
fn a_link_asking_takes_only_a_final_ua_or_dm_for_the_answer() {
    let error_d = Effects {
        indications: vec![Indication::Error { code: super::super::state::ErrorCode::D }],
        ..Effects::EMPTY
    };
    let ua = remote_to_local::u_response(Unnumbered::Ua, Final::NotFinal);
    let dm = remote_to_local::u_response(Unnumbered::Dm, Final::NotFinal);
    for (ask, state) in &asking()[..2] {
        for (frame, expected) in [(ua.clone(), error_d.clone()), (dm.clone(), Effects::EMPTY)] {
            let mut ctx = link_context();
            let link = ask(&mut ctx);
            let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
            assert_eq!((link.to_string(), effects), (state.to_string(), expected));
        }
    }
    let mut ctx = link_context();
    let link = negotiating(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm));
    assert_eq!((link.to_string(), effects), ("XidSent".to_string(), Effects::EMPTY));
}

// --- A UA with no link ---

#[test]
fn a_ua_with_no_link_is_reported_as_errors_c_and_d() {
    let expected = Effects {
        indications: vec![
            Indication::Error { code: super::super::state::ErrorCode::C },
            Indication::Error { code: super::super::state::ErrorCode::D },
        ],
        ..Effects::EMPTY
    };
    for f in [Final::Final, Final::NotFinal] {
        let ua = remote_to_local::u_response(Unnumbered::Ua, f);
        assert_eq!(stray(ua), expected, "{f:?}");
    }
}

// --- An FRMR on a link that is up ---

/// A link up at modulo 128, from our SABME.
fn connected_v22_link(ctx: &mut LinkContext) -> Link {
    let link = asking_with_sabme(ctx);
    let (link, _) = link.handle(ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    link
}

#[test]
fn an_frmr_before_the_peer_has_acknowledged_ours_releases_the_link_to_ask_for_it_again() {
    for up in [connected_link as Ask, timer_recovery_link, connected_v22_link] {
        let mut ctx = link_context();
        let link = up(&mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frmr_response()));
        let expected = Effects {
            transmit: vec![disc_out()],
            timers: Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.t1()),
            indications: vec![Indication::Error { code: super::super::state::ErrorCode::K }],
            ..Effects::EMPTY
        };
        assert_eq!((link.to_string(), effects), ("AwaitingRelease".to_string(), expected));
    }
}

#[test]
fn an_frmr_after_the_peer_has_acknowledged_ours_asks_for_the_link_again() {
    let mut ctx = link_context();
    let (link, _) = send(connected_link(&mut ctx), &mut ctx);
    let (link, _) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal)),
    );
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frmr_response()));
    let expected = Effects {
        transmit: vec![sabm_out()],
        timers: Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.t1()),
        indications: vec![Indication::Error { code: super::super::state::ErrorCode::K }],
        ..Effects::EMPTY
    };
    assert_eq!((link.to_string(), effects), ("SabmSent".to_string(), expected));
}

#[test]
fn a_link_released_after_an_frmr_is_asked_for_again_on_the_answer_to_its_disc() {
    for (up, state, kind) in [
        (connected_link as Ask, "SabmSent", Unnumbered::Sabm),
        (connected_v22_link, "SabmeSent", Unnumbered::Sabme),
    ] {
        for answer in [Unnumbered::Ua, Unnumbered::Dm] {
            let mut ctx = link_context();
            let link = up(&mut ctx);
            let (link, _) = link.handle(&mut ctx, Event::FrameReceived(frmr_response()));
            let (link, effects) = link.handle(
                &mut ctx,
                Event::FrameReceived(remote_to_local::u_response(answer, Final::Final)),
            );
            let expected = Effects {
                transmit: vec![Frame::command_u(remote(), local(), kind, Poll::Poll)],
                timers: Timers::start(TimerId::T1, ctx.t1()),
                ..Effects::EMPTY
            };
            assert_eq!((link.to_string(), effects), (state.to_string(), expected), "{answer:?}");
        }
    }
}

#[test]
fn a_session_that_hangs_up_while_the_link_is_released_to_be_asked_for_again_is_let_go() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(frmr_response()));
    let (link, _) = link.handle(&mut ctx, Event::DisconnectRequest);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert_eq!(
        (link.to_string(), effects),
        (
            "Disconnected".to_string(),
            Effects {
                timers: Timers::stop(TimerId::T1),
                indications: vec![Indication::DisconnectConfirm],
                ..Effects::EMPTY
            }
        )
    );
}

#[test]
fn a_link_released_after_an_frmr_whose_disc_goes_unanswered_is_given_up_at_n2() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (mut link, _) = link.handle(&mut ctx, Event::FrameReceived(frmr_response()));
    for _ in 0..ctx.params.max_retries {
        let (next, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert_eq!(effects.transmit, vec![disc_out()]);
        link = next;
    }
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(
        (link.to_string(), effects.indications),
        (
            "Disconnected".to_string(),
            vec![Indication::Error { code: super::super::state::ErrorCode::H }]
        )
    );
}

#[test]
fn an_frmr_hands_out_what_the_peer_sent_before_the_link_is_asked_for_again() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(first_i_frame()));
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frmr_response()));
    assert!(matches!(link, Link::AwaitingRelease(_)), "{link}");
    assert_eq!(
        effects.indications,
        vec![
            Indication::Data {
                pid: urf_protocol::ax25::Pid::NoLayer3,
                data: Bytes::from_static(b"data"),
            },
            Indication::Error { code: super::super::state::ErrorCode::K },
        ]
    );
}

#[test]
fn a_link_asked_for_again_after_an_frmr_is_up_on_the_ua() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(frmr_response()));
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::SabmSent(_)), "{link}");
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
}

fn i_field_of(ctx: &LinkContext, octets: usize, [ns, nr]: [u8; 2], poll: Poll) -> Frame {
    let seq = |value| Seq::new(value, ctx.modulus()).unwrap();
    let info = Bytes::from(vec![0xAA; octets]);
    let pid = urf_protocol::ax25::Pid::NoLayer3;
    Frame::command_i(local(), remote(), seq(ns), seq(nr), poll, pid, info)
}

fn too_long(octets: usize, limit: u16) -> Indication {
    Indication::Error { code: super::super::state::ErrorCode::O { octets, limit } }
}

fn rr_from_peer(ctx: &LinkContext, nr: u8) -> Event {
    let nr = Seq::new(nr, ctx.modulus()).unwrap();
    let f = Final::NotFinal;
    Event::FrameReceived(Frame::response_s(local(), remote(), SupervisoryKind::Rr, nr, f))
}

#[test]
fn an_i_field_of_n1_octets_is_taken() {
    for up in [connected_link as Ask, timer_recovery_link, connected_v22_link] {
        let mut ctx = link_context();
        let link = up(&mut ctx);
        let state = link.to_string();
        let frame = i_field_of(&ctx, 256, [0, 0], Poll::NoPoll);
        let (mut link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
        assert_eq!((link.to_string(), effects.indications), (state, vec![]));
        let (_, data, _) = link.take_rx_data(&ctx).expect("the peer's frame");
        assert_eq!(data.len(), 256);
    }
}

#[test]
fn an_i_field_longer_than_n1_before_the_peer_has_acknowledged_ours_releases_the_link_to_ask_again()
{
    for up in [connected_link as Ask, timer_recovery_link, connected_v22_link] {
        let mut ctx = link_context();
        let link = up(&mut ctx);
        let frame = i_field_of(&ctx, 257, [0, 0], Poll::NoPoll);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
        let expected = Effects {
            transmit: vec![disc_out()],
            timers: Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.t1()),
            indications: vec![too_long(257, 256)],
            ..Effects::EMPTY
        };
        assert_eq!((link.to_string(), effects), ("AwaitingRelease".to_string(), expected));
    }
}

#[test]
fn an_i_field_longer_than_n1_after_the_peer_has_acknowledged_ours_asks_for_the_link_again() {
    for (up, state, kind) in [
        (connected_link as Ask, "SabmSent", Unnumbered::Sabm),
        (connected_v22_link, "SabmeSent", Unnumbered::Sabme),
    ] {
        for recovering in [false, true] {
            for poll in [Poll::NoPoll, Poll::Poll] {
                let mut ctx = link_context();
                let (link, _) = send(up(&mut ctx), &mut ctx);
                let acknowledged = rr_from_peer(&ctx, 1);
                let (mut link, _) = link.handle(&mut ctx, acknowledged);
                if recovering {
                    link = send(link, &mut ctx).0;
                    link = link.handle(&mut ctx, Event::T1Expired).0;
                    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
                }
                let frame = i_field_of(&ctx, 257, [0, 1], poll);
                let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
                let expected = Effects {
                    transmit: vec![Frame::command_u(remote(), local(), kind, Poll::Poll)],
                    timers: Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.t1()),
                    indications: vec![too_long(257, 256)],
                    ..Effects::EMPTY
                };
                let case = format!("recovering: {recovering}, {poll:?}");
                assert_eq!((link.to_string(), effects), (state.to_string(), expected), "{case}");
            }
        }
    }
}

#[test]
fn an_i_field_longer_than_n1_hands_out_what_the_peer_sent_before_it() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(first_i_frame()));
    let frame = i_field_of(&ctx, 257, [1, 0], Poll::NoPoll);
    let (_, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
    assert_eq!(effects.indications, vec![unread(), too_long(257, 256)]);
}

#[test]
fn a_link_that_takes_260_octets_stays_up_for_260_and_is_established_again_for_261() {
    for up in [connected_link as Ask, timer_recovery_link] {
        let mut ctx = link_context().with_least_receive_limit(260);
        let link = up(&mut ctx);
        let state = link.to_string();
        let frame = i_field_of(&ctx, 260, [0, 0], Poll::NoPoll);
        let (mut link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
        assert_eq!((link.to_string(), effects.indications), (state, vec![]));
        let (_, data, _) = link.take_rx_data(&ctx).expect("the peer's frame");
        assert_eq!(data.len(), 260);

        let frame = i_field_of(&ctx, 261, [1, 0], Poll::NoPoll);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
        assert_eq!(link.to_string(), "AwaitingRelease");
        assert_eq!(effects.transmit, vec![disc_out()]);
        assert_eq!(effects.indications, vec![too_long(261, 260)]);
    }
}

#[test]
fn a_peer_that_sends_the_long_i_field_again_before_taking_anything_is_given_up_on() {
    let mut ctx = link_context().with_version(Version::V20);
    let link = called_v20(&mut ctx);
    let frame = i_field_of(&ctx, 257, [0, 0], Poll::NoPoll);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(frame.clone()));
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert_eq!(link.to_string(), "SabmSent");
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
    let expected = Effects {
        transmit: vec![disc_out()],
        timers: Timers::stop(TimerId::T1).and_stop(TimerId::T3),
        indications: vec![too_long(257, 256), Indication::Failed],
        ..Effects::EMPTY
    };
    assert_eq!((link.to_string(), effects), ("Disconnected".to_string(), expected));
}

// --- What the peer sent goes to the session before the link does ---

/// What `first_i_frame` hands the session when the link it arrived on goes.
fn unread() -> Indication {
    Indication::Data { pid: urf_protocol::ax25::Pid::NoLayer3, data: Bytes::from_static(b"data") }
}

/// `link` holding the peer's first I frame, which the session has not taken.
fn holding_unread(link: Link, ctx: &mut LinkContext) -> Link {
    let (link, _) = link.handle(ctx, Event::FrameReceived(first_i_frame()));
    link
}

#[test]
fn a_dm_on_a_link_that_is_up_hands_out_what_the_peer_sent_first() {
    for up in [connected_link as Ask, timer_recovery_link] {
        let mut ctx = link_context();
        let link = holding_unread(up(&mut ctx), &mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
        assert_eq!(
            (link.to_string(), effects.indications),
            ("Disconnected".to_string(), vec![unread(), Indication::NoLink { remote: remote() }])
        );
    }
}

#[test]
fn a_refused_sabme_hands_out_what_the_peer_sent_first() {
    let mut ctx = v20_only_ctx();
    let link = holding_unread(connected_v20_link(&mut ctx), &mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme_command()));
    assert_eq!(
        (link.to_string(), effects.indications),
        ("Disconnected".to_string(), vec![unread(), Indication::ConnectRefused])
    );
}

#[test]
fn a_link_with_no_route_hands_out_what_the_peer_sent_first() {
    for up in [connected_link as Ask, timer_recovery_link] {
        let mut ctx = link_context();
        let link = holding_unread(up(&mut ctx), &mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::NoRoute);
        assert_eq!(
            (link.to_string(), effects.indications),
            ("Disconnected".to_string(), vec![unread(), Indication::NoRoute])
        );
    }
}

#[test]
fn a_link_that_gives_up_at_n2_hands_out_what_the_peer_sent_first() {
    let mut ctx = link_context();
    let mut link = holding_unread(connected_link(&mut ctx), &mut ctx);
    for _ in 0..ctx.params.max_retries {
        let (next, _) = link.handle(&mut ctx, Event::T1Expired);
        link = next;
    }
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(
        (link.to_string(), effects.indications),
        (
            "Disconnected".to_string(),
            vec![unread(), Indication::Error { code: super::super::state::ErrorCode::T }]
        )
    );
}

#[test]
fn a_link_reset_by_the_peer_hands_out_what_the_peer_sent_first() {
    let mut ctx = link_context();
    let link = holding_unread(answered_and_sending(&mut ctx), &mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert_eq!(
        (link.to_string(), effects.indications),
        (
            "Connected".to_string(),
            vec![unread(), Indication::Error { code: super::super::state::ErrorCode::F }]
        )
    );
}

// --- An N(R) outside V(A)..=V(S): reported, dropped, and the link stays ---

#[test]
fn an_nr_outside_the_window_is_reported_and_dropped_and_the_link_stays_up() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let stale_i = remote_to_local::i_command(0, 3, b"late");
    let error_j = Effects {
        indications: vec![Indication::Error { code: super::super::state::ErrorCode::J }],
        ..Effects::EMPTY
    };
    let (link, effects) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 3, Final::NotFinal)),
    );
    assert_eq!((link.to_string(), effects), ("Connected".to_string(), error_j.clone()));
    let (mut link, effects) = link.handle(&mut ctx, Event::FrameReceived(stale_i));
    assert_eq!((link.to_string(), effects), ("Connected".to_string(), error_j));
    assert_eq!(link.take_rx_data(&ctx), None, "the frame is dropped");

    let (mut link, _) = link.handle(&mut ctx, Event::FrameReceived(first_i_frame()));
    let (pid, data, _) = link.take_rx_data(&ctx).expect("data flows");
    assert_eq!((pid, data), (urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"data")));
}

// --- A SABM that starts a link over is not taken for a copy ---

/// Hand each frame `from` put on the air to `to`, and what `to` put on
/// the air in answer.
fn carry(
    to: Link,
    ctx: &mut LinkContext,
    frames: Vec<Frame>,
) -> (Link, Vec<Frame>, Vec<Indication>) {
    let mut link = to;
    let mut out = Vec::new();
    let mut told = Vec::new();
    for frame in frames {
        let (next, effects) = link.handle(ctx, Event::FrameReceived(frame));
        out.extend(effects.transmit);
        told.extend(effects.indications);
        link = next;
    }
    (link, out, told)
}

/// Carry `frames` to `to`, its answers back to `from`, and so on until
/// neither has anything to send: the two links, and what each was told.
fn exchanged(
    (to, to_ctx): (Link, &mut LinkContext),
    (from, from_ctx): (Link, &mut LinkContext),
    frames: Vec<Frame>,
) -> (Link, Link, Vec<Indication>, Vec<Indication>) {
    let (mut to, mut from, mut frames) = (to, from, frames);
    let (mut told_to, mut told_from) = (Vec::new(), Vec::new());
    while !frames.is_empty() {
        let (next, answers, told) = carry(to, to_ctx, frames);
        told_to.extend(told);
        to = next;
        let (next, again, told) = carry(from, from_ctx, answers);
        told_from.extend(told);
        from = next;
        frames = again;
    }
    (to, from, told_to, told_from)
}

/// A, which called B, and B, which has sent A "one" before A sent
/// anything: A has taken it, its acknowledgment still owed.
fn b_has_sent_one() -> (Link, LinkContext, Link, LinkContext) {
    let mut a_ctx = link_context().with_version(Version::V20);
    let mut b_ctx = LinkContext::new(
        remote(),
        local(),
        NegotiatedParams::v2_0_defaults(),
        NonZeroU32::new(1200).unwrap(),
    )
    .with_version(Version::V20);
    let (a, sabm) = Link::Disconnected(Disconnected).handle(&mut a_ctx, Event::ConnectRequest);
    let (b, a, _, _) =
        exchanged((Link::Disconnected(Disconnected), &mut b_ctx), (a, &mut a_ctx), sabm.transmit);
    let (b, first) = b.handle(
        &mut b_ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"one")),
    );
    let (a, _, _) = carry(a, &mut a_ctx, first.transmit);
    (a, a_ctx, b, b_ctx)
}

/// `text` as the session hears it.
fn heard(text: &'static [u8]) -> Indication {
    Indication::Data { pid: urf_protocol::ax25::Pid::NoLayer3, data: Bytes::from_static(text) }
}

#[test]
fn a_link_asked_for_again_after_an_frmr_is_started_over_at_the_far_end() {
    // B has heard no I frame from A when A, told FRMR, asks for the
    // link again.  B must start over, not answer a SABM as a copy of
    // the first, or the two ends' numbers part.
    let (a, mut a_ctx, b, mut b_ctx) = b_has_sent_one();
    let (a, again) = a.handle(&mut a_ctx, Event::FrameReceived(frmr_response()));
    assert_eq!(
        again.indications,
        vec![heard(b"one"), Indication::Error { code: super::super::state::ErrorCode::K },],
        "A hands out what B sent, once"
    );
    let (b, a, told, _) = exchanged((b, &mut b_ctx), (a, &mut a_ctx), again.transmit);
    assert_eq!(
        told,
        vec![Indication::Disconnect { remote: local() }, Indication::Connect { remote: local() },],
        "B starts over"
    );
    assert!(matches!(a, Link::Connected(_)), "{a}");

    let (_, second) = b.handle(
        &mut b_ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"two")),
    );
    let (mut a, _, _) = carry(a, &mut a_ctx, second.transmit);
    let (pid, data, _) = a.take_rx_data(&a_ctx).expect("B's next frame reaches A");
    assert_eq!((pid, data), (urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"two")));
}

/// B stands for LinBPQ, which takes a SABM for a copy of the first until
/// it has had an I frame from us (L2Code.c 1283-1287, 2547), so that an
/// RR ahead of the SABM tells it nothing; the same holds for any peer
/// when that RR is lost.  A's session hears each of B's frames once.
#[test]
fn after_an_frmr_a_peer_that_heard_only_our_unnumbered_frames_is_heard_once() {
    let (a, mut a_ctx, b, mut b_ctx) = b_has_sent_one();
    let (a, again) = a.handle(&mut a_ctx, Event::FrameReceived(frmr_response()));
    let mut told = again.indications;
    let unnumbered = again
        .transmit
        .into_iter()
        .filter(|frame| matches!(frame.control(), ControlField::U { .. }))
        .collect();
    let (b, a, _, told_a) = exchanged((b, &mut b_ctx), (a, &mut a_ctx), unnumbered);
    told.extend(told_a);
    let (b, second) = b.handle(
        &mut b_ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"two")),
    );
    let (mut a, _, told_a, _) = exchanged((a, &mut a_ctx), (b, &mut b_ctx), second.transmit);
    told.extend(told_a);
    while let Some((pid, data, _)) = a.take_rx_data(&a_ctx) {
        told.push(Indication::Data { pid, data });
    }
    let data: Vec<_> =
        told.into_iter().filter(|told| matches!(told, Indication::Data { .. })).collect();
    assert_eq!(data, vec![heard(b"one"), heard(b"two")]);
}

// --- A call given up waits two frame lifetimes before the next ---

/// Our SABM, P set.
fn sabm_out() -> Frame {
    Frame::command_u(remote(), local(), Unnumbered::Sabm, Poll::Poll)
}

/// A `v20` call on a port with a frame lifetime, refused by the peer's DM.
fn refused_with_a_lifetime(lifetime: Duration) -> (Link, LinkContext, Effects) {
    let mut ctx = link_context().with_version(Version::V20).with_frame_lifetime(lifetime);
    let (link, _) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
    (link, ctx, effects)
}

#[test]
fn a_call_after_one_given_up_waits_out_two_frame_lifetimes() {
    let lifetime = Duration::from_millis(450);
    let (link, mut ctx, effects) = refused_with_a_lifetime(lifetime);
    assert_eq!(
        (link.to_string(), effects),
        (
            "Settling".to_string(),
            Effects {
                timers: Timers::stop(TimerId::T1).and_start(TimerId::Lifetime, lifetime * 2),
                indications: vec![Indication::Disconnect { remote: remote() }],
                ..Effects::EMPTY
            }
        )
    );
    let (link, effects) = link.handle(&mut ctx, Event::ConnectRequest);
    assert_eq!(
        (link.to_string(), effects),
        ("Settling".to_string(), Effects::EMPTY),
        "held, not refused"
    );
    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!(
        (link.to_string(), effects),
        (
            "SabmSent".to_string(),
            Effects {
                transmit: vec![sabm_out()],
                timers: Timers::start(TimerId::T1, ctx.t1()),
                ..Effects::EMPTY
            }
        )
    );
}

#[test]
fn a_link_settling_takes_nothing_the_air_brings_and_then_has_no_link() {
    let (mut link, mut ctx, _) = refused_with_a_lifetime(Duration::from_millis(450));
    for frame in [sabm_command(), ua_response(), dm_response(), disc_command()] {
        let (next, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
        assert_eq!((next.to_string(), effects), ("Settling".to_string(), Effects::EMPTY));
        link = next;
    }
    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!((link.to_string(), effects), ("Disconnected".to_string(), Effects::EMPTY));
}

#[test]
fn a_call_held_while_settling_and_then_hung_up_is_never_placed() {
    let (link, mut ctx, _) = refused_with_a_lifetime(Duration::from_millis(450));
    let (link, _) = link.handle(&mut ctx, Event::ConnectRequest);
    let (link, effects) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert_eq!((link.to_string(), effects), ("Settling".to_string(), Effects::EMPTY));
    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert_eq!((link.to_string(), effects), ("Disconnected".to_string(), Effects::EMPTY));
}

#[test]
fn without_a_frame_lifetime_a_call_given_up_holds_nothing_back() {
    let mut ctx = link_context().with_version(Version::V20);
    let (link, _) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
    let (link, effects) = link.handle(&mut ctx, Event::ConnectRequest);
    assert_eq!((link.to_string(), effects.transmit), ("SabmSent".to_string(), vec![sabm_out()]));
}

// --- F on the answer to our DISC ---

#[test]
fn a_link_being_released_takes_only_a_final_ua_or_dm_for_the_answer() {
    let error_d = Effects {
        indications: vec![Indication::Error { code: super::super::state::ErrorCode::D }],
        ..Effects::EMPTY
    };
    for (frame, expected) in [
        (remote_to_local::u_response(Unnumbered::Ua, Final::NotFinal), error_d),
        (remote_to_local::u_response(Unnumbered::Dm, Final::NotFinal), Effects::EMPTY),
    ] {
        let mut ctx = link_context();
        let link = awaiting_release_link(&mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
        assert_eq!((link.to_string(), effects), ("AwaitingRelease".to_string(), expected));
    }
}

// --- A peer that FRMRs whatever we send is given up on, not asked for again and again ---

/// A v2.0 link up by our call, as a peer that FRMRs our I frames sees it.
fn called_v20(ctx: &mut LinkContext) -> Link {
    let (link, _) = Link::Disconnected(Disconnected).handle(ctx, Event::ConnectRequest);
    let (link, _) = link.handle(ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    link
}

/// `link` sends `text`, and the peer answers the I frame with FRMR.
fn frmred(link: Link, ctx: &mut LinkContext, text: &'static [u8]) -> (Link, Effects) {
    let (link, _) = link.handle(
        ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(text)),
    );
    link.handle(ctx, Event::FrameReceived(frmr_response()))
}

#[test]
fn a_peer_that_frmrs_again_before_taking_anything_is_given_up_on() {
    let mut ctx = link_context().with_version(Version::V20);
    let link = called_v20(&mut ctx);
    let (link, _) = frmred(link, &mut ctx, b"one");
    assert_eq!(link.to_string(), "AwaitingRelease", "released once");
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert_eq!(link.to_string(), "SabmSent", "asked for once");
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    let (link, effects) = frmred(link, &mut ctx, b"two");
    assert_eq!(
        (link.to_string(), effects),
        (
            "Disconnected".to_string(),
            Effects {
                transmit: vec![disc_out()],
                timers: Timers::stop(TimerId::T1).and_stop(TimerId::T3),
                indications: vec![
                    Indication::Error { code: super::super::state::ErrorCode::K },
                    Indication::Failed,
                ],
                ..Effects::EMPTY
            }
        )
    );
}

#[test]
fn a_peer_that_took_a_frame_on_the_new_link_is_asked_for_again_on_its_next_frmr() {
    let mut ctx = link_context().with_version(Version::V20);
    let link = called_v20(&mut ctx);
    let (link, _) = frmred(link, &mut ctx, b"one");
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    let (link, _) = link.handle(
        &mut ctx,
        Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"two")),
    );
    let (link, _) = link.handle(
        &mut ctx,
        Event::FrameReceived(remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal)),
    );
    let (link, _) = frmred(link, &mut ctx, b"three");
    assert_eq!(link.to_string(), "SabmSent");
}

#[test]
fn a_reject_under_a_master_waits_for_the_turn_and_is_the_answer() {
    let (link, mut ctx) = under_master();
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(masters_text(1, b"b")));
    assert_eq!(said(&effects.transmit), vec![]);
    let (_link, effects) = turn(link, &mut ctx, poll(0));
    assert_eq!(
        said(&effects.transmit),
        vec![(
            ControlField::S {
                kind: SupervisoryKind::Rej,
                nr: Seq::zero(Modulus::Mod8),
                poll_final: PollFinal::Final(Final::Final),
            },
            vec![]
        )]
    );
}

#[test]
fn a_poll_on_a_slave_port_no_master_has_spoken_on_leaves_the_link_be() {
    let mut ctx = link_context().with_dama_slave(SLAVE);
    let link = connected_link(&mut ctx);
    let (link, effects) = link.take_turn(&mut ctx);
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(effects, Effects::EMPTY);
    assert_eq!(ctx.dama(), Dama::Slave(SLAVE));
}

#[test]
fn a_poll_on_a_port_with_no_dama_leaves_the_link_be() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, effects) = link.take_turn(&mut ctx);
    assert!(matches!(link, Link::Connected(_)));
    assert_eq!(effects, Effects::EMPTY);
}

#[test]
fn a_connect_request_after_the_peer_has_acknowledged_ours_starts_the_link_over_from_zero() {
    for expiries in [0, 1] {
        let mut ctx = link_context();
        let (link, _) = send(connected_link(&mut ctx), &mut ctx);
        let rr = remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal);
        let (link, _) = link.handle(&mut ctx, Event::FrameReceived(rr));
        let (link, _) = send(link, &mut ctx);
        let link = (0..expiries).fold(link, |link, _| link.handle(&mut ctx, Event::T1Expired).0);

        let (link, effects) = link.handle(&mut ctx, Event::ConnectRequest);
        let expected = Effects {
            transmit: vec![sabm_out()],
            timers: Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.t1()),
            ..Effects::EMPTY
        };
        assert_eq!((link.to_string(), effects), ("SabmSent".to_string(), expected));

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
        assert_eq!(effects.indications, [Indication::ConnectConfirm]);
        assert_eq!((link.to_string(), link.outstanding()), ("Connected".to_string(), 0));
    }
}

#[test]
fn a_connect_request_before_the_peer_has_acknowledged_ours_releases_the_link_to_ask_for_it_again() {
    for up in [connected_link as Ask, timer_recovery_link, connected_v22_link] {
        let mut ctx = link_context();
        let link = up(&mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::ConnectRequest);
        let expected = Effects {
            transmit: vec![disc_out()],
            timers: Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.t1()),
            ..Effects::EMPTY
        };
        assert_eq!((link.to_string(), effects), ("AwaitingRelease".to_string(), expected));
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
        let asked = if ctx.params.modulus() == Modulus::Mod128 {
            UnnumberedKind::Sabme
        } else {
            UnnumberedKind::Sabm
        };
        assert_eq!(unnumbered_sent(&effects), [asked], "{link}");
    }
}

#[test]
fn a_link_counts_its_tries_while_recovering_and_none_when_down() {
    let mut ctx = link_context();
    assert_eq!(Link::Disconnected(Disconnected).tries(), 0);
    let link = connected_link(&mut ctx);
    assert_eq!(link.tries(), 0);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(link.tries(), 1);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(link.tries(), 2);
}

#[test]
fn a_link_that_is_calling_counts_the_times_its_sabm_went_unanswered() {
    let mut ctx = link_context().with_version(Version::V20);
    let (link, _) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
    assert_eq!(link.tries(), 0);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(link.tries(), 1);
}

#[test]
fn a_link_being_released_counts_the_tries_of_its_disc() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    let (link, _) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert!(matches!(link, Link::AwaitingRelease(_)), "{link}");
    assert_eq!(link.tries(), 0);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!(link.tries(), 1);
}

#[test]
fn a_link_settling_hands_data_back_and_lets_a_timer_lie() {
    let (link, mut ctx, _) = refused_with_a_lifetime(Duration::from_millis(450));
    let (link, effects) = send(link, &mut ctx);
    assert_eq!((link.to_string(), effects), ("Settling".to_string(), handed_back()));
    let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
    assert_eq!((link.to_string(), effects), ("Settling".to_string(), Effects::EMPTY));
}

#[test]
fn a_call_hung_up_while_its_tentative_sabme_is_out_ends_on_the_dm() {
    let mut ctx = link_context();
    let link = trying_sabme(&mut ctx);
    let (link, effects) = link.handle(&mut ctx, Event::DisconnectRequest);
    assert_eq!((link.to_string(), effects), ("SabmeTried".to_string(), Effects::EMPTY));
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
    assert_eq!(
        (link.to_string(), effects),
        (
            "Disconnected".to_string(),
            Effects {
                timers: Timers::stop(TimerId::T1),
                indications: vec![Indication::Disconnect { remote: remote() }],
                ..Effects::EMPTY
            }
        )
    );
}

#[test]
fn the_lifetime_timer_runs_on_in_timer_recovery_while_a_frame_is_outstanding() {
    let lifetime = Duration::from_millis(200);
    let mut ctx = link_context().with_frame_lifetime(lifetime);
    let link = connected_link(&mut ctx);
    let (link, _) = send(link, &mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    assert!(matches!(link, Link::TimerRecovery(_)));
    let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
    assert!(matches!(link, Link::TimerRecovery(_)));
    assert_eq!(
        effects,
        Effects { timers: Timers::start(TimerId::Lifetime, lifetime), ..Effects::EMPTY }
    );
}

fn connected(ctx: &mut LinkContext) -> Connected {
    let Link::Connected(connected) = connected_link(ctx) else {
        panic!("connected_link brings the link up");
    };
    connected
}

fn recovering(ctx: &mut LinkContext) -> TimerRecovery {
    let (link, _effects) = send(Link::Connected(connected(ctx)), ctx);
    let (Link::TimerRecovery(tr), _effects) = link.handle(ctx, Event::T1Expired) else {
        panic!("T1 with a frame outstanding is recovery");
    };
    tr
}

#[test]
fn a_connected_link_given_data_stays_up_with_the_frame_in_its_window() {
    let mut ctx = link_context();
    let s = connected(&mut ctx);
    let data = Event::DataRequest(urf_protocol::ax25::Pid::NoLayer3, Bytes::from_static(b"line"));

    let Transition::Up(Up::Connected(mut s), effects) = s.dispatch(&mut ctx, data) else {
        panic!("the link stays connected");
    };
    assert_eq!(
        effects,
        WindowEffects {
            timers: Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3),
            indications: Vec::new(),
            round_trip: RoundTrip::Begin,
            lesson: None,
        }
    );
    assert_eq!(s.windows.tx.take_frames().len(), 1);
}

#[test]
fn a_connected_link_asked_to_hang_up_leaves_with_its_disc() {
    let mut ctx = link_context();
    let s = connected(&mut ctx);

    let Transition::AwaitingRelease(_, effects) = s.dispatch(&mut ctx, Event::DisconnectRequest)
    else {
        panic!("the link leaves Connected");
    };
    assert_eq!(unnumbered_sent(&effects), [UnnumberedKind::Disc]);
}

#[test]
fn a_connected_link_sent_disc_leaves_disconnected_with_its_ua() {
    let mut ctx = link_context();
    let s = connected(&mut ctx);

    let Transition::Disconnected(_, effects) =
        s.dispatch(&mut ctx, Event::FrameReceived(disc_command()))
    else {
        panic!("the link leaves Connected");
    };
    assert_eq!(unnumbered_sent(&effects), [UnnumberedKind::Ua]);
}

#[test]
fn a_connected_link_sent_frmr_before_taking_anything_leaves_asked_with_its_disc() {
    let mut ctx = link_context();
    let s = connected(&mut ctx);

    let Transition::Asked(ConnectRequestResult::Released(_, effects)) =
        s.dispatch(&mut ctx, Event::FrameReceived(frmr_response()))
    else {
        panic!("the link is asked for again once released");
    };
    assert_eq!(unnumbered_sent(&effects), [UnnumberedKind::Disc]);
}

#[test]
fn a_recovering_link_asking_again_stays_up_with_the_enquiry_in_its_window() {
    let mut ctx = link_context();
    let tr = recovering(&mut ctx);

    let Transition::Up(Up::TimerRecovery(mut tr), effects) =
        tr.dispatch(&mut ctx, Event::T1Expired)
    else {
        panic!("the link stays in recovery");
    };
    assert_eq!(effects.round_trip, RoundTrip::Discard);
    assert_eq!(tr.inner.windows.tx.take_frames().len(), 1);
}

fn peers_xid(ctx: &LinkContext) -> Frame {
    let peer = super::super::xid::XidParams::capabilities(&ctx.params, false);
    remote_to_local::u_command(Unnumbered::Xid, Poll::Poll).with_info(Bytes::from(peer.encode()))
}

#[test]
fn a_link_our_xid_was_answered_for_segments() {
    let mut ctx = link_context();
    let link = negotiated_to_sabme(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert!(ctx.segments());
}

#[test]
fn a_link_that_answered_the_peers_xid_segments() {
    let mut ctx = link_context();
    let xid = peers_xid(&ctx);
    let (link, _) = Link::Disconnected(Disconnected).handle(&mut ctx, Event::FrameReceived(xid));
    assert!(matches!(link, Link::XidAnswered(_)), "{link}");
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert!(ctx.segments());
}

#[test]
fn a_link_called_with_sabm_after_its_xid_was_refused_does_not_segment() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert!(!ctx.segments());
}

#[test]
fn a_link_made_with_the_tentative_sabme_does_not_segment() {
    let mut ctx = link_context();
    let link = trying_sabme(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    assert!(matches!(link, Link::Negotiating(_)), "{link}");
    assert!(!ctx.segments());
}

#[test]
fn a_link_that_answered_a_sabm_does_not_segment() {
    let mut ctx = link_context();
    let (link, _) =
        Link::Disconnected(Disconnected).handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert!(!ctx.segments());
}

#[test]
fn a_link_that_answered_a_sabm_segments_when_its_neighbor_has_segment_unnegotiated() {
    let mut ctx = link_context().with_segment_unnegotiated(true);
    let (link, _) =
        Link::Disconnected(Disconnected).handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert!(ctx.segments());
}

#[test]
fn a_link_the_peer_resets_with_sabm_no_longer_segments() {
    let mut ctx = link_context();
    let link = negotiated_to_sabme(&mut ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert!(!ctx.segments());
}

#[test]
fn a_link_up_without_xid_segments_once_it_answers_the_peers_xid() {
    let mut ctx = link_context();
    let link = connected_link(&mut ctx);
    let xid = peers_xid(&ctx);
    let (link, _) = link.handle(&mut ctx, Event::FrameReceived(xid));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    assert!(ctx.segments());
}

const XID_128: [u8; 31] = [
    0x82, 0x80, 0x00, 0x1B, //
    0x02, 0x02, 0x21, 0x00, //
    0x03, 0x03, 0x82, 0xA8, 0x02, //
    0x06, 0x04, 0x00, 0x00, 0x08, 0x00, //
    0x08, 0x01, 0x02, //
    0x09, 0x04, 0x00, 0x00, 0x10, 0x00, //
    0x0A, 0x01, 0x0C,
];

const XID_8: [u8; 31] = [
    0x82, 0x80, 0x00, 0x1B, //
    0x02, 0x02, 0x21, 0x00, //
    0x03, 0x03, 0x82, 0xA4, 0x02, //
    0x06, 0x04, 0x00, 0x00, 0x08, 0x00, //
    0x08, 0x01, 0x02, //
    0x09, 0x04, 0x00, 0x00, 0x10, 0x00, //
    0x0A, 0x01, 0x0C,
];

fn port_with_a_window_of_7_and_an_n1_of_512() -> LinkContext {
    LinkContext::new(
        local(),
        remote(),
        NegotiatedParams::from(Configured {
            window_size: Mod8Window::new(7).unwrap(),
            max_info_len: NonZeroU16::new(512).unwrap(),
            ..Default::default()
        }),
        NonZeroU32::new(1200).unwrap(),
    )
}

fn configured_at(modulus: Modulus) -> NegotiatedParams {
    NegotiatedParams {
        recovery: Recovery::new(RejectMode::Rej, WindowSize::new(7, modulus).unwrap()),
        max_info_len: NonZeroU16::new(512).unwrap(),
        ack_timeout: Duration::from_millis(3000),
        resp_delay: Duration::from_millis(500),
        idle_timeout: Some(Duration::from_secs(180)),
        max_retries: 10,
        retries_restart: RetriesRestart::WhenRecovered,
        missing_frame_limit: None,
        xid_max_retries: 1,
        compression: Compression::Off,
    }
}

fn agreed_at(modulus: Modulus) -> NegotiatedParams {
    NegotiatedParams {
        recovery: Recovery::new(RejectMode::Rej, WindowSize::new(2, modulus).unwrap()),
        max_info_len: NonZeroU16::new(256).unwrap(),
        ack_timeout: Duration::from_millis(4096),
        max_retries: 12,
        ..configured_at(modulus)
    }
}

fn xid_command(info: &'static [u8]) -> Frame {
    remote_to_local::u_command(Unnumbered::Xid, Poll::Poll).with_info(Bytes::from_static(info))
}

fn xid_answer(info: &'static [u8]) -> Frame {
    Frame::response_u(remote(), local(), Unnumbered::Xid, Final::Final)
        .with_info(Bytes::from_static(info))
}

fn peers_rr(modulus: Modulus) -> Frame {
    let nr = Seq::zero(modulus);
    Frame::response_s(local(), remote(), SupervisoryKind::Rr, nr, Final::NotFinal)
}

fn peers_i_frame(modulus: Modulus) -> Frame {
    Frame::command_i(
        local(),
        remote(),
        Seq::zero(modulus),
        Seq::zero(modulus),
        Poll::NoPoll,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::from_static(b"data"),
    )
}

fn up_by(ctx: &mut LinkContext, call: Unnumbered) -> Link {
    let call = remote_to_local::u_command(call, Poll::Poll);
    let (link, _) = Link::Disconnected(Disconnected).handle(ctx, Event::FrameReceived(call));
    let rr = peers_rr(ctx.modulus());
    let (link, _) = link.handle(ctx, Event::FrameReceived(rr));
    assert!(matches!(link, Link::Connected(_)), "{link}");
    link
}

fn hears(link: Link, ctx: &mut LinkContext, frames: Vec<Frame>) -> (Link, Vec<Frame>) {
    let mut sent = Vec::new();
    let link = frames.into_iter().fold(link, |link, frame| {
        let (link, effects) = link.handle(ctx, Event::FrameReceived(frame));
        sent.extend(effects.transmit);
        link
    });
    (link, sent)
}

fn capacity(link: &Link) -> usize {
    let Link::Connected(connected) = link else {
        panic!("connected, got {link}");
    };
    connected.windows.rx.capacity()
}

fn xid_then(call: Unnumbered, xid: &'static [u8]) -> Vec<Frame> {
    vec![xid_command(xid), remote_to_local::u_command(call, Poll::Poll)]
}

#[test]
fn an_xid_then_a_sabme_with_no_link_make_one_with_what_the_answer_said() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let frames = xid_then(Unnumbered::Sabme, &XID_128);
    let (link, sent) = hears(Link::Disconnected(Disconnected), &mut ctx, frames);
    assert_eq!(sent, vec![xid_answer(&XID_128), ua_answer()]);
    assert_eq!(ctx.params, agreed_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 2);
    assert!(ctx.segments());
}

#[test]
fn an_xid_then_a_sabme_on_a_link_still_up_make_one_with_what_the_answer_said() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabme);
    assert!(!ctx.segments());
    let (link, sent) = hears(link, &mut ctx, xid_then(Unnumbered::Sabme, &XID_128));
    assert_eq!(sent, vec![xid_answer(&XID_128), ua_answer()]);
    assert_eq!(ctx.params, agreed_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 2);
    assert!(ctx.segments());
}

#[test]
fn an_xid_then_a_sabm_on_a_link_still_up_make_one_with_what_the_answer_said() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabm);
    let (link, sent) = hears(link, &mut ctx, xid_then(Unnumbered::Sabm, &XID_8));
    assert_eq!(sent, vec![xid_answer(&XID_8), ua_answer()]);
    assert_eq!(ctx.params, agreed_at(Modulus::Mod8));
    assert_eq!(capacity(&link), 2);
    assert!(ctx.segments());
}

#[test]
fn an_xid_for_modulo_128_then_a_sabme_on_a_link_at_modulo_8_make_the_link_they_make_with_none_up() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabm);
    let (link, sent) = hears(link, &mut ctx, xid_then(Unnumbered::Sabme, &XID_128));
    assert_eq!(sent, vec![xid_answer(&XID_128), ua_answer()]);
    assert_eq!(ctx.params, agreed_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 2);
    assert!(ctx.segments());
}

#[test]
fn an_xid_for_modulo_8_then_a_sabm_on_a_link_at_modulo_128_make_the_link_they_make_with_none_up() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabme);
    let (link, sent) = hears(link, &mut ctx, xid_then(Unnumbered::Sabm, &XID_8));
    assert_eq!(sent, vec![xid_answer(&XID_8), ua_answer()]);
    assert_eq!(ctx.params, agreed_at(Modulus::Mod8));
    assert_eq!(capacity(&link), 2);
    assert!(ctx.segments());
}

#[test]
fn an_xid_that_settles_selective_reject_on_a_link_up_with_a_window_of_7_narrows_it_to_4() {
    let saying = |window| {
        let mut xid = XID_8;
        xid[10] = 0x84;
        xid[12] = 0x22;
        xid[21] = window;
        Bytes::copy_from_slice(&xid)
    };
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabm);
    assert_eq!((capacity(&link), ctx.window().get()), (7, 7));
    let asked = remote_to_local::u_command(Unnumbered::Xid, Poll::Poll).with_info(saying(7));
    let (link, sent) = hears(link, &mut ctx, vec![asked]);
    let answer = Frame::response_u(remote(), local(), Unnumbered::Xid, Final::Final);
    assert_eq!(sent, vec![answer.with_info(saying(4))]);
    assert_eq!((capacity(&link), ctx.window().get()), (4, 4));
}

const OTHER_MODULUS: [(Unnumbered, Modulus, &[u8], Unnumbered, Modulus); 2] = [
    (Unnumbered::Sabm, Modulus::Mod8, &XID_128, Unnumbered::Sabme, Modulus::Mod128),
    (Unnumbered::Sabme, Modulus::Mod128, &XID_8, Unnumbered::Sabm, Modulus::Mod8),
];

#[test]
fn an_xid_for_the_other_modulus_leaves_the_link_that_is_up_as_it_is() {
    for (made_by, modulus, xid, _, _) in OTHER_MODULUS {
        let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
        let link = up_by(&mut ctx, made_by);
        let (link, sent) = hears(link, &mut ctx, vec![xid_command(xid)]);
        assert_eq!(sent, vec![xid_answer(xid)]);
        assert_eq!(ctx.params, configured_at(modulus));
        assert_eq!(capacity(&link), 7);
        assert!(!ctx.segments());
    }
}

#[test]
fn a_polled_ui_frame_between_an_xid_and_the_sabm_that_asks_for_it_leaves_what_they_agreed() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabm);
    let mut frames = xid_then(Unnumbered::Sabme, &XID_128);
    frames.insert(1, ui_frame(b"beacon", Poll::Poll));
    let (link, sent) = hears(link, &mut ctx, frames);
    let nr = Seq::zero(Modulus::Mod8);
    let rr = Frame::response_s(remote(), local(), SupervisoryKind::Rr, nr, Final::Final);
    assert_eq!(sent, vec![xid_answer(&XID_128), rr, ua_answer()]);
    assert_eq!(ctx.params, agreed_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 2);
}

#[test]
fn an_xid_for_the_other_modulus_is_forgotten_on_any_frame_but_the_sabm_that_asks_for_it() {
    for (made_by, modulus, xid, call, asked) in OTHER_MODULUS {
        let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
        let link = up_by(&mut ctx, made_by);
        let mut frames = xid_then(call, xid);
        frames.insert(1, peers_rr(modulus));
        let (link, sent) = hears(link, &mut ctx, frames);
        assert_eq!(sent, vec![xid_answer(xid), ua_answer()]);
        assert_eq!(ctx.params, configured_at(asked));
        assert_eq!(capacity(&link), 7);
        assert!(!ctx.segments());

        let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
        let link = up_by(&mut ctx, made_by);
        let (link, sent) = hears(link, &mut ctx, xid_then(made_by, xid));
        assert_eq!(sent, vec![xid_answer(xid), ua_answer()]);
        assert_eq!(ctx.params, configured_at(modulus));
        assert_eq!(capacity(&link), 7);
        assert!(!ctx.segments());
    }
}

#[test]
fn an_xid_that_cannot_be_read_on_a_link_that_is_up_is_answered_with_what_the_link_runs() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let frames = xid_then(Unnumbered::Sabme, &XID_128);
    let (link, _) = hears(Link::Disconnected(Disconnected), &mut ctx, frames);
    let (link, sent) = hears(link, &mut ctx, vec![xid_command(&[0x82])]);
    assert_eq!(sent, vec![xid_answer(&XID_128)]);
    assert_eq!(ctx.params, agreed_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 2);
    assert!(ctx.segments());

    const AS_CONFIGURED: [u8; 31] = [
        0x82, 0x80, 0x00, 0x1B, //
        0x02, 0x02, 0x21, 0x00, //
        0x03, 0x03, 0x82, 0xA8, 0x02, //
        0x06, 0x04, 0x00, 0x00, 0x10, 0x00, //
        0x08, 0x01, 0x07, //
        0x09, 0x04, 0x00, 0x00, 0x0B, 0xB8, //
        0x0A, 0x01, 0x0A,
    ];
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabme);
    let (link, sent) = hears(link, &mut ctx, vec![xid_command(&[0x82])]);
    assert_eq!(sent, vec![xid_answer(&AS_CONFIGURED)]);
    assert_eq!(ctx.params, configured_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 7);
    assert!(!ctx.segments());
}

#[test]
fn an_xid_asked_twice_and_then_a_sabme_on_a_recovering_link_make_one_with_what_the_answer_said() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabme);
    let (link, _) = link.handle(&mut ctx, Event::T3Expired);
    assert!(matches!(link, Link::TimerRecovery(_)), "{link}");
    let (link, _) = hears(link, &mut ctx, vec![xid_command(&XID_128)]);
    let (link, _) = link.handle(&mut ctx, Event::T1Expired);
    let (link, sent) = hears(link, &mut ctx, xid_then(Unnumbered::Sabme, &XID_128));
    assert_eq!(sent, vec![xid_answer(&XID_128), ua_answer()]);
    assert_eq!(ctx.params, agreed_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 2);
    assert!(ctx.segments());
}

#[test]
fn a_copy_of_the_sabme_that_made_the_link_keeps_what_an_xid_after_it_agreed() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let call = remote_to_local::u_command(Unnumbered::Sabme, Poll::Poll);
    let frames = vec![call.clone(), xid_command(&XID_128)];
    let (link, sent) = hears(Link::Disconnected(Disconnected), &mut ctx, frames);
    assert_eq!(sent, vec![ua_answer(), xid_answer(&XID_128)]);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(call));
    assert_eq!(effects, Effects { transmit: vec![ua_answer()], ..Effects::EMPTY });
    assert_eq!(ctx.params, agreed_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 2);
    assert!(ctx.segments());
}

#[test]
fn a_copy_of_the_sabm_that_made_the_link_keeps_what_an_xid_after_it_agreed() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let call = remote_to_local::u_command(Unnumbered::Sabm, Poll::Poll);
    let frames = vec![call.clone(), xid_command(&XID_8)];
    let (link, sent) = hears(Link::Disconnected(Disconnected), &mut ctx, frames);
    assert_eq!(sent, vec![ua_answer(), xid_answer(&XID_8)]);
    let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(call));
    assert_eq!(effects, Effects { transmit: vec![ua_answer()], ..Effects::EMPTY });
    assert_eq!(ctx.params, agreed_at(Modulus::Mod8));
    assert_eq!(capacity(&link), 2);
    assert!(ctx.segments());
}

#[test]
fn the_reset_an_xid_came_just_before_is_reported_as_any_reset_is() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabme);
    let (link, _) = hears(link, &mut ctx, vec![xid_command(&XID_128)]);
    let sabme = remote_to_local::u_command(Unnumbered::Sabme, Poll::Poll);
    let (_, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme));
    let t3 = Duration::from_secs(180);
    let expected = Effects {
        transmit: vec![ua_answer()],
        timers: Timers::stop(TimerId::T1).and_start(TimerId::T3, t3),
        indications: vec![Indication::Error { code: ErrorCode::F }],
        ..Effects::EMPTY
    };
    assert_eq!(effects, expected);
}

#[test]
fn a_sabme_after_an_xid_and_an_rr_starts_the_link_over_with_what_the_port_gave_it() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabme);
    let mut frames = xid_then(Unnumbered::Sabme, &XID_128);
    frames.insert(1, peers_rr(Modulus::Mod128));
    let (link, sent) = hears(link, &mut ctx, frames);
    assert_eq!(sent, vec![xid_answer(&XID_128), ua_answer()]);
    assert_eq!(ctx.params, configured_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 7);
    assert!(!ctx.segments());
}

#[test]
fn a_sabm_after_an_xid_and_an_i_frame_starts_the_link_over_with_what_the_port_gave_it() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabm);
    let mut frames = xid_then(Unnumbered::Sabm, &XID_8);
    frames.insert(1, peers_i_frame(Modulus::Mod8));
    let (link, sent) = hears(link, &mut ctx, frames);
    assert_eq!(sent, vec![xid_answer(&XID_8), ua_answer()]);
    assert_eq!(ctx.params, configured_at(Modulus::Mod8));
    assert_eq!(capacity(&link), 7);
    assert!(!ctx.segments());
}

#[test]
fn a_sabme_alone_on_a_negotiated_link_starts_it_over_with_what_the_port_gave_it() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let mut frames = xid_then(Unnumbered::Sabme, &XID_128);
    frames.push(peers_rr(Modulus::Mod128));
    let (link, _) = hears(Link::Disconnected(Disconnected), &mut ctx, frames);
    assert!(ctx.segments());
    let sabme = remote_to_local::u_command(Unnumbered::Sabme, Poll::Poll);
    let (link, sent) = hears(link, &mut ctx, vec![sabme]);
    assert_eq!(sent, vec![ua_answer()]);
    assert_eq!(ctx.params, configured_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 7);
    assert!(!ctx.segments());
}

#[test]
fn a_sabme_after_an_xid_that_cannot_be_read_starts_the_link_over_with_what_the_port_gave_it() {
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let link = up_by(&mut ctx, Unnumbered::Sabme);
    let (link, _) = hears(link, &mut ctx, xid_then(Unnumbered::Sabme, &[0x82]));
    assert_eq!(ctx.params, configured_at(Modulus::Mod128));
    assert_eq!(capacity(&link), 7);
    assert!(!ctx.segments());
}

const EACH_CALL: [(Unnumbered, Modulus, &[u8]); 2] =
    [(Unnumbered::Sabm, Modulus::Mod8, &XID_8), (Unnumbered::Sabme, Modulus::Mod128, &XID_128)];

#[test]
fn a_caller_that_asks_for_the_modulus_our_answer_did_not_name_never_had_the_answer() {
    for ((call, modulus, _), (_, _, xid)) in
        [(EACH_CALL[0], EACH_CALL[1]), (EACH_CALL[1], EACH_CALL[0])]
    {
        let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
        let link = Link::Disconnected(Disconnected);
        let (link, sent) = hears(link, &mut ctx, xid_then(call, xid));
        assert_eq!(sent, vec![xid_answer(xid), ua_answer()]);
        assert_eq!(ctx.params, configured_at(modulus));
        assert_eq!(capacity(&link), 7);
        assert!(!ctx.segments());
    }
}

#[test]
fn the_peers_call_after_an_xid_that_crossed_ours_makes_the_link_our_answer_said() {
    for (call, modulus, xid) in EACH_CALL {
        let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
        let link = negotiating(&mut ctx);
        let (link, sent) = hears(link, &mut ctx, xid_then(call, xid));
        assert_eq!(sent, vec![xid_answer(xid), ua_answer()]);
        assert_eq!(ctx.params, agreed_at(modulus));
        assert_eq!(capacity(&link), 2);
        assert!(ctx.segments());
    }
}

#[test]
fn the_peers_call_while_our_xid_is_out_makes_the_ports_link_where_our_answer_did_not_name_it() {
    for ((call, modulus, _), (_, _, xid)) in
        [(EACH_CALL[0], EACH_CALL[1]), (EACH_CALL[1], EACH_CALL[0])]
    {
        for frames in [xid_then(call, xid), vec![remote_to_local::u_command(call, Poll::Poll)]] {
            let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
            let link = negotiating(&mut ctx);
            let (link, _) = hears(link, &mut ctx, frames);
            assert_eq!(ctx.params, configured_at(modulus));
            assert_eq!(capacity(&link), 7);
            assert!(!ctx.segments());
        }
    }
}

#[test]
fn a_link_asked_for_again_after_an_frmr_is_the_one_the_port_gives_and_settles_nothing() {
    for acknowledged in [false, true] {
        let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
        let frames = xid_then(Unnumbered::Sabm, &XID_8);
        let (link, _) = hears(Link::Disconnected(Disconnected), &mut ctx, frames);
        assert!(ctx.segments());
        let mut answers = vec![frmr_response(), ua_response(), ua_response()];
        let link = if acknowledged {
            answers.pop();
            let (link, _) = send(link, &mut ctx);
            let rr = remote_to_local::s_response(SupervisoryKind::Rr, 1, Final::NotFinal);
            link.handle(&mut ctx, Event::FrameReceived(rr)).0
        } else {
            link
        };
        let (link, _) = hears(link, &mut ctx, answers);
        assert_eq!(ctx.params, configured_at(Modulus::Mod8));
        assert_eq!(capacity(&link), 7);
        assert!(!ctx.segments());
    }
}

#[test]
fn a_call_offers_what_the_port_gives_whatever_the_link_before_it_agreed() {
    const OFFER: [u8; 31] = [
        0x82, 0x80, 0x00, 0x1B, //
        0x02, 0x02, 0x21, 0x00, //
        0x03, 0x03, 0x86, 0xA8, 0x22, //
        0x06, 0x04, 0x00, 0x00, 0x10, 0x00, //
        0x08, 0x01, 0x07, //
        0x09, 0x04, 0x00, 0x00, 0x0B, 0xB8, //
        0x0A, 0x01, 0x0A,
    ];
    let mut ctx = port_with_a_window_of_7_and_an_n1_of_512();
    let mut frames = xid_then(Unnumbered::Sabm, &XID_8);
    frames.push(disc_command());
    let (link, _) = hears(Link::Disconnected(Disconnected), &mut ctx, frames);
    assert!(matches!(link, Link::Disconnected(_)), "{link}");
    let (_, effects) = link.handle(&mut ctx, Event::ConnectRequest);
    let offer = Frame::command_u(remote(), local(), Unnumbered::Xid, Poll::Poll)
        .with_info(Bytes::from_static(&OFFER));
    assert_eq!(effects.transmit, vec![offer]);
}
