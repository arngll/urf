// SPDX-License-Identifier: ISC

mod model;

use super::*;
use crate::mail::fbb::b2;
use crate::mail::fbb::lzhuf;
use crate::mail::fbb::proposal::Kind;
use crate::mail::fbb::proposal::Message;

fn fbb() -> SidFlags {
    sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap()
}

fn answering(tx_queue: Vec<TxEntry>) -> LinePhase {
    let ours = SidFlags::offered_to(Some(&partner()));
    LinePhase::answering(ours, fbb(), tx_queue, Some(&partner())).unwrap()
}

fn their_proposal(bid: &str, size: usize) -> Vec<String> {
    let proposal = Proposal::Message(proposal::Message {
        format: Kind::Binary,
        msg_type: message::Type::Personal,
        from: "VK2DOT".into(),
        to: "N7LEM".into(),
        at_bbs: crate::types::message::At::new("NOAM"),
        bid: crate::types::message::Bid::new(bid).unwrap(),
        size,
    });
    let (lines, trailer) = proposal::encode_proposals(&[proposal]);
    lines.into_iter().chain([trailer]).collect()
}

#[test]
fn the_answering_side_takes_the_partners_mail_then_proposes_its_own() {
    let entry = || make_tx_entry(message::Id(7), "VK2DOT", "OURS", b"ours");
    let mut phase = answering(vec![entry()]);
    let mut next = None;
    for line in their_proposal("THEIRS", 4) {
        let (actions, after) = step_line(phase, &line);
        assert_eq!(actions, vec![], "the caller proposes first; we say nothing");
        match after {
            Transition::Line(lp) => phase = lp,
            other => {
                next = Some(other);
                break;
            }
        }
    }
    let (actions, next) = expect_decide(next.expect("the trailer asks for a decision"))
        .decide(vec![Disposition::Accept]);
    assert_eq!(actions, vec![FwdAction::Send(b"FS +\r".to_vec())]);
    let Transition::Binary(receiving) = next else { panic!("{next:?}") };

    let mut body =
        transfer::encode("Hi", &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(), 0).unwrap();
    let (actions, next) = receiving.process_data(&mut body);
    assert_eq!(actions, vec![stored("THEIRS", "Hi", b"body"), proposed(&[entry()])]);
    let af = awaiting_fs(next);
    let ours = transfer::encode(&af.batch[0].title, &af.batch[0].wire, 0).unwrap();

    let (actions, next) = step_line(LinePhase::AwaitingFs(af), "FS +");
    assert_eq!(actions, vec![FwdAction::Send(ours)]);
    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(7) }, fq()]);
    expect_done(next, End::PartnerDisconnects);
}

#[test]
fn a_partner_with_nothing_to_propose_hears_our_proposals_or_fq() {
    let entry = || make_tx_entry(message::Id(7), "VK2DOT", "OURS", b"ours");
    let (actions, next) = step_line(answering(vec![entry()]), "FF");
    assert_eq!(actions, vec![proposed(&[entry()])]);
    assert!(matches!(next, Transition::Line(LinePhase::AwaitingFs(_))), "{next:?}");

    let (actions, next) = step_line(answering(vec![]), "FF");
    assert_eq!(actions, vec![fq()]);
    expect_done(next, End::PartnerDisconnects);

    let (actions, next) = step_line(answering(vec![]), "FQ");
    assert_eq!(actions, vec![]);
    expect_done(next, End::Disconnect);
}

#[test]
fn a_caller_whose_sid_offers_no_compression_is_refused_before_it_proposes() {
    let theirs = sid::parse_sid("[OLD-1.0-FH$]").unwrap();
    let refused = LinePhase::answering(SidFlags::offered_to(None), theirs, vec![], None);
    assert_eq!(refused.unwrap_err(), Error::NoCompressedForwarding);
}

fn make_tx_entry(msg_id: message::Id, to: &str, bid: &str, body: &[u8]) -> TxEntry {
    TxEntry {
        proposal: proposal::Message {
            format: Kind::Binary,
            msg_type: message::Type::Personal,
            from: "N7LEM".into(),
            to: to.into(),
            at_bbs: crate::types::message::At::new("NOAM"),
            bid: crate::types::message::Bid::new(bid).unwrap(),
            size: body.len(),
        },
        msg_id,
        body: body.to_vec(),
        created: Timestamp::from_second(1_700_000_000).unwrap(),
        subject: String::new(),
    }
}

/// Drive a `LinePhase` with a single line, returning (actions, transition).
fn step_line(phase: LinePhase, line: &str) -> (Vec<FwdAction>, Transition) {
    phase.process_line(line)
}

/// Assert that a transition is a `LinePhase` and return it.
/// Accept every proposal the partner made.
fn accept_all(transition: Transition) -> Transition {
    let deciding = expect_decide(transition);
    let n = deciding.proposals().len();
    deciding.decide(vec![Disposition::Accept; n]).1
}

fn expect_decide(transition: Transition) -> Deciding {
    match transition {
        Transition::Decide(d) => d,
        other => panic!("expected Decide, got {other:?}"),
    }
}

fn expect_line_ref(transition: &Transition) -> &LinePhase {
    match transition {
        Transition::Line(lp) => lp,
        other => panic!("expected Line, got {other:?}"),
    }
}

fn expect_line(transition: Transition) -> LinePhase {
    match transition {
        Transition::Line(lp) => lp,
        other => panic!("expected Line phase, got {other:?}"),
    }
}

/// Assert that a transition is `Done`.
fn expect_done(transition: Transition, end: End) {
    assert!(
        matches!(transition, Transition::Done(e) if e == end),
        "expected Done({end:?}), got {transition:?}"
    );
}

fn w1aw() -> ForwardRemoteConfig {
    ForwardRemoteConfig::new(crate::types::station::Id::parse("W1AW").unwrap())
}

fn partner() -> ForwardRemoteConfig {
    ForwardRemoteConfig { allow_b1: true, allow_b2: true, ..w1aw() }
}

#[test]
fn a_forward_session_offers_what_the_partners_block_allows_and_didadit() {
    let partner = ForwardRemoteConfig { allow_b1: true, ..w1aw() };
    let actions = AwaitingSid::new_outgoing(&partner, vec![]).on_connected();
    let sid = format!("[ubb-{}-FHB1D$]\r", env!("CARGO_PKG_VERSION"));
    assert_eq!(actions, vec![FwdAction::Send(sid.into_bytes())]);
}

fn after_fs(entries: Vec<TxEntry>, fs: &str) -> (Vec<FwdAction>, Transition) {
    let session = AwaitingSid::new_outgoing(&partner(), entries);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    step_line(expect_line(next), fs)
}

fn fq() -> FwdAction {
    FwdAction::Send(b"FQ\r".to_vec())
}

// --- SID exchange ---

fn our_sid() -> FwdAction {
    FwdAction::Send(format!("[ubb-{}-FHB12D$]\r", env!("CARGO_PKG_VERSION")).into_bytes())
}

#[test]
fn a_caller_says_its_sid_and_takes_its_turn_at_the_prompt_after_the_partners_sid() {
    let entry = || make_tx_entry(message::Id(1), "VK2DOT", "BID123", b"Hello world");
    let session = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(&partner(), vec![entry()]));
    let (actions, next) = step_line(session, "[FBB-7.0.10-FHB$]");
    assert_eq!(actions, vec![]);
    let (actions, next) = step_line(expect_line(next), "Hello K1ABC.");
    assert_eq!(actions, vec![]);
    let (actions, next) = step_line(expect_line(next), "de W1AW>");
    assert_eq!(actions, vec![our_sid(), proposed(&[entry()])]);
    assert!(matches!(next, Transition::Line(LinePhase::AwaitingFs(_))));
}

#[test]
fn a_caller_with_nothing_to_send_says_its_sid_and_ff_at_the_prompt() {
    let session = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(&partner(), vec![]));
    let (_, next) = step_line(session, "[FBB-7.0.10-FHB$]");
    let (actions, next) = step_line(expect_line(next), "de W1AW>");
    assert_eq!(actions, vec![our_sid(), FwdAction::Send(b"FF\r".to_vec())]);
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn a_prompt_before_the_partners_sid_draws_nothing() {
    let session = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(&partner(), vec![]));
    let (actions, next) = step_line(session, "de W1AW>");
    assert_eq!(actions, vec![]);
    assert!(matches!(next, Transition::Line(LinePhase::AwaitingSid(_))));
}

#[test]
fn on_connected_sends_sid() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    assert_eq!(session.on_connected(), vec![our_sid()]);
}

#[test]
fn sid_exchange_empty_queue() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    session.on_connected();

    let phase = LinePhase::AwaitingSid(session);
    let (actions, next) = step_line(phase, "[FBB-7.0.10-FHB$]");
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        FwdAction::Send(data) => {
            assert_eq!(&data[..], b"FF\r");
        }
        _ => panic!("expected Send(FF)"),
    }
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn sid_exchange_with_proposals() {
    let entry = || make_tx_entry(message::Id(1), "VK2DOT", "BID123", b"Hello world");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry()]);
    session.on_connected();

    let phase = LinePhase::AwaitingSid(session);
    let (actions, next) = step_line(phase, "[FBB-7.0.10-FHB$]");
    assert_eq!(actions, vec![proposed(&[entry()])]);
    assert!(matches!(next, Transition::Line(LinePhase::AwaitingFs(_))));
}

// --- FS response ---

#[test]
fn the_partners_next_line_after_the_bodies_confirms_them() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
    let (actions, next) = after_fs(vec![entry], "FS +");
    let body = transfer::encode(
        "BID123",
        &lzhuf::compress(b"Hello world", lzhuf::Framing::B0).unwrap(),
        0,
    )
    .unwrap();
    assert_eq!(actions, vec![FwdAction::Send(body)]);
    let receiving = expect_line(next);
    assert!(matches!(receiving, LinePhase::ReceivingProposals(_)));

    let (actions, next) = step_line(receiving, "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }, fq()]);
    expect_done(next, End::PartnerDisconnects);
}

#[test]
fn a_partner_asking_for_a_restart_is_sent_the_body_from_there() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
    let (actions, _) = after_fs(vec![entry], "FS !3");
    let wire = lzhuf::compress(b"Hello world", lzhuf::Framing::B0).unwrap();
    let body = transfer::encode("BID123", &wire, 3).unwrap();
    assert_eq!(actions, vec![FwdAction::Send(body)]);
}

#[test]
fn a_partner_that_quits_after_the_bodies_confirms_them_and_we_hang_up() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
    let (_, next) = after_fs(vec![entry], "FS +");

    let (actions, next) = step_line(expect_line(next), "FQ");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }]);
    expect_done(next, End::Disconnect);
}

#[test]
fn a_partner_that_proposes_after_the_bodies_confirms_them() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
    let (_, next) = after_fs(vec![entry], "FS +");

    let (actions, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 100");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }]);
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn a_refused_message_is_settled_and_not_sent() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello");
    let (actions, next) = after_fs(vec![entry], "FS -");
    assert_eq!(actions, vec![FwdAction::MarkRefused { msg_id: message::Id(42) }]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![fq()]);
    expect_done(next, End::PartnerDisconnects);
}

#[test]
fn a_deferred_message_is_neither_sent_nor_settled() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello");
    let (actions, next) = after_fs(vec![entry], "FS =");
    assert_eq!(actions, vec![]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![fq()]);
    expect_done(next, End::PartnerDisconnects);
}

#[test]
fn only_the_accepted_message_goes_out_and_is_confirmed() {
    let e1 = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"msg1");
    let e2 = make_tx_entry(message::Id(2), "W1AW", "BID2", b"msg2");
    let (actions, next) = after_fs(vec![e1, e2], "FS +-");
    let body = transfer::encode("BID1", &lzhuf::compress(b"msg1", lzhuf::Framing::B0).unwrap(), 0)
        .unwrap();
    assert_eq!(
        actions,
        vec![FwdAction::MarkRefused { msg_id: message::Id(2) }, FwdAction::Send(body)]
    );

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(1) }, fq()]);
    expect_done(next, End::PartnerDisconnects);
}

// --- Receiving proposals ---

#[test]
fn ff_with_nothing_to_send_is_answered_with_fq_and_the_partner_hangs_up() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![fq()]);
    expect_done(next, End::PartnerDisconnects);
}

#[test]
fn the_partners_fq_ends_the_session_and_we_hang_up() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

    let (actions, next) = step_line(expect_line(next), "FQ");
    assert_eq!(actions, vec![]);
    expect_done(next, End::Disconnect);
}

#[test]
fn the_last_reverse_body_hands_the_turn_back_with_ff() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 11");
    let next = accept_all(step_line(expect_line(next), "F>").1);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };

    let body = transfer::encode(
        "BID456",
        &lzhuf::compress(b"Hello world", lzhuf::Framing::B0).unwrap(),
        0,
    )
    .unwrap();
    let (actions, outcome) = receiving.process_data(&mut body.clone());
    assert_eq!(
        actions,
        vec![
            FwdAction::StoreMessage(Delivery {
                msg_type: message::Type::Personal,
                from: "VK2DOT".into(),
                dst: crate::test_util::station("N7LEM", "NOAM"),
                bid: crate::types::message::Bid::new("BID456"),
                subject: "BID456".into(),
                body: bytes::Bytes::from_static(b"Hello world"),
                attachments: vec![],
            }),
            FwdAction::Send(b"FF\r".to_vec()),
        ]
    );
    assert!(matches!(outcome, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn ignore_prompt_lines_in_sid_state() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    session.on_connected();

    let phase = LinePhase::AwaitingSid(session);
    let (actions, next) = step_line(phase, "");
    assert!(actions.is_empty());
    assert!(matches!(next, Transition::Line(LinePhase::AwaitingSid(_))));

    let phase = expect_line(next);
    let (actions, next) = step_line(phase, ">");
    assert!(actions.is_empty());
    assert!(matches!(next, Transition::Line(LinePhase::AwaitingSid(_))));
}

// --- B2 (Winlink) ---

fn awaiting_fs(transition: Transition) -> AwaitingFs {
    match transition {
        Transition::Line(LinePhase::AwaitingFs(af)) => af,
        other => panic!("expected AwaitingFs, got {other:?}"),
    }
}

#[test]
fn b2_negotiation_both_support() {
    let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    session.on_connected();

    let (actions, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
    let af = awaiting_fs(next);
    assert_eq!(af.transfer, Transfer::Blocks(Bodies::B2));
    assert!(
        matches!(af.batch[0].proposal, Proposal::Encapsulated { .. }),
        "{:?}",
        af.batch[0].proposal
    );
    assert_eq!(actions, vec![proposals_of(&af.batch)]);
}

#[test]
fn b2_negotiation_remote_no_b2() {
    let entry = || make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry()]);
    session.on_connected();

    let (actions, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    assert_eq!(awaiting_fs(next).transfer, Transfer::Blocks(Bodies::B0));
    assert_eq!(actions, vec![proposed(&[entry()])]);
}

#[test]
fn b2_fc_proposal_has_compressed_size() {
    let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello World test message");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
    match next {
        Transition::Line(LinePhase::AwaitingFs(af)) => {
            assert!(matches!(
                &af.batch[0].proposal,
                Proposal::Encapsulated { bid, compressed_size, .. }
                    if bid.as_str() == "BID1" && *compressed_size == af.batch[0].wire.len()
            ));
        }
        _ => panic!("expected AwaitingFs"),
    }
}

#[test]
fn b2_fs_accept_sends_compressed_body() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID1", b"Hello B2 message");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
    let af = awaiting_fs(next);
    let body = transfer::encode(&af.batch[0].title, &af.batch[0].wire, 0).unwrap();

    let (actions, next) = step_line(LinePhase::AwaitingFs(af), "FS +");
    assert_eq!(actions, vec![FwdAction::Send(body)]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }, fq()]);
    expect_done(next, End::PartnerDisconnects);
}

#[test]
fn b2_receive_fc_proposal() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
    let rx = expect_line(next);

    let (actions, next) = step_line(rx, "FC EM BID_REMOTE 5000 1234 0");
    assert!(actions.is_empty());
    match next {
        Transition::Line(LinePhase::ReceivingProposals(ref rp)) => {
            assert_eq!(rp.rx_proposals.len(), 1);
            assert_eq!(
                rp.rx_proposals[0],
                Proposal::Encapsulated {
                    bid: crate::types::message::Bid::new("BID_REMOTE").unwrap(),
                    size: 5000,
                    compressed_size: 1234
                }
            );
        }
        _ => panic!("expected ReceivingProposals"),
    }
}

#[test]
fn b2_receive_decompress_and_extract() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FC EM BID_RX 100 50 0");
    let rx = expect_line(next);
    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(binary_phase) = next else { panic!("expected Binary phase") };

    // Build a B2 EM container, compress it, then binary-frame it.
    let em_container = b2::Em {
        mid: message::Bid::new("BID_RX"),
        date: Timestamp::from_second(1_700_000_000).unwrap(),
        msg_type: message::Type::Personal,
        from: "W1AW".into(),
        to: crate::test_util::station("N7LEM", ""),
        subject: "Test B2 Message".into(),
        mbo: "RELAY".into(),
        body: b"Hello".to_vec(),
        files: Vec::new(),
    }
    .encode();
    let compressed = lzhuf::compress(&em_container, lzhuf::Framing::B1).unwrap();
    let framed = transfer::encode("BID_RX", &compressed, 0).unwrap();

    let (actions, outcome) = binary_phase.process_data(&mut framed.clone());

    assert_eq!(actions.len(), 2);
    match &actions[0] {
        FwdAction::StoreMessage(Delivery { msg_type, from, dst, bid, subject, body, .. }) => {
            assert_eq!(*msg_type, message::Type::Personal);
            assert_eq!(from.to_string(), "W1AW");
            assert_eq!(dst.to_string(), "N7LEM");
            assert_eq!(bid.as_deref(), Some("BID_RX"));
            assert_eq!(subject, "Test B2 Message");
            assert_eq!(body, "Hello");
        }
        other => panic!("expected StoreMessage, got {other:?}"),
    }
    assert_eq!(actions[1], FwdAction::Send(b"FF\r".to_vec()));
    assert!(matches!(outcome, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn a_b2_message_keeps_the_bbs_it_is_addressed_to() {
    use crate::mail::fbb::bodies::Bodies;
    let sending = proposal::Message {
        format: Kind::Binary,
        msg_type: message::Type::Personal,
        from: "KD8XYZ".into(),
        to: "KD8QQQ".into(),
        at_bbs: crate::types::message::At::new("AB8PB"),
        bid: crate::types::message::Bid::new("1_AB8PA").unwrap(),
        size: 5,
    };
    let when = Timestamp::from_second(1_700_000_000).unwrap();
    let (proposed, wire) = Bodies::B2.pack(sending, when, "Hi", b"Hello").unwrap();
    let delivery = Bodies::B2.unpack(&proposed, "Hi".into(), &wire).unwrap();
    assert_eq!(delivery.dst, crate::test_util::station("KD8QQQ", "AB8PB"));
}

#[test]
fn a_received_body_is_the_proposals_message_with_the_title_as_its_subject() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FB P VK2DOT NOAM N7LEM BID456 100 50");
    let rx = expect_line(next);
    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(binary_phase) = next else { panic!("expected Binary phase") };

    let framed = transfer::encode(
        "Fifth try",
        &lzhuf::compress(b"plain body", lzhuf::Framing::B0).unwrap(),
        0,
    )
    .unwrap();
    let (actions, _) = binary_phase.process_data(&mut framed.clone());

    assert_eq!(
        actions[0],
        FwdAction::StoreMessage(Delivery {
            msg_type: message::Type::Personal,
            from: "VK2DOT".into(),
            dst: crate::test_util::station("N7LEM", "NOAM"),
            bid: crate::types::message::Bid::new("BID456"),
            subject: "Fifth try".into(),
            body: bytes::Bytes::from_static(b"plain body"),
            attachments: Vec::new(),
        })
    );
}

/// The receive phase after one proposal for `bid`, accepted.
fn receiving_one(bid: &str) -> BinaryPhase {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let line = format!("FB P VK2DOT NOAM N7LEM {bid} 4 0");
    let (_, next) = step_line(expect_line(next), &line);
    let next = accept_all(step_line(expect_line(next), "F>").1);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    receiving
}

fn stored(bid: &str, subject: &str, body: &[u8]) -> FwdAction {
    FwdAction::StoreMessage(Delivery {
        msg_type: message::Type::Personal,
        from: "VK2DOT".into(),
        dst: crate::test_util::station("N7LEM", "NOAM"),
        bid: crate::types::message::Bid::new(bid),
        subject: subject.into(),
        body: bytes::Bytes::copy_from_slice(body),
        attachments: Vec::new(),
    })
}

#[test]
fn a_b1_partner_is_sent_the_body_compressed_behind_its_crc() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[BPQ-6.0.24.1-B1FHM$]");
    let (actions, _) = step_line(expect_line(next), "FS +");
    let compressed = lzhuf::compress(b"Hello world", lzhuf::Framing::B1).unwrap();
    let body = transfer::encode("BID123", &compressed, 0).unwrap();
    assert_eq!(actions, vec![FwdAction::Send(body)]);
}

#[test]
fn a_b0_partners_compressed_body_is_stored_as_it_was_written() {
    let receiving = receiving_one("BID9");
    let compressed = lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap();
    let framed = transfer::encode("Hi", &compressed, 0).unwrap();
    let (actions, _) = receiving.process_data(&mut framed.clone());
    assert_eq!(actions[0], stored("BID9", "Hi", b"body"));
}

#[test]
fn a_partner_whose_sid_offers_no_compression_is_refused() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (actions, next) = step_line(LinePhase::AwaitingSid(session), "[OLD-1.0-FH$]");
    assert_eq!(actions, vec![FwdAction::Error(Error::NoCompressedForwarding)]);
    expect_done(next, End::Disconnect);
}

#[test]
fn a_b2_partner_is_offered_the_message_as_lzhuf_behind_a_crc() {
    let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello World test message");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
    let Transition::Line(LinePhase::AwaitingFs(offered)) = next else {
        panic!("expected AwaitingFs, got {next:?}")
    };
    let compressed = &offered.batch[0].wire;
    let Proposal::Encapsulated { compressed_size, .. } = &offered.batch[0].proposal else {
        panic!("expected an FC proposal, got {:?}", offered.batch[0].proposal)
    };
    assert_eq!(*compressed_size, compressed.len());
    let em = lzhuf::decompress(compressed, lzhuf::Framing::B1, 1 << 20).unwrap();
    assert_eq!(b2::Em::parse(&em).unwrap().body, b"Hello World test message");
}

#[test]
fn the_partners_proposals_are_decided_by_the_shell() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID1 3 0");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID2 3 0");
    let (actions, next) = step_line(expect_line(next), "F>");
    assert!(actions.is_empty());
    let deciding = expect_decide(next);
    assert_eq!(
        deciding.proposals().iter().map(|p| p.bid().as_str()).collect::<Vec<_>>(),
        ["BID1", "BID2"]
    );

    let (actions, next) = deciding.decide(vec![Disposition::Reject, Disposition::Accept]);

    assert_eq!(actions, vec![FwdAction::Send(b"FS -+\r".to_vec())]);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    let mut buf =
        transfer::encode("Two", &lzhuf::compress(b"two", lzhuf::Framing::B0).unwrap(), 0).unwrap();
    let (actions, next) = receiving.process_data(&mut buf);
    assert_eq!(actions, vec![stored("BID2", "Two", b"two"), FwdAction::Send(b"FF\r".to_vec())]);
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn rejecting_every_proposal_hands_the_turn_back() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID1 3 0");
    let (_, next) = step_line(expect_line(next), "F>");

    let (actions, next) = expect_decide(next).decide(vec![Disposition::Reject]);

    assert_eq!(
        actions,
        vec![FwdAction::Send(b"FS -\r".to_vec()), FwdAction::Send(b"FF\r".to_vec())]
    );
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn the_partners_checksum_trailer_is_checked() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 4 0");

    let (actions, next) = step_line(expect_line(next), "F> 21");

    assert!(actions.is_empty());
    expect_decide(next);
}

#[test]
fn a_wrong_proposal_checksum_ends_the_session() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 4 0");

    let (actions, next) = step_line(expect_line(next), "F> 00");

    assert_eq!(
        actions,
        vec![
            FwdAction::Send(b"*** the proposal checksum does not match\r".to_vec()),
            FwdAction::Error(Error::Proposal(proposal::ProposalError::ChecksumMismatch {
                sum: 0xDF,
                trailer: 0x00
            })),
        ]
    );
    expect_done(next, End::Disconnect);
}

#[test]
fn a_proposal_short_of_its_bid_ends_the_session() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID123", b"Hello world");
    let (_, next) = after_fs(vec![entry], "FS +");

    let (actions, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM 100");

    assert_eq!(
        actions,
        vec![
            FwdAction::MarkForwarded { msg_id: message::Id(42) },
            FwdAction::Send(b"*** the proposal is malformed\r".to_vec()),
            FwdAction::Error(Error::Proposal(proposal::ProposalError::MissingField(
                "expected 7 fields".into()
            ))),
        ]
    );
    expect_done(next, End::Disconnect);
}

#[test]
fn bytes_after_the_last_body_are_left_for_the_line_phase() {
    let receiving = receiving_one("BID456");
    let mut buf =
        transfer::encode("Fifth try", &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(), 0)
            .unwrap();
    buf.extend_from_slice(b"FF\r");

    let (actions, next) = receiving.process_data(&mut buf);

    assert_eq!(
        actions,
        vec![stored("BID456", "Fifth try", b"body"), FwdAction::Send(b"FF\r".to_vec())]
    );
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
    assert_eq!(buf, b"FF\r");
}

#[test]
fn two_bodies_in_one_chunk_are_both_stored() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID1 3 0");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID2 3 0");
    let next = accept_all(step_line(expect_line(next), "F>").1);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    let mut buf =
        transfer::encode("One", &lzhuf::compress(b"one", lzhuf::Framing::B0).unwrap(), 0).unwrap();
    buf.extend(
        transfer::encode("Two", &lzhuf::compress(b"two", lzhuf::Framing::B0).unwrap(), 0).unwrap(),
    );

    let (actions, next) = receiving.process_data(&mut buf);

    assert_eq!(
        actions,
        vec![
            stored("BID1", "One", b"one"),
            stored("BID2", "Two", b"two"),
            FwdAction::Send(b"FF\r".to_vec())
        ]
    );
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
    assert!(buf.is_empty());
}

#[test]
fn a_partial_body_stays_in_the_buffer_until_the_rest_arrives() {
    let receiving = receiving_one("BID456");
    let frame =
        transfer::encode("Fifth try", &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(), 0)
            .unwrap();
    let (head, tail) = frame.split_at(frame.len() / 2);
    let mut buf = head.to_vec();

    let (actions, next) = receiving.process_data(&mut buf);
    assert!(actions.is_empty());
    assert_eq!(buf, head);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };

    buf.extend_from_slice(tail);
    let (actions, _) = receiving.process_data(&mut buf);
    assert_eq!(
        actions,
        vec![stored("BID456", "Fifth try", b"body"), FwdAction::Send(b"FF\r".to_vec())]
    );
    assert!(buf.is_empty());
}

fn sized(sizes: &[usize]) -> Vec<TxEntry> {
    (1..)
        .zip(sizes)
        .map(|(i, &n)| make_tx_entry(message::Id(i), "VK2DOT", &format!("B{i}"), &vec![b'x'; n]))
        .collect()
}

fn entries(n: u32) -> Vec<TxEntry> {
    (1..=n).map(|i| make_tx_entry(message::Id(i), "VK2DOT", &format!("B{i}"), b"body")).collect()
}

/// The proposal lines and trailer for `entries`, as sent.
fn proposed(entries: &[TxEntry]) -> FwdAction {
    let proposals: Vec<Proposal> =
        entries.iter().map(|e| Proposal::Message(e.proposal.clone())).collect();
    proposal_lines(&proposals)
}

fn proposals_of(batch: &[Proposed]) -> FwdAction {
    let proposals: Vec<Proposal> = batch.iter().map(|p| p.proposal.clone()).collect();
    proposal_lines(&proposals)
}

fn proposal_lines(proposals: &[Proposal]) -> FwdAction {
    let (lines, trailer) = proposal::encode_proposals(proposals);
    let mut data = String::new();
    for line in lines.iter().chain([&trailer]) {
        data.push_str(line);
        data.push('\r');
    }
    FwdAction::Send(data.into_bytes())
}

fn marked(ids: std::ops::RangeInclusive<u32>) -> Vec<FwdAction> {
    ids.map(|i| FwdAction::MarkForwarded { msg_id: message::Id(i) }).collect()
}

fn sends(actions: &[FwdAction]) -> usize {
    actions.iter().filter(|a| matches!(a, FwdAction::Send(_))).count()
}

#[test]
fn a_batch_ends_with_the_message_that_takes_it_past_the_block_size() {
    let all = sized(&[6, 6, 6]);
    let session = AwaitingSid::new_outgoing(
        &ForwardRemoteConfig { max_fbb_block_size: 10, ..partner() },
        sized(&[6, 6, 6]),
    );

    let (actions, _) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

    assert_eq!(actions, vec![proposed(&all[..2])]);
}

#[test]
fn a_message_larger_than_the_block_size_is_proposed_alone() {
    let all = sized(&[20, 1]);
    let session = AwaitingSid::new_outgoing(
        &ForwardRemoteConfig { max_fbb_block_size: 10, ..partner() },
        sized(&[20, 1]),
    );

    let (actions, _) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

    assert_eq!(actions, vec![proposed(&all[..1])]);
}

#[test]
fn five_messages_are_proposed_at_once_and_the_rest_after_the_partners_ff() {
    let all = entries(7);
    let session = AwaitingSid::new_outgoing(&partner(), entries(7));

    let (actions, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    assert_eq!(actions, vec![proposed(&all[..5])]);
    let LinePhase::AwaitingFs(_) = &expect_line_ref(&next) else { panic!("{next:?}") };

    let (actions, next) = step_line(expect_line(next), "FS +++++");
    assert_eq!(sends(&actions), 5);

    let (actions, next) = step_line(expect_line(next), "FF");
    let mut expected = marked(1..=5);
    expected.push(proposed(&all[5..]));
    assert_eq!(actions, expected);

    let (actions, next) = step_line(expect_line(next), "FS ++");
    assert_eq!(sends(&actions), 2);

    let (actions, next) = step_line(expect_line(next), "FF");
    let mut expected = marked(6..=7);
    expected.push(fq());
    assert_eq!(actions, expected);
    expect_done(next, End::PartnerDisconnects);
}

#[test]
fn after_the_partners_bodies_our_turn_is_the_next_batch() {
    let all = entries(6);
    let session = AwaitingSid::new_outgoing(&partner(), entries(6));
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FS +++++");

    let (actions, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BIDX 4 0");
    assert_eq!(actions, marked(1..=5));
    let (_, next) = step_line(expect_line(next), "F>");
    let (_, next) = expect_decide(next).decide(vec![Disposition::Accept]);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    let mut buf =
        transfer::encode("X", &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(), 0).unwrap();

    let (actions, next) = receiving.process_data(&mut buf);

    assert_eq!(actions, vec![stored("BIDX", "X", b"body"), proposed(&all[5..])]);
    let LinePhase::AwaitingFs(_) = &expect_line_ref(&next) else { panic!("{next:?}") };
}

#[test]
fn rejecting_every_proposal_with_more_to_send_proposes_the_next_batch() {
    let all = entries(6);
    let session = AwaitingSid::new_outgoing(&partner(), entries(6));
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FS +++++");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BIDX 4 0");
    let (_, next) = step_line(expect_line(next), "F>");

    let (actions, next) = expect_decide(next).decide(vec![Disposition::Reject]);

    assert_eq!(actions, vec![FwdAction::Send(b"FS -\r".to_vec()), proposed(&all[5..])]);
    let LinePhase::AwaitingFs(_) = &expect_line_ref(&next) else { panic!("{next:?}") };
}

#[test]
fn when_the_partner_quits_the_rest_waits_for_another_session() {
    let session = AwaitingSid::new_outgoing(&partner(), entries(6));
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FS +++++");

    let (actions, next) = step_line(expect_line(next), "FQ");

    assert_eq!(actions, marked(1..=5));
    expect_done(next, End::Disconnect);
}

#[test]
fn the_transfer_title_is_the_subject() {
    let mut entry = make_tx_entry(message::Id(5), "VK2DOT", "5_N7LEM", b"body");
    entry.subject = "Fifth try".into();
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

    let (actions, _) = step_line(expect_line(next), "FS +");

    let FwdAction::Send(frame) = &actions[0] else {
        panic!("expected Send, got {:?}", actions[0]);
    };
    let (transfer::Body { title, body, .. }, _) = transfer::decode(frame).unwrap();
    assert_eq!(title, "Fifth try");
    assert_eq!(lzhuf::decompress(&body, lzhuf::Framing::B0, 64).unwrap(), b"body");
}

#[test]
fn a_long_subject_is_cut_to_the_title_limit_on_a_character_boundary() {
    let mut entry = make_tx_entry(message::Id(5), "VK2DOT", "5_N7LEM", b"body");
    entry.subject = "é".repeat(200);
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

    let (actions, _) = step_line(expect_line(next), "FS +");

    let FwdAction::Send(frame) = &actions[0] else {
        panic!("expected Send, got {:?}", actions[0]);
    };
    let (transfer::Body { title, .. }, _) = transfer::decode(frame).unwrap();
    assert_eq!(title, "é".repeat(123));
}

#[test]
fn a_message_without_a_subject_is_titled_by_its_bid() {
    let entry = make_tx_entry(message::Id(5), "VK2DOT", "5_N7LEM", b"body");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");

    let (actions, _) = step_line(expect_line(next), "FS +");

    let FwdAction::Send(frame) = &actions[0] else {
        panic!("expected Send, got {:?}", actions[0]);
    };
    let (transfer::Body { title, .. }, _) = transfer::decode(frame).unwrap();
    assert_eq!(title, "5_N7LEM");
}

#[test]
fn b2_receive_bad_compression_returns_error() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[WL2K-4.0-B2FH$]");
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FC EM BAD_BID 100 50 0");
    let rx = expect_line(next);
    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(binary_phase) = next else { panic!("expected Binary phase") };

    let bad_data = vec![0xFF, 0xFE, 0xFD, 0xFC, 0xFB];
    let framed = transfer::encode("BAD_BID", &bad_data, 0).unwrap();
    let (actions, _) = binary_phase.process_data(&mut framed.clone());

    assert_eq!(actions.len(), 1);
    assert!(
        matches!(&actions[0], FwdAction::Error(Error::Body(bodies::Error::Lzhuf(_)))),
        "{actions:?}"
    );
}

#[test]
fn b2_mixed_session_flow() {
    let entry =
        make_tx_entry(message::Id(99), "VK2DOT", "MIX_BID", b"Mixed session test body data");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    assert_eq!(session.on_connected(), vec![our_sid()]);

    let (sid_actions, next) =
        step_line(LinePhase::AwaitingSid(session), "[RMS Express-1.5.43.0-B2FHIM$]");
    let af = awaiting_fs(next);
    assert_eq!(af.transfer, Transfer::Blocks(Bodies::B2));
    assert_eq!(sid_actions, vec![proposals_of(&af.batch)]);
    let body = transfer::encode(&af.batch[0].title, &af.batch[0].wire, 0).unwrap();

    let (fs_actions, next) = step_line(LinePhase::AwaitingFs(af), "FS +");
    assert_eq!(fs_actions, vec![FwdAction::Send(body)]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(99) }, fq()]);
    expect_done(next, End::PartnerDisconnects);
}

#[test]
fn b2_fallback_when_one_side_no_b2() {
    let entry = make_tx_entry(message::Id(1), "VK2DOT", "FB_BID", b"Fallback body");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    match next {
        Transition::Line(LinePhase::AwaitingFs(af)) => {
            assert_eq!(af.transfer, Transfer::Blocks(Bodies::B0));
            assert!(
                matches!(
                    &af.batch[0].proposal,
                    Proposal::Message(Message { format: Kind::Binary, .. })
                ),
                "{:?}",
                af.batch[0].proposal
            );
        }
        _ => panic!("expected AwaitingFs"),
    }
}

// --- DIDADIT ---

const DIDADIT_SID: &str = "[ubb-0.1.0-FHBD$]";

fn collect_sends(actions: &[FwdAction]) -> Vec<u8> {
    let mut out = Vec::new();
    for a in actions {
        if let FwdAction::Send(data) = a {
            out.extend_from_slice(data);
        }
    }
    out
}

fn collect_sends_didadit(actions: &[DidaditAction]) -> Vec<u8> {
    let mut out = Vec::new();
    for a in actions {
        if let DidaditAction::Send(data) = a {
            out.extend_from_slice(data);
        }
    }
    out
}

// -- Negotiation --

#[test]
fn didadit_negotiation_both_support() {
    let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
    match next {
        Transition::Line(LinePhase::AwaitingFs(ref af)) => {
            assert_eq!(af.transfer, Transfer::Didadit);
        }
        _ => panic!("expected AwaitingFs"),
    }
}

#[test]
fn a_partner_accepting_fewer_than_we_proposed_takes_its_turn_without_a_panic() {
    // FS --+ for a two-message batch passed the accepted check on
    // three dispositions and then expected one among two.
    let e1 = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"msg1");
    let e2 = make_tx_entry(message::Id(2), "W1AW", "BID2", b"msg2");
    let session = AwaitingSid::new_outgoing(&partner(), vec![e1, e2]);
    session.on_connected();
    let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
    let (actions, next) = step_line(expect_line(next), "FS --+");
    assert_eq!(
        actions,
        vec![
            FwdAction::MarkRefused { msg_id: message::Id(1) },
            FwdAction::MarkRefused { msg_id: message::Id(2) },
        ]
    );
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))), "{next:?}");
}

#[test]
fn didadit_negotiation_remote_no_didadit() {
    let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    match next {
        Transition::Line(LinePhase::AwaitingFs(ref af)) => {
            assert_eq!(af.transfer, Transfer::Blocks(Bodies::B0));
        }
        _ => panic!("expected AwaitingFs"),
    }
}

#[test]
fn didadit_overrides_b2() {
    let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[TestBBS-1.0-FHB2D$]");
    match next {
        Transition::Line(LinePhase::AwaitingFs(ref af)) => {
            assert_eq!(af.transfer, Transfer::Didadit);
        }
        _ => panic!("expected AwaitingFs"),
    }
}

// -- DIDADIT send --

#[test]
fn didadit_fs_accept_starts_sender() {
    let entry = make_tx_entry(message::Id(42), "VK2DOT", "BID1", b"Hello DIDADIT");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
    let af = expect_line(next);

    let (actions, next) = step_line(af, "FS +");
    assert!(matches!(next, Transition::Binary(BinaryPhase::SendingDidadit(_))));

    let bytes = collect_sends(&actions);
    assert!(bytes.windows(9).any(|w| w == b"#DIDADIT#"), "handshake should contain #DIDADIT#");
}

#[test]
fn didadit_send_reject_skip() {
    let e1 = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"msg1");
    let e2 = make_tx_entry(message::Id(2), "W1AW", "BID2", b"msg2");
    let session = AwaitingSid::new_outgoing(&partner(), vec![e1, e2]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
    let af = expect_line(next);

    let (actions, next) = step_line(af, "FS -+");
    assert_eq!(actions[0], FwdAction::MarkRefused { msg_id: message::Id(1) });
    assert!(matches!(next, Transition::Binary(BinaryPhase::SendingDidadit(_))));

    let bytes = collect_sends(&actions);
    assert!(!bytes.is_empty(), "should emit handshake/data for second message");
}

#[test]
fn a_didadit_partner_that_rejects_everything_gets_the_turn() {
    let entry = make_tx_entry(message::Id(1), "VK2DOT", "BID1", b"msg");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);

    let (actions, next) = step_line(expect_line(next), "FS -");
    assert_eq!(actions, vec![FwdAction::MarkRefused { msg_id: message::Id(1) }]);
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
}

// -- DIDADIT receive --

#[test]
fn didadit_receive_starts_receiver() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FB P VK2DOT N7LEM NOAM BID456 100 0");
    let rx = expect_line(next);

    let next = accept_all(step_line(rx, "F>").1);
    assert!(matches!(next, Transition::Binary(BinaryPhase::ReceivingDidadit(_))));
}

#[test]
fn didadit_receive_small_message() {
    let body = b"Received via DIDADIT";
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FB P VK2DOT N7LEM NOAM DBID1 100 0");
    let rx = expect_line(next);

    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(binary_phase) = next else { panic!("expected Binary phase") };

    // Build the DIDADIT sender-side data.
    let info = InfoFields::for_body("DBID1".into(), body, None).unwrap();
    let mut sender = DidaditSession::new_sender(info);
    sender.on_connected();

    let mut stored: Vec<(String, Vec<u8>)> = Vec::new();
    let mut phase_slot = Some(binary_phase);
    let mut done = false;

    for _ in 0..30 {
        if done {
            break;
        }

        let actions = sender.drain_actions();
        if actions.is_empty() {
            if phase_slot.is_some() {
                continue;
            }
            break;
        }

        for a in actions {
            match a {
                DidaditAction::Send(d) => {
                    let bp = phase_slot.take().expect("phase consumed twice");
                    let (fwd, outcome) = bp.process_data(&mut d.clone());
                    for fa in &fwd {
                        if let FwdAction::StoreMessage(delivery) = fa {
                            stored.push((
                                delivery.bid.as_ref().map_or_else(String::new, ToString::to_string),
                                delivery.body.to_vec(),
                            ));
                        }
                    }
                    let reply = collect_sends(&fwd);
                    if !reply.is_empty() {
                        sender.receive_bytes(&reply);
                    }
                    match outcome {
                        Transition::Binary(bp) => phase_slot = Some(bp),
                        Transition::Done(_) | Transition::Line(_) | Transition::Decide(_) => {
                            done = true;
                            break;
                        }
                    }
                }
                DidaditAction::NeedData { offset, length } => {
                    let start = usize::try_from(offset).unwrap_or(usize::MAX);
                    let end = (start + length as usize).min(body.len());
                    sender.provide_data(offset, &body[start..end]);
                }
                _ => {}
            }
        }
    }

    assert_eq!(stored, vec![("DBID1".to_owned(), body.to_vec())]);
}

#[test]
fn didadit_receive_error() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(session), DIDADIT_SID);
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FB P VK2DOT N7LEM NOAM EBID 100 0");
    let rx = expect_line(next);

    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(binary_phase) = next else { panic!("expected Binary phase") };

    // Send the DIDADIT handshake, then an ERR block.
    let mut sender = DidaditSession::new_sender(InfoFields {
        filename: "EBID".into(),
        file_size: 10,
        file_md5: crate::mail::protocol::didadit::block::Digest([0xDD; 16]),
        file_date: None,
        protocol_version: 1,
    });
    sender.on_connected();

    let tx = sender.drain_actions();
    let handshake_bytes = collect_sends_didadit(&tx);
    let (fwd, outcome) = binary_phase.process_data(&mut handshake_bytes.clone());
    let binary_phase = match outcome {
        Transition::Binary(bp) => bp,
        Transition::Done(_) | Transition::Line(_) | Transition::Decide(_) => {
            panic!("should continue")
        }
    };
    let rx_bytes = collect_sends(&fwd);
    sender.receive_bytes(&rx_bytes);
    sender.drain_actions(); // Consume INFO send.

    // Inject an ABORT block directly.
    let abort = crate::mail::protocol::didadit::block::Block {
        block_type: crate::mail::protocol::didadit::block::BlockType::Abort,
        payload: Vec::new(),
    };
    let wire = abort.encode();
    let framed = crate::mail::protocol::didadit::framing::encode(&wire);
    let (fwd, _outcome) = binary_phase.process_data(&mut framed.clone());
    assert!(
        fwd.iter().any(|a| matches!(a, FwdAction::Error(_))),
        "should produce an error on abort",
    );
}

// -- Integration --

#[test]
fn didadit_end_to_end_send_receive() {
    let body = b"End to end DIDADIT test message";

    // Sender side: ForwardSession with one message to send.
    let entry = make_tx_entry(message::Id(99), "VK2DOT", "E2E_BID", body);
    let tx_session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    tx_session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(tx_session), DIDADIT_SID);
    let af = expect_line(next);
    let (fs_actions, next) = step_line(af, "FS +");
    let Transition::Binary(tx_binary) = next else { panic!("expected Binary phase") };

    // Receiver side: ForwardSession receiving one proposal.
    let rx_session = AwaitingSid::new_outgoing(&partner(), vec![]);
    rx_session.on_connected();

    let (_, next) = step_line(LinePhase::AwaitingSid(rx_session), DIDADIT_SID);
    let rx = expect_line(next);
    let (_, next) = step_line(rx, "FB P N7LEM VK2DOT NOAM E2E_BID 100 0");
    let rx = expect_line(next);
    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(rx_binary) = next else { panic!("expected Binary phase") };

    let mut stored: Vec<(String, Vec<u8>)> = Vec::new();

    let mut pending_for_rx = collect_sends(&fs_actions);
    let mut rx_slot = Some(rx_binary);
    let mut tx_slot = Some(tx_binary);

    for _ in 0..30 {
        if pending_for_rx.is_empty() {
            break;
        }

        let Some(rx_bp) = rx_slot.take() else { break };
        let (fwd, outcome) = rx_bp.process_data(&mut pending_for_rx.clone());
        pending_for_rx.clear();
        for a in &fwd {
            if let FwdAction::StoreMessage(delivery) = a {
                stored.push((
                    delivery.bid.as_ref().map_or_else(String::new, ToString::to_string),
                    delivery.body.to_vec(),
                ));
            }
        }
        let reply_bytes = collect_sends(&fwd);
        match outcome {
            Transition::Binary(bp) => rx_slot = Some(bp),
            Transition::Done(_) | Transition::Line(_) | Transition::Decide(_) => {}
        }

        if !reply_bytes.is_empty() {
            let Some(tx_bp) = tx_slot.take() else { break };
            let (fwd2, outcome2) = tx_bp.process_data(&mut reply_bytes.clone());
            pending_for_rx = collect_sends(&fwd2);
            match outcome2 {
                Transition::Binary(bp) => tx_slot = Some(bp),
                Transition::Done(_) | Transition::Line(_) | Transition::Decide(_) => {}
            }
        }
    }

    assert!(!stored.is_empty(), "receiver should store the message");
    assert_eq!(stored[0].0, "E2E_BID");
    assert_eq!(stored[0].1, body);
}

enum Side {
    Line(LinePhase),
    Binary(BinaryPhase),
    Done(End),
}

impl From<Transition> for Side {
    fn from(transition: Transition) -> Self {
        match transition {
            Transition::Line(lp) => Self::Line(lp),
            Transition::Binary(bp) => Self::Binary(bp),
            Transition::Decide(_) => Side::from(accept_all(transition)),
            Transition::Done(end) => Self::Done(end),
        }
    }
}

fn hear(mut side: Side, chunk: &[u8], unheard: &mut Vec<u8>) -> (Vec<FwdAction>, Side) {
    let mut buf = chunk.to_vec();
    let mut actions = Vec::new();
    loop {
        let (mut more, next) = match side {
            Side::Done(end) => {
                unheard.append(&mut buf);
                return (actions, Side::Done(end));
            }
            Side::Line(lp) => match crate::mail::fbb::take_line(&mut buf) {
                Some(line) => lp.process_line(&line),
                None => return (actions, Side::Line(lp)),
            },
            Side::Binary(bp) if buf.is_empty() => return (actions, Side::Binary(bp)),
            Side::Binary(bp) => bp.process_data(&mut buf),
        };
        actions.append(&mut more);
        side = next.into();
    }
}

fn chunks(actions: &[FwdAction], together: bool) -> Vec<Vec<u8>> {
    let sends = actions.iter().filter_map(|action| match action {
        FwdAction::Send(bytes) => Some(bytes.clone()),
        _ => None,
    });
    if together {
        let all: Vec<u8> = sends.flatten().collect();
        return if all.is_empty() { Vec::new() } else { vec![all] };
    }
    sends.collect()
}

#[derive(Debug, PartialEq, Eq)]
struct Exchange {
    marked: Vec<message::Id>,
    stored: Vec<String>,
    sender: Option<End>,
    receiver: Option<End>,
    unheard: Vec<u8>,
}

struct Peer {
    side: Side,
    inbox: VecDeque<Vec<u8>>,
}

impl Peer {
    fn hear_next(&mut self, unheard: &mut Vec<u8>) -> Option<Vec<FwdAction>> {
        let chunk = self.inbox.pop_front()?;
        let side = std::mem::replace(&mut self.side, Side::Done(End::Disconnect));
        let (actions, side) = hear(side, &chunk, unheard);
        self.side = side;
        Some(actions)
    }

    fn end(&self) -> Option<End> {
        match self.side {
            Side::Done(end) => Some(end),
            Side::Line(_) | Side::Binary(_) => None,
        }
    }
}

fn didadit_sender(together: bool) -> (Peer, VecDeque<Vec<u8>>) {
    let entry = make_tx_entry(message::Id(99), "VK2DOT", "E2E_BID", b"End to end DIDADIT");
    let (_, next) = step_line(
        LinePhase::AwaitingSid(AwaitingSid::new_outgoing(&partner(), vec![entry])),
        DIDADIT_SID,
    );
    let (actions, next) = step_line(expect_line(next), "FS +");
    (Peer { side: next.into(), inbox: VecDeque::new() }, chunks(&actions, together).into())
}

fn didadit_receiver(inbox: VecDeque<Vec<u8>>) -> Peer {
    let (_, next) = step_line(
        LinePhase::AwaitingSid(AwaitingSid::new_outgoing(&partner(), vec![])),
        DIDADIT_SID,
    );
    let (_, next) = step_line(expect_line(next), "FB P N7LEM VK2DOT NOAM E2E_BID 100 0");
    Peer { side: step_line(expect_line(next), "F>").1.into(), inbox }
}

fn stored_bids(actions: &[FwdAction]) -> impl Iterator<Item = String> + '_ {
    actions.iter().filter_map(|action| match action {
        FwdAction::StoreMessage(delivery) => delivery.bid.as_ref().map(ToString::to_string),
        _ => None,
    })
}

fn marked_ids(actions: &[FwdAction]) -> impl Iterator<Item = message::Id> + '_ {
    actions.iter().filter_map(|action| match action {
        FwdAction::MarkForwarded { msg_id } => Some(*msg_id),
        _ => None,
    })
}

fn didadit_exchange(together: bool) -> Exchange {
    let (mut sender, first) = didadit_sender(together);
    let mut receiver = didadit_receiver(first);
    let (mut marked, mut stored, mut unheard) = (Vec::new(), Vec::new(), Vec::new());
    loop {
        if let Some(actions) = receiver.hear_next(&mut unheard) {
            stored.extend(stored_bids(&actions));
            sender.inbox.extend(chunks(&actions, together));
        } else if let Some(actions) = sender.hear_next(&mut unheard) {
            marked.extend(marked_ids(&actions));
            receiver.inbox.extend(chunks(&actions, together));
        } else {
            break;
        }
    }
    Exchange { marked, stored, sender: sender.end(), receiver: receiver.end(), unheard }
}

fn one_didadit_message_taken() -> Exchange {
    Exchange {
        marked: vec![message::Id(99)],
        stored: vec!["E2E_BID".to_owned()],
        sender: Some(End::PartnerDisconnects),
        receiver: Some(End::Disconnect),
        unheard: vec![],
    }
}

#[test]
fn after_the_didadit_bodies_only_the_receiver_takes_the_turn_and_that_is_the_receipt() {
    assert_eq!(didadit_exchange(false), one_didadit_message_taken());
}

#[test]
fn the_receivers_turn_in_the_same_chunk_as_its_last_didadit_block_is_heard() {
    assert_eq!(didadit_exchange(true), one_didadit_message_taken());
}

#[test]
fn didadit_fallback_no_flag() {
    let entry = make_tx_entry(message::Id(1), "VK2DOT", "STD_BID", b"Standard body");
    let (actions, next) = after_fs(vec![entry], "FS +");
    let body = transfer::encode(
        "STD_BID",
        &lzhuf::compress(b"Standard body", lzhuf::Framing::B0).unwrap(),
        0,
    )
    .unwrap();
    assert_eq!(actions, vec![FwdAction::Send(body)]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(1) }, fq()]);
    expect_done(next, End::PartnerDisconnects);
}

fn mbl_partner(ctrl_z: bool) -> ForwardRemoteConfig {
    ForwardRemoteConfig {
        forwarding: crate::config::Forwarding::Mbl { ctrl_z },
        ..ForwardRemoteConfig::new(crate::types::station::Id::parse("W1AW").unwrap())
    }
}

fn said(actions: &[FwdAction]) -> String {
    actions
        .iter()
        .filter_map(|a| match a {
            FwdAction::Send(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_partner_that_offers_no_blocks_is_sent_plain_text_at_its_prompt() {
    let queue = vec![
        make_tx_entry(message::Id(1), "K1ABC", "1_N7LEM", b"first\r"),
        make_tx_entry(message::Id(2), "VK2DOT", "2_N7LEM", b"second\r"),
    ];
    let phase = AwaitingSid::new_outgoing(&mbl_partner(false), queue);
    assert_eq!(
        said(&phase.on_connected()),
        "[ubb-0.1.0-H$]\r".replace("0.1.0", env!("CARGO_PKG_VERSION")),
        "our SID offers neither F nor B"
    );

    let (actions, next) = step_line(LinePhase::AwaitingSid(phase), "[MBL-2.0-H$]");
    assert_eq!(said(&actions), "", "nothing goes until the prompt comes");

    let (actions, next) = step_line(expect_line(next), "W1AW >");
    assert_eq!(said(&actions), "SP K1ABC @ NOAM\rfirst\r/EX\r");

    let (actions, next) = step_line(expect_line(next), "W1AW >");
    assert_eq!(said(&actions), "SP VK2DOT @ NOAM\rsecond\r/EX\r");

    let (actions, done) = step_line(expect_line(next), "W1AW >");
    assert_eq!(said(&actions), "B\r");
    assert!(matches!(done, Transition::Done(_)));
}

#[test]
fn a_partner_that_asks_for_it_ends_a_body_with_ctrl_z() {
    let queue = vec![make_tx_entry(message::Id(1), "K1ABC", "1_N7LEM", b"only\r")];
    let phase = AwaitingSid::new_outgoing(&mbl_partner(true), queue);
    let (_, next) = step_line(LinePhase::AwaitingSid(phase), "[MBL-2.0-H$]");
    let (actions, _) = step_line(expect_line(next), "W1AW >");
    assert_eq!(said(&actions), "SP K1ABC @ NOAM\ronly\r\u{1a}");
}

#[test]
fn an_mbl_message_is_marked_forwarded_on_the_prompt_after_it() {
    let queue = vec![
        make_tx_entry(message::Id(1), "K1ABC", "1_N7LEM", b"first\r"),
        make_tx_entry(message::Id(2), "VK2DOT", "2_N7LEM", b"second\r"),
    ];
    let phase = AwaitingSid::new_outgoing(&mbl_partner(false), queue);
    let (_, next) = step_line(LinePhase::AwaitingSid(phase), "[MBL-2.0-H$]");

    let (actions, next) = step_line(expect_line(next), "W1AW >");
    assert_eq!(actions, vec![FwdAction::Send(b"SP K1ABC @ NOAM\rfirst\r/EX\r".to_vec())]);

    let (actions, next) = step_line(expect_line(next), "W1AW >");
    assert_eq!(
        actions,
        vec![
            FwdAction::MarkForwarded { msg_id: message::Id(1) },
            FwdAction::Send(b"SP VK2DOT @ NOAM\rsecond\r/EX\r".to_vec()),
        ]
    );

    let (actions, done) = step_line(expect_line(next), "W1AW >");
    assert_eq!(
        actions,
        vec![FwdAction::MarkForwarded { msg_id: message::Id(2) }, FwdAction::Send(b"B\r".to_vec())]
    );
    expect_done(done, End::Disconnect);
}
