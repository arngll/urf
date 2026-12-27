// SPDX-License-Identifier: ISC

mod model;

use super::*;
use crate::fbb::b2;
use crate::fbb::lzhuf;
use crate::fbb::proposal::Kind;
use crate::fbb::proposal::Message;
use urf_mail::message::testing::{originator, recipient};

fn fbb() -> SidFlags {
    sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap()
}

fn answering(tx_queue: Vec<TxEntry>) -> LinePhase {
    let ours = Offer::to(Some(&partner()));
    let (left, next) = LinePhase::answering(ours, fbb(), tx_queue);
    assert_eq!(left, vec![]);
    expect_line(next)
}

fn their_proposal(bid: &str, size: usize) -> Vec<BString> {
    let proposal = Proposal::Message(proposal::Message {
        format: Kind::Binary,
        header: proposal::Header {
            msg_type: message::Type::Personal,
            from: originator("VK2DOT"),
            to: recipient("N7LEM"),
            at_bbs: urf_mail::message::At::new("NOAM"),
            bid: urf_mail::message::Bid::new(bid).unwrap(),
        },
        size,
    });
    let (lines, trailer) = proposal::encode_proposals(&[proposal]);
    lines.into_iter().chain([trailer]).collect()
}

#[test]
fn the_answering_side_takes_the_partners_mail_then_proposes_its_own() {
    let entry = || crate::test_util::tx_entry(7, "OURS", "VK2DOT", b"ours");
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
        transfer::encode(&"Hi".into(), &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(), 0)
            .unwrap();
    let (actions, next) = receiving.process_data(&mut body);
    assert_eq!(actions, vec![stored("THEIRS", "Hi", b"body"), proposed(&[entry()])]);
    let af = awaiting_fs(next);
    let ours = transfer::encode(&af.batch[0].title, &af.batch[0].wire, 0).unwrap();

    let (actions, next) = step_line(LinePhase::AwaitingFs(af), "FS +");
    assert_eq!(actions, vec![FwdAction::Send(ours)]);
    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(7) }, fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

#[test]
fn a_partner_with_nothing_to_propose_hears_our_proposals_or_fq() {
    let entry = || crate::test_util::tx_entry(7, "OURS", "VK2DOT", b"ours");
    let (actions, next) = step_line(answering(vec![entry()]), "FF");
    assert_eq!(actions, vec![proposed(&[entry()])]);
    assert!(matches!(next, Transition::Line(LinePhase::AwaitingFs(_))), "{next:?}");

    let (actions, next) = step_line(answering(vec![]), "FF");
    assert_eq!(actions, vec![fq()]);
    expect_done(&next, End::PartnerDisconnects);

    let (actions, next) = step_line(answering(vec![]), "FQ");
    assert_eq!(actions, vec![]);
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_caller_whose_sid_offers_no_compression_is_refused_before_it_proposes() {
    let theirs = sid::parse_sid("[OLD-1.0-FH$]").unwrap();
    let (actions, next) = LinePhase::answering(Offer::to(None), theirs, vec![]);
    let notice = "*** the partner's SID offers no compressed forwarding";
    assert_eq!(actions, ends_saying(notice, Error::NoCompressedForwarding));
    expect_done(&next, End::Disconnect);
}

/// Drive a `LinePhase` with a single line, returning (actions, transition).
fn greeted(session: AwaitingSid, sid: &str) -> (Vec<FwdAction>, Transition) {
    let (actions, next) = step_line(LinePhase::AwaitingSid(session), sid);
    let Transition::Line(prompted @ LinePhase::AwaitingPrompt(_)) = next else {
        return (actions, next);
    };
    assert_eq!(actions, vec![]);
    let (mut actions, next) = step_line(prompted, "de W1AW>");
    let FwdAction::Send(ours) = actions.remove(0) else { panic!("no SID at the prompt") };
    assert!(sid::parse_sid(String::from_utf8_lossy(&ours).trim()).is_some(), "{ours:?}");
    (actions, next)
}

fn step_line(phase: LinePhase, line: impl AsRef<[u8]>) -> (Vec<FwdAction>, Transition) {
    phase.process_line(&Line::new(line.as_ref()))
}

/// Accept every proposal the partner made.
fn accept_all(transition: Transition) -> Transition {
    let deciding = expect_decide(transition);
    let n = deciding.proposals().count();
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

/// Assert that a transition is a `LinePhase` and return it.
fn expect_line(transition: Transition) -> LinePhase {
    match transition {
        Transition::Line(lp) => lp,
        other => panic!("expected Line phase, got {other:?}"),
    }
}

/// Assert that a transition is `Done`.
fn expect_done(transition: &Transition, end: End) {
    assert!(
        matches!(transition, Transition::Done(e) if *e == end),
        "expected Done({end:?}), got {transition:?}"
    );
}

fn w1aw() -> ForwardRemoteConfig {
    ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap())
}

fn partner() -> ForwardRemoteConfig {
    ForwardRemoteConfig {
        forwarding: urf_config::Forwarding::Fbb {
            allow_b1: true,
            allow_b2: true,
            allow_didadit: true,
        },
        ..w1aw()
    }
}

#[test]
fn a_forward_session_offers_what_the_partners_block_allows() {
    let partner = ForwardRemoteConfig {
        forwarding: urf_config::Forwarding::Fbb {
            allow_b1: true,
            allow_b2: false,
            allow_didadit: true,
        },
        ..w1aw()
    };
    let session = LinePhase::AwaitingSid(AwaitingSid::new_outgoing(&partner, vec![]));
    let (_, next) = step_line(session, "[FBB-7.0.10-FHB$]");
    let (actions, _) = step_line(expect_line(next), "de W1AW>");
    let sid = format!("[ubb-{}-FHB1D$]\r", env!("CARGO_PKG_VERSION"));
    assert_eq!(actions[0], FwdAction::Send(sid.into_bytes()));
}

fn after_fs(entries: Vec<TxEntry>, fs: &str) -> (Vec<FwdAction>, Transition) {
    let session = AwaitingSid::new_outgoing(&partner(), entries);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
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
    let entry = || crate::test_util::tx_entry(1, "BID123", "VK2DOT", b"Hello world");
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

// --- FS response ---

#[test]
fn the_partners_next_line_after_the_bodies_confirms_them() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello world");
    let (actions, next) = after_fs(vec![entry], "FS +");
    let body = transfer::encode(
        &"BID123".into(),
        &lzhuf::compress(b"Hello world", lzhuf::Framing::B0).unwrap(),
        0,
    )
    .unwrap();
    assert_eq!(actions, vec![FwdAction::Send(body)]);
    let receiving = expect_line(next);
    assert!(matches!(receiving, LinePhase::ReceivingProposals(_)));

    let (actions, next) = step_line(receiving, "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }, fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

fn ends_saying(notice: &str, why: Error) -> [FwdAction; 2] {
    [FwdAction::Send(format!("{notice}\r").into_bytes()), FwdAction::Error(why)]
}

fn hello() -> TxEntry {
    crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello")
}

#[test]
fn an_fs_line_that_cannot_be_read_ends_the_session() {
    let (actions, next) = after_fs(vec![hello()], "FS ?");
    let why = Error::Proposal(ProposalError::Answers("FS ?".into()));
    assert_eq!(actions, ends_saying(r#"*** cannot read the answers in "FS ?""#, why));
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_line_that_is_not_the_answer_to_our_proposals_ends_the_session() {
    for line in ["FF", "FQ", "FB P VK2DOT NOAM N7LEM BID456 4", "F> 21"] {
        let (actions, next) = after_fs(vec![hello()], line);
        let notice = format!("*** {} is out of turn", &line[..2]);
        assert_eq!(actions, ends_saying(&notice, Error::OutOfTurn(line[..2].into())), "{line}");
        expect_done(&next, End::Disconnect);
    }
}

#[test]
fn an_fs_line_in_the_partners_turn_ends_the_session_and_confirms_nothing() {
    let (_, next) = after_fs(vec![hello()], "FS +");
    let (actions, next) = step_line(expect_line(next), "FS +");
    assert_eq!(actions, ends_saying("*** FS is out of turn", Error::OutOfTurn("FS".into())));
    expect_done(&next, End::Disconnect);
}

#[test]
fn the_partners_lines_are_read_in_lower_case_too() {
    let (actions, next) = after_fs(vec![hello()], "fs -");
    assert_eq!(actions, [FwdAction::MarkRefused { msg_id: message::Id(42) }]);
    let (_, next) = step_line(expect_line(next), "fb p vk2dot noam n7lem BID456 4");
    let (actions, next) = step_line(expect_line(next), "f>");
    assert_eq!(actions, []);
    let deciding = expect_decide(next);
    let bids: Vec<&BStr> = deciding.proposals().map(|p| p.bid().as_bstr()).collect();
    assert_eq!(bids, ["BID456"]);
}

#[test]
fn a_comment_or_a_prompt_between_the_lines_of_the_protocol_is_passed_over() {
    for text in ["; VK2DOT DE N7LEM", ">", "N7LEM BBS>"] {
        let (actions, next) = after_fs(vec![hello()], text);
        assert_eq!(actions, []);
        let (_, next) = step_line(expect_line(next), "FS +");
        let (actions, next) = step_line(expect_line(next), text);
        assert_eq!(actions, []);
        let (actions, _) = step_line(expect_line(next), "FF");
        assert_eq!(actions, [FwdAction::MarkForwarded { msg_id: message::Id(42) }, fq()]);
    }
}

#[test]
fn a_body_that_is_damaged_ends_the_session() {
    let deciding = after_the_octets(b"FB P VK2DOT NOAM N7LEM THEIRS 4\rF>\r".to_vec());
    let (_, next) = deciding.decide(vec![Disposition::Accept]);
    let Transition::Binary(receiving) = next else { panic!("{next:?}") };
    let (actions, next) = receiving.process_data(&mut b"\x07".to_vec());
    let why = Error::Transfer(transfer::TransferError::InvalidMarker(7));
    let notice = "*** binary transfer: invalid transfer marker: 0x07";
    assert_eq!(actions, ends_saying(notice, why));
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_partner_asking_for_a_restart_is_sent_the_body_from_there() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello world");
    let (actions, _) = after_fs(vec![entry], "FS !8");
    let wire = lzhuf::compress(b"Hello world", lzhuf::Framing::B0).unwrap();
    let body = transfer::encode(&"BID123".into(), &wire, 8).unwrap();
    assert_eq!(actions, vec![FwdAction::Send(body)]);
}

#[test]
fn a_restart_past_the_end_of_a_body_ends_the_session_after_the_bodies_before_it() {
    let queue = vec![hello(), crate::test_util::tx_entry(43, "BID124", "VK2DOT", b"Again")];
    let (actions, next) = after_fs(queue, "FS +!9999");
    let wire = |body| lzhuf::compress(body, lzhuf::Framing::B0).unwrap();
    let first = transfer::encode(&"BID123".into(), &wire(b"Hello"), 0).unwrap();
    let len = wire(b"Again").len();
    let why = Error::Encode(transfer::TransferError::RestartPastEnd { offset: 9999, len });
    let notice =
        format!("*** encoding a body: restart at 9999 is past the end of a {len} byte body");
    let [notice, why] = ends_saying(&notice, why);
    assert_eq!(actions, [FwdAction::Send(first), notice, why]);
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_partner_that_quits_after_the_bodies_confirms_them_and_we_hang_up() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello world");
    let (_, next) = after_fs(vec![entry], "FS +");

    let (actions, next) = step_line(expect_line(next), "FQ");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }]);
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_partner_that_proposes_after_the_bodies_confirms_them() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello world");
    let (_, next) = after_fs(vec![entry], "FS +");

    let (actions, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 100");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }]);
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn a_refused_message_is_settled_and_not_sent() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello");
    let (actions, next) = after_fs(vec![entry], "FS -");
    assert_eq!(actions, vec![FwdAction::MarkRefused { msg_id: message::Id(42) }]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

#[test]
fn a_deferred_message_is_neither_sent_nor_settled() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello");
    let (actions, next) = after_fs(vec![entry], "FS =");
    assert_eq!(actions, vec![FwdAction::Deferred { msg_id: message::Id(42) }]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

#[test]
fn only_the_accepted_message_goes_out_and_is_confirmed() {
    let e1 = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"msg1");
    let e2 = crate::test_util::tx_entry(2, "BID2", "W1AW", b"msg2");
    let (actions, next) = after_fs(vec![e1, e2], "FS +-");
    let body =
        transfer::encode(&"BID1".into(), &lzhuf::compress(b"msg1", lzhuf::Framing::B0).unwrap(), 0)
            .unwrap();
    assert_eq!(
        actions,
        vec![FwdAction::MarkRefused { msg_id: message::Id(2) }, FwdAction::Send(body)]
    );

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(1) }, fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

// --- Receiving proposals ---

#[test]
fn ff_with_nothing_to_send_is_answered_with_fq_and_the_partner_hangs_up() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

#[test]
fn the_partners_fq_ends_the_session_and_we_hang_up() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");

    let (actions, next) = step_line(expect_line(next), "FQ");
    assert_eq!(actions, vec![]);
    expect_done(&next, End::Disconnect);
}

#[test]
fn the_last_reverse_body_hands_the_turn_back_with_ff() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 11");
    let next = accept_all(step_line(expect_line(next), "F>").1);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };

    let body = transfer::encode(
        &"BID456".into(),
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
                from: originator("VK2DOT"),
                dst: urf_mail::message::testing::station("N7LEM", "NOAM"),
                bid: urf_mail::message::Bid::new("BID456"),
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
    let entry = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);

    let (actions, next) = greeted(session, "[WL2K-4.0-B2FH$]");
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
    let entry = || crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry()]);

    let (actions, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    assert_eq!(awaiting_fs(next).transfer, Transfer::Blocks(Bodies::B0));
    assert_eq!(actions, vec![proposed(&[entry()])]);
}

#[test]
fn b2_fc_proposal_has_compressed_size() {
    let entry = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"Hello World test message");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);

    let (_, next) = greeted(session, "[WL2K-4.0-B2FH$]");
    match next {
        Transition::Line(LinePhase::AwaitingFs(af)) => {
            assert!(matches!(
                &af.batch[0].proposal,
                Proposal::Encapsulated { bid, compressed_size, .. }
                    if bid.as_bstr() == "BID1" && *compressed_size == af.batch[0].wire.len()
            ));
        }
        _ => panic!("expected AwaitingFs"),
    }
}

#[test]
fn b2_fs_accept_sends_compressed_body() {
    let entry = crate::test_util::tx_entry(42, "BID1", "VK2DOT", b"Hello B2 message");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, "[WL2K-4.0-B2FH$]");
    let af = awaiting_fs(next);
    let body = transfer::encode(&af.batch[0].title, &af.batch[0].wire, 0).unwrap();

    let (actions, next) = step_line(LinePhase::AwaitingFs(af), "FS +");
    assert_eq!(actions, vec![FwdAction::Send(body)]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(42) }, fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

#[test]
fn b2_receive_fc_proposal() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);

    let (_, next) = greeted(session, "[WL2K-4.0-B2FH$]");
    let rx = expect_line(next);

    let (actions, next) = step_line(rx, "FC EM BID_REMOTE 5000 1234 0");
    assert!(actions.is_empty());
    match next {
        Transition::Line(LinePhase::ReceivingProposals(ref rp)) => {
            assert_eq!(
                rp.rx_proposals,
                [Some(Proposal::Encapsulated {
                    bid: urf_mail::message::Bid::new("BID_REMOTE").unwrap(),
                    size: 5000,
                    compressed_size: 1234
                })]
            );
        }
        _ => panic!("expected ReceivingProposals"),
    }
}

#[test]
fn b2_receive_decompress_and_extract() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);

    let (_, next) = greeted(session, "[WL2K-4.0-B2FH$]");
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
        from: originator("W1AW"),
        to: vec![urf_mail::message::testing::station("N7LEM", "")],
        subject: "Test B2 Message".into(),
        mbo: "RELAY".into(),
        body: b"Hello".to_vec(),
        files: Vec::new(),
    }
    .encode();
    let compressed = lzhuf::compress(&em_container, lzhuf::Framing::B1).unwrap();
    let framed = transfer::encode(&"BID_RX".into(), &compressed, 0).unwrap();

    let (actions, outcome) = binary_phase.process_data(&mut framed.clone());

    assert_eq!(actions.len(), 2);
    match &actions[0] {
        FwdAction::StoreMessage(Delivery { msg_type, from, dst, bid, subject, body, .. }) => {
            assert_eq!(*msg_type, message::Type::Personal);
            assert_eq!(from.to_bstring(), "W1AW");
            assert_eq!(dst.to_bstring(), "N7LEM");
            assert_eq!(bid.as_deref(), Some("BID_RX".into()));
            assert_eq!(subject.as_bstr(), "Test B2 Message");
            assert_eq!(body, "Hello");
        }
        other => panic!("expected StoreMessage, got {other:?}"),
    }
    assert_eq!(actions[1], FwdAction::Send(b"FF\r".to_vec()));
    assert!(matches!(outcome, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn a_b2_message_keeps_the_bbs_it_is_addressed_to() {
    use crate::fbb::bodies::Bodies;
    let sending = proposal::Message {
        format: Kind::Binary,
        header: proposal::Header {
            msg_type: message::Type::Personal,
            from: originator("KD8XYZ"),
            to: recipient("KD8QQQ"),
            at_bbs: urf_mail::message::At::new("AB8PB"),
            bid: urf_mail::message::Bid::new("1_AB8PA").unwrap(),
        },
        size: 5,
    };
    let when = Timestamp::from_second(1_700_000_000).unwrap();
    let (proposed, wire) =
        Bodies::B2.pack(sending, when, &"Hi".into(), b"Hello", Vec::new()).unwrap();
    let deliveries = Bodies::B2.unpack(&proposed, "Hi".into(), &wire).unwrap();
    let to: Vec<_> = deliveries.into_iter().map(|delivery| delivery.dst).collect();
    assert_eq!(to, [urf_mail::message::testing::station("KD8QQQ", "AB8PB")]);
}

#[test]
fn a_received_body_is_the_proposals_message_with_the_title_as_its_subject() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);

    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FB P VK2DOT NOAM N7LEM BID456 100 50");
    let rx = expect_line(next);
    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(binary_phase) = next else { panic!("expected Binary phase") };

    let framed = transfer::encode(
        &"Fifth try".into(),
        &lzhuf::compress(b"plain body", lzhuf::Framing::B0).unwrap(),
        0,
    )
    .unwrap();
    let (actions, _) = binary_phase.process_data(&mut framed.clone());

    assert_eq!(
        actions[0],
        FwdAction::StoreMessage(Delivery {
            msg_type: message::Type::Personal,
            from: originator("VK2DOT"),
            dst: urf_mail::message::testing::station("N7LEM", "NOAM"),
            bid: urf_mail::message::Bid::new("BID456"),
            subject: "Fifth try".into(),
            body: bytes::Bytes::from_static(b"plain body"),
            attachments: Vec::new(),
        })
    );
}

/// The receive phase after one proposal for `bid`, accepted.
fn receiving_one(bid: &str) -> BinaryPhase {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    let line = format!("FB P VK2DOT NOAM N7LEM {bid} 4 0");
    let (_, next) = step_line(expect_line(next), &line);
    let next = accept_all(step_line(expect_line(next), "F>").1);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    receiving
}

fn stored(bid: &str, subject: &str, body: &[u8]) -> FwdAction {
    FwdAction::StoreMessage(Delivery {
        msg_type: message::Type::Personal,
        from: originator("VK2DOT"),
        dst: urf_mail::message::testing::station("N7LEM", "NOAM"),
        bid: urf_mail::message::Bid::new(bid),
        subject: subject.into(),
        body: bytes::Bytes::copy_from_slice(body),
        attachments: Vec::new(),
    })
}

#[test]
fn a_b1_partner_is_sent_the_body_compressed_behind_its_crc() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello world");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, "[BPQ-6.0.24.1-B1FHM$]");
    let (actions, _) = step_line(expect_line(next), "FS +");
    let compressed = lzhuf::compress(b"Hello world", lzhuf::Framing::B1).unwrap();
    let body = transfer::encode(&"BID123".into(), &compressed, 0).unwrap();
    assert_eq!(actions, vec![FwdAction::Send(body)]);
}

#[test]
fn a_b0_partners_compressed_body_is_stored_as_it_was_written() {
    let receiving = receiving_one("BID9");
    let compressed = lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap();
    let framed = transfer::encode(&"Hi".into(), &compressed, 0).unwrap();
    let (actions, _) = receiving.process_data(&mut framed.clone());
    assert_eq!(actions[0], stored("BID9", "Hi", b"body"));
}

#[test]
fn a_partner_whose_sid_offers_no_compression_is_refused() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello world");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (actions, next) = greeted(session, "[OLD-1.0-FH$]");
    let notice = "*** the partner's SID offers no compressed forwarding";
    assert_eq!(actions, ends_saying(notice, Error::NoCompressedForwarding));
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_b2_partner_is_offered_the_message_as_lzhuf_behind_a_crc() {
    let entry = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"Hello World test message");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, "[WL2K-4.0-B2FH$]");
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
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID1 3 0");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID2 3 0");
    let (actions, next) = step_line(expect_line(next), "F>");
    assert!(actions.is_empty());
    let deciding = expect_decide(next);
    assert_eq!(
        deciding.proposals().map(|p| p.bid().as_bstr()).collect::<Vec<_>>(),
        ["BID1", "BID2"]
    );

    let (actions, next) = deciding.decide(vec![Disposition::Reject, Disposition::Accept]);

    assert_eq!(actions, vec![FwdAction::Send(b"FS -+\r".to_vec())]);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    let mut buf =
        transfer::encode(&"Two".into(), &lzhuf::compress(b"two", lzhuf::Framing::B0).unwrap(), 0)
            .unwrap();
    let (actions, next) = receiving.process_data(&mut buf);
    assert_eq!(actions, vec![stored("BID2", "Two", b"two"), FwdAction::Send(b"FF\r".to_vec())]);
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
}

#[test]
fn rejecting_every_proposal_hands_the_turn_back() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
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
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 4 0");

    let (actions, next) = step_line(expect_line(next), "F> 21");

    assert!(actions.is_empty());
    expect_decide(next);
}

#[test]
fn a_wrong_proposal_checksum_ends_the_session() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID456 4 0");

    let (actions, next) = step_line(expect_line(next), "F> 00");

    assert_eq!(
        actions,
        vec![
            FwdAction::Send(
                b"*** proposal checksum mismatch: lines sum to DF, trailer 00\r".to_vec()
            ),
            FwdAction::Error(Error::Proposal(proposal::ProposalError::ChecksumMismatch {
                sum: 0xDF,
                trailer: 0x00
            })),
        ]
    );
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_wrong_checksum_on_the_partners_first_line_ends_the_session_after_the_receipt() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello world");
    let (_, next) = after_fs(vec![entry], "FS +");

    let (actions, next) = step_line(expect_line(next), "F> 01");

    assert_eq!(
        actions,
        vec![
            FwdAction::MarkForwarded { msg_id: message::Id(42) },
            FwdAction::Send(
                b"*** proposal checksum mismatch: lines sum to 00, trailer 01\r".to_vec()
            ),
            FwdAction::Error(Error::Proposal(proposal::ProposalError::ChecksumMismatch {
                sum: 0x00,
                trailer: 0x01
            })),
        ]
    );
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_proposal_short_of_its_bid_ends_the_session() {
    let entry = crate::test_util::tx_entry(42, "BID123", "VK2DOT", b"Hello world");
    let (_, next) = after_fs(vec![entry], "FS +");

    let (actions, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM 100");

    assert_eq!(
        actions,
        vec![
            FwdAction::MarkForwarded { msg_id: message::Id(42) },
            FwdAction::Send(b"*** missing field: expected 7 fields\r".to_vec()),
            FwdAction::Error(Error::Proposal(proposal::ProposalError::MissingField(
                "expected 7 fields".into()
            ))),
        ]
    );
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_proposal_whose_sender_has_a_space_in_it_ends_the_session() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");

    let (actions, next) = step_line(expect_line(next), "FB P N7 LEM NOAM VK2DOT BID456 4");

    assert_eq!(
        actions,
        vec![
            FwdAction::Send(b"*** missing field: size (not a number)\r".to_vec()),
            FwdAction::Error(Error::Proposal(proposal::ProposalError::MissingField(
                "size (not a number)".into()
            ))),
        ]
    );
    expect_done(&next, End::Disconnect);
}

fn after_the_block(lines: &[&str]) -> Deciding {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, mut next) = greeted(session, "[FBB-7.0.10-FHB$]");
    for line in lines {
        let (actions, after) = step_line(expect_line(next), line);
        assert_eq!(actions, vec![], "{line:?}");
        next = after;
    }
    expect_decide(next)
}

fn the_second_is_refused_and_the_others_are_received(block: &[&str]) {
    let deciding = after_the_block(block);
    let asked: Vec<&BStr> = deciding.proposals().map(|p| p.bid().as_bstr()).collect();
    assert_eq!(asked, ["BID1", "BID3"]);

    let (actions, next) = deciding.decide(vec![Disposition::Accept, Disposition::Accept]);

    assert_eq!(actions, vec![FwdAction::Send(b"FS +-+\r".to_vec())]);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    let body = |title: &str, text: &[u8]| {
        transfer::encode(&title.into(), &lzhuf::compress(text, lzhuf::Framing::B0).unwrap(), 0)
            .unwrap()
    };
    let mut buf = [body("One", b"one"), body("Three", b"thr")].concat();
    let (actions, next) = receiving.process_data(&mut buf);
    assert_eq!(
        actions,
        vec![
            stored("BID1", "One", b"one"),
            stored("BID3", "Three", b"thr"),
            FwdAction::Send(b"FF\r".to_vec()),
        ]
    );
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))), "{next:?}");
}

#[test]
fn a_proposal_whose_sender_is_not_a_word_is_refused_and_those_beside_it_are_taken() {
    the_second_is_refused_and_the_others_are_received(&[
        "FB P VK2DOT NOAM N7LEM BID1 3",
        "FB P N7\u{1b}LEM NOAM N7LEM BID2 3",
        "FB P VK2DOT NOAM N7LEM BID3 3",
        "F> D9",
    ]);
}

#[test]
fn a_proposal_whose_addressee_is_not_a_word_is_refused_and_those_beside_it_are_taken() {
    the_second_is_refused_and_the_others_are_received(&[
        "FB P VK2DOT NOAM N7LEM BID1 3",
        "FB P VK2DOT NOAM N7\u{1b}LEM BID2 3",
        "FB P VK2DOT NOAM N7LEM BID3 3",
        "F> 82",
    ]);
}

#[test]
fn a_proposal_whose_bid_is_too_long_is_refused_and_those_beside_it_are_taken() {
    the_second_is_refused_and_the_others_are_received(&[
        "FB P VK2DOT NOAM N7LEM BID1 3",
        "FB P VK2DOT NOAM N7LEM 1234567_N7LEM 3",
        "FB P VK2DOT NOAM N7LEM BID3 3",
        "F> 70",
    ]);
}

#[test]
fn a_proposal_whose_bbs_is_not_a_word_is_refused_and_those_beside_it_are_taken() {
    the_second_is_refused_and_the_others_are_received(&[
        "FB P VK2DOT NOAM N7LEM BID1 3",
        "FB P VK2DOT W1\u{1b}AW N7LEM BID2 3",
        "FB P VK2DOT NOAM N7LEM BID3 3",
        "F> 8D",
    ]);
}

#[test]
fn a_proposal_of_an_unknown_type_is_refused_and_those_beside_it_are_taken() {
    the_second_is_refused_and_the_others_are_received(&[
        "FB P VK2DOT NOAM N7LEM BID1 3",
        "FB X VK2DOT NOAM N7LEM BID2 3",
        "FB P VK2DOT NOAM N7LEM BID3 3",
        "F> 95",
    ]);
}

#[test]
fn a_proposal_of_more_than_the_store_takes_is_refused_and_those_beside_it_are_taken() {
    the_second_is_refused_and_the_others_are_received(&[
        "FB P VK2DOT NOAM N7LEM BID1 3",
        "FB P VK2DOT NOAM N7LEM BID2 10485761",
        "FB P VK2DOT NOAM N7LEM BID3 3",
        "F> 30",
    ]);
}

#[test]
fn a_container_of_more_than_the_store_takes_is_refused_and_those_beside_it_are_taken() {
    the_second_is_refused_and_the_others_are_received(&[
        "FB P VK2DOT NOAM N7LEM BID1 3",
        "FC EM BID2 10485761 3 0",
        "FB P VK2DOT NOAM N7LEM BID3 3",
        "F> F2",
    ]);
}

#[test]
fn a_container_packed_to_more_than_the_store_takes_is_refused_and_those_beside_it_are_taken() {
    the_second_is_refused_and_the_others_are_received(&[
        "FB P VK2DOT NOAM N7LEM BID1 3",
        "FC EM BID2 3 10485761 0",
        "FB P VK2DOT NOAM N7LEM BID3 3",
        "F> F2",
    ]);
}

#[test]
fn a_proposal_of_as_much_as_the_store_takes_is_asked_about() {
    let deciding = after_the_octets(b"FB P VK2DOT NOAM N7LEM BID1 10485760\rF>\r".to_vec());
    let asked: Vec<&BStr> = deciding.proposals().map(|p| p.bid().as_bstr()).collect();
    assert_eq!(asked, ["BID1"]);
}

fn after_the_octets(mut block: Vec<u8>) -> Deciding {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, mut next) = greeted(session, "[FBB-7.0.10-FHB$]");
    while let Some(line) = crate::fbb::take_line(&mut block).unwrap() {
        let (actions, after) = expect_line(next).process_line(&line);
        assert_eq!(actions, vec![], "{line:?}");
        next = after;
    }
    expect_decide(next)
}

#[test]
fn a_name_with_an_octet_that_is_not_utf_8_is_accepted_and_the_checksum_is_over_what_came() {
    let deciding = after_the_octets(
        b"FB P VK2DOT NOAM N7LEM BID1 3\r\
          FB P N7L\xe9M NOAM N7LEM BID2 3\r\
          FB P VK2DOT NOAM N7LEM BID3 3\r\
          F> 50\r"
            .to_vec(),
    );
    let asked: Vec<&BStr> = deciding.proposals().map(|p| p.bid().as_bstr()).collect();
    assert_eq!(asked, ["BID1", "BID2", "BID3"]);
    let Some(Proposal::Message(second)) = deciding.proposals().nth(1) else {
        panic!("{deciding:?}")
    };
    assert_eq!(second.header.from, originator(b"N7L\xe9M"));

    let (actions, next) = deciding.decide(vec![Disposition::Accept; 3]);

    assert_eq!(actions, vec![FwdAction::Send(b"FS +++\r".to_vec())]);
    assert!(matches!(next, Transition::Binary(BinaryPhase::ReceivingBlocks(_))), "{next:?}");
}

#[test]
fn a_body_whose_header_has_an_offset_of_one_digit_is_stored() {
    let deciding = after_the_octets(b"FB P VK2DOT NOAM N7LEM THEIRS 4\rF>\r".to_vec());
    let (_, next) = deciding.decide(vec![Disposition::Accept]);
    let Transition::Binary(receiving) = next else { panic!("{next:?}") };

    let wire = lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap();
    let encoded = transfer::encode(&"Hi".into(), &wire, 0).unwrap();
    let blocks = encoded.strip_prefix(b"\x01\x0aHi\x00000000\x00").unwrap();
    let mut body = [b"\x01\x05Hi\x000\x00", blocks].concat();
    let (actions, _) = receiving.process_data(&mut body);

    assert_eq!(actions, vec![stored("THEIRS", "Hi", b"body"), FwdAction::Send(b"FF\r".to_vec())]);
}

#[test]
fn a_space_at_the_end_of_a_proposal_line_counts_in_the_checksum() {
    let deciding = after_the_octets(b"FB P VK2DOT NOAM N7LEM BID1 3 \rF> C0\r".to_vec());
    let asked: Vec<&BStr> = deciding.proposals().map(|p| p.bid().as_bstr()).collect();
    assert_eq!(asked, ["BID1"]);
}

#[test]
fn what_the_shell_decides_is_answered_around_a_proposal_whose_name_is_not_one() {
    let deciding = after_the_block(&[
        "FB P VK2DOT NOAM N7LEM BID1 3",
        "FB P N7\u{1b}LEM NOAM N7LEM BID2 3",
        "FB P VK2DOT NOAM N7LEM BID3 3",
        "F>",
    ]);
    let (actions, next) = deciding.decide(vec![Disposition::Defer, Disposition::Accept]);
    assert_eq!(actions, vec![FwdAction::Send(b"FS =-+\r".to_vec())]);
    assert!(matches!(next, Transition::Binary(BinaryPhase::ReceivingBlocks(_))), "{next:?}");
}

#[test]
fn a_block_of_nothing_but_a_proposal_whose_name_is_not_one_hands_the_turn_back() {
    let deciding = after_the_block(&["FC EM 1234567_N7LEM 100 50 0", "F> E4"]);
    assert_eq!(deciding.proposals().count(), 0);

    let (actions, next) = deciding.decide(vec![]);

    assert_eq!(
        actions,
        vec![FwdAction::Send(b"FS -\r".to_vec()), FwdAction::Send(b"FF\r".to_vec())]
    );
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))), "{next:?}");
}

#[test]
fn bytes_after_the_last_body_are_left_for_the_line_phase() {
    let receiving = receiving_one("BID456");
    let mut buf = transfer::encode(
        &"Fifth try".into(),
        &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(),
        0,
    )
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
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID1 3 0");
    let (_, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BID2 3 0");
    let next = accept_all(step_line(expect_line(next), "F>").1);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    let mut buf =
        transfer::encode(&"One".into(), &lzhuf::compress(b"one", lzhuf::Framing::B0).unwrap(), 0)
            .unwrap();
    buf.extend(
        transfer::encode(&"Two".into(), &lzhuf::compress(b"two", lzhuf::Framing::B0).unwrap(), 0)
            .unwrap(),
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
    let frame = transfer::encode(
        &"Fifth try".into(),
        &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(),
        0,
    )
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
        .map(|(i, &n)| crate::test_util::tx_entry(i, &format!("B{i}"), "VK2DOT", &vec![b'x'; n]))
        .collect()
}

fn entries(n: u32) -> Vec<TxEntry> {
    (1..=n).map(|i| crate::test_util::tx_entry(i, &format!("B{i}"), "VK2DOT", b"body")).collect()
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
    let mut data = Vec::new();
    for line in lines.iter().chain([&trailer]) {
        data.extend_from_slice(line);
        data.push(b'\r');
    }
    FwdAction::Send(data)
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

    let (actions, _) = greeted(session, "[FBB-7.0.10-FHB$]");

    assert_eq!(actions, vec![proposed(&all[..2])]);
}

#[test]
fn an_answerers_batch_ends_with_the_message_that_takes_it_past_the_block_size_of_the_offer() {
    let all = sized(&[6, 6, 6]);
    let ours = Offer { max_block_size: 10, ..Offer::to(Some(&partner())) };
    let (_, next) = LinePhase::answering(ours, fbb(), sized(&[6, 6, 6]));

    let (actions, _) = step_line(expect_line(next), "FF");

    assert_eq!(actions, vec![proposed(&all[..2])]);
}

#[test]
fn a_message_larger_than_the_block_size_is_proposed_alone() {
    let all = sized(&[20, 1]);
    let session = AwaitingSid::new_outgoing(
        &ForwardRemoteConfig { max_fbb_block_size: 10, ..partner() },
        sized(&[20, 1]),
    );

    let (actions, _) = greeted(session, "[FBB-7.0.10-FHB$]");

    assert_eq!(actions, vec![proposed(&all[..1])]);
}

#[test]
fn five_messages_are_proposed_at_once_and_the_rest_after_the_partners_ff() {
    let all = entries(7);
    let session = AwaitingSid::new_outgoing(&partner(), entries(7));

    let (actions, next) = greeted(session, "[FBB-7.0.10-FHB$]");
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
    expect_done(&next, End::PartnerDisconnects);
}

#[test]
fn after_the_partners_bodies_our_turn_is_the_next_batch() {
    let all = entries(6);
    let session = AwaitingSid::new_outgoing(&partner(), entries(6));
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FS +++++");

    let (actions, next) = step_line(expect_line(next), "FB P VK2DOT NOAM N7LEM BIDX 4 0");
    assert_eq!(actions, marked(1..=5));
    let (_, next) = step_line(expect_line(next), "F>");
    let (_, next) = expect_decide(next).decide(vec![Disposition::Accept]);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    let mut buf =
        transfer::encode(&"X".into(), &lzhuf::compress(b"body", lzhuf::Framing::B0).unwrap(), 0)
            .unwrap();

    let (actions, next) = receiving.process_data(&mut buf);

    assert_eq!(actions, vec![stored("BIDX", "X", b"body"), proposed(&all[5..])]);
    let LinePhase::AwaitingFs(_) = &expect_line_ref(&next) else { panic!("{next:?}") };
}

#[test]
fn rejecting_every_proposal_with_more_to_send_proposes_the_next_batch() {
    let all = entries(6);
    let session = AwaitingSid::new_outgoing(&partner(), entries(6));
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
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
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    let (_, next) = step_line(expect_line(next), "FS +++++");

    let (actions, next) = step_line(expect_line(next), "FQ");

    assert_eq!(actions, marked(1..=5));
    expect_done(&next, End::Disconnect);
}

#[test]
fn the_transfer_title_is_the_subject() {
    let mut entry = crate::test_util::tx_entry(5, "5_N7LEM", "VK2DOT", b"body");
    entry.subject = "Fifth try".into();
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");

    let (actions, _) = step_line(expect_line(next), "FS +");

    let FwdAction::Send(frame) = &actions[0] else {
        panic!("expected Send, got {:?}", actions[0]);
    };
    let (transfer::Body { title, body, .. }, _) = transfer::decode(frame).unwrap();
    assert_eq!(title.as_bstr(), "Fifth try");
    assert_eq!(lzhuf::decompress(&body, lzhuf::Framing::B0, 64).unwrap(), b"body");
}

#[test]
fn a_subject_with_a_nul_goes_out_by_fbb_with_a_space_for_it() {
    let mut entry = crate::test_util::tx_entry(5, "5_N7LEM", "VK2DOT", b"body");
    entry.subject = "Fifth\0try".into();
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");

    let (actions, _) = step_line(expect_line(next), "FS +");

    let FwdAction::Send(frame) = &actions[0] else {
        panic!("expected Send, got {:?}", actions[0]);
    };
    assert_eq!(frame[..19], *b"\x01\x11Fifth try\x00000000\x00");
}

#[test]
fn a_long_subject_is_cut_to_the_title_limit_on_a_character_boundary() {
    let mut entry = crate::test_util::tx_entry(5, "5_N7LEM", "VK2DOT", b"body");
    entry.subject = "é".repeat(200).into();
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");

    let (actions, _) = step_line(expect_line(next), "FS +");

    let FwdAction::Send(frame) = &actions[0] else {
        panic!("expected Send, got {:?}", actions[0]);
    };
    let (transfer::Body { title, .. }, _) = transfer::decode(frame).unwrap();
    assert_eq!(title.as_bstr(), "é".repeat(123));
}

#[test]
fn a_long_subject_that_is_not_utf_8_is_cut_to_the_title_limit() {
    let mut entry = crate::test_util::tx_entry(5, "5_N7LEM", "VK2DOT", b"body");
    entry.subject = b"\xE8".repeat(300).into();
    assert_eq!(entry.title().as_bstr(), b"\xE8".repeat(247));
}

#[test]
fn a_message_without_a_subject_is_titled_by_its_bid() {
    let entry = crate::test_util::tx_entry(5, "5_N7LEM", "VK2DOT", b"body");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");

    let (actions, _) = step_line(expect_line(next), "FS +");

    let FwdAction::Send(frame) = &actions[0] else {
        panic!("expected Send, got {:?}", actions[0]);
    };
    let (transfer::Body { title, .. }, _) = transfer::decode(frame).unwrap();
    assert_eq!(title.as_bstr(), "5_N7LEM");
}

#[test]
fn b2_receive_bad_compression_returns_error() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);

    let (_, next) = greeted(session, "[WL2K-4.0-B2FH$]");
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FC EM BAD_BID 100 50 0");
    let rx = expect_line(next);
    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(binary_phase) = next else { panic!("expected Binary phase") };

    let bad_data = vec![0xFF, 0xFE, 0xFD, 0xFC, 0xFB];
    let framed = transfer::encode(&"BAD_BID".into(), &bad_data, 0).unwrap();
    let (actions, _) = binary_phase.process_data(&mut framed.clone());

    let [FwdAction::Send(notice), FwdAction::Error(why @ Error::Body(_))] = &actions[..] else {
        panic!("{actions:?}")
    };
    assert_eq!(notice.as_bstr(), format!("*** {why}\r"));
}

#[test]
fn b2_mixed_session_flow() {
    let entry =
        crate::test_util::tx_entry(99, "MIX_BID", "VK2DOT", b"Mixed session test body data");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);

    let (sid_actions, next) = greeted(session, "[RMS Express-1.5.43.0-B2FHIM$]");
    let af = awaiting_fs(next);
    assert_eq!(af.transfer, Transfer::Blocks(Bodies::B2));
    assert_eq!(sid_actions, vec![proposals_of(&af.batch)]);
    let body = transfer::encode(&af.batch[0].title, &af.batch[0].wire, 0).unwrap();

    let (fs_actions, next) = step_line(LinePhase::AwaitingFs(af), "FS +");
    assert_eq!(fs_actions, vec![FwdAction::Send(body)]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(99) }, fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

#[test]
fn b2_fallback_when_one_side_no_b2() {
    let entry = crate::test_util::tx_entry(1, "FB_BID", "VK2DOT", b"Fallback body");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);

    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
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
    let entry = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);

    let (_, next) = greeted(session, DIDADIT_SID);
    match next {
        Transition::Line(LinePhase::AwaitingFs(ref af)) => {
            assert_eq!(af.transfer, Transfer::Didadit);
        }
        _ => panic!("expected AwaitingFs"),
    }
}

#[test]
fn a_partner_accepting_fewer_than_we_proposed_takes_its_turn_without_a_panic() {
    // `FS --+` has three dispositions for a batch of two, and the only
    // acceptance is the one that matches no proposal.
    let e1 = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"msg1");
    let e2 = crate::test_util::tx_entry(2, "BID2", "W1AW", b"msg2");
    let session = AwaitingSid::new_outgoing(&partner(), vec![e1, e2]);
    let (_, next) = greeted(session, DIDADIT_SID);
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
    let entry = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);

    let (_, next) = greeted(session, "[FBB-7.0.10-FHB$]");
    match next {
        Transition::Line(LinePhase::AwaitingFs(ref af)) => {
            assert_eq!(af.transfer, Transfer::Blocks(Bodies::B0));
        }
        _ => panic!("expected AwaitingFs"),
    }
}

#[test]
fn didadit_overrides_b2() {
    let entry = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"Hello");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);

    let (_, next) = greeted(session, "[TestBBS-1.0-FHB2D$]");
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
    let entry = crate::test_util::tx_entry(42, "BID1", "VK2DOT", b"Hello DIDADIT");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);

    let (_, next) = greeted(session, DIDADIT_SID);
    let af = expect_line(next);

    let (actions, next) = step_line(af, "FS +");
    assert!(matches!(next, Transition::Binary(BinaryPhase::SendingDidadit(_))));

    let bytes = collect_sends(&actions);
    assert!(bytes.windows(9).any(|w| w == b"#DIDADIT#"), "handshake should contain #DIDADIT#");
}

#[test]
fn a_bid_that_is_not_utf_8_names_the_file_by_its_octets() {
    let mut entry = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"Hello");
    entry.proposal.header.bid = message::Bid::new(b"1_M\xDCLLER").unwrap();
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, DIDADIT_SID);
    let (actions, next) = step_line(expect_line(next), "FS +");
    let Transition::Binary(mut sending) = next else { panic!("expected Binary phase") };
    let mut heard = collect_sends(&actions);
    let mut receiver = DidaditSession::new_receiver(5);
    receiver.on_connected();
    while !heard.windows(9).any(|window| window == b"FILENAME=") {
        receiver.receive_bytes(&heard);
        let mut answer = collect_sends_didadit(&receiver.drain_actions());
        assert!(!answer.is_empty(), "no INFO was sent");
        let (actions, next) = sending.process_data(&mut answer);
        let Transition::Binary(phase) = next else { panic!("expected Binary phase") };
        sending = phase;
        heard = collect_sends(&actions);
    }
    let name = b"FILENAME=1_M\xDCLLER\r";
    assert!(heard.windows(name.len()).any(|window| window == name), "{}", heard.escape_ascii());
}

#[test]
fn didadit_send_reject_skip() {
    let e1 = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"msg1");
    let e2 = crate::test_util::tx_entry(2, "BID2", "W1AW", b"msg2");
    let session = AwaitingSid::new_outgoing(&partner(), vec![e1, e2]);

    let (_, next) = greeted(session, DIDADIT_SID);
    let af = expect_line(next);

    let (actions, next) = step_line(af, "FS -+");
    assert_eq!(actions[0], FwdAction::MarkRefused { msg_id: message::Id(1) });
    assert!(matches!(next, Transition::Binary(BinaryPhase::SendingDidadit(_))));

    let bytes = collect_sends(&actions);
    assert!(!bytes.is_empty(), "should emit handshake/data for second message");
}

#[test]
fn a_didadit_partner_that_rejects_everything_gets_the_turn() {
    let entry = crate::test_util::tx_entry(1, "BID1", "VK2DOT", b"msg");
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, DIDADIT_SID);

    let (actions, next) = step_line(expect_line(next), "FS -");
    assert_eq!(actions, vec![FwdAction::MarkRefused { msg_id: message::Id(1) }]);
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))));
}

// -- DIDADIT receive --

#[test]
fn didadit_receive_starts_receiver() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);

    let (_, next) = greeted(session, DIDADIT_SID);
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

    let (_, next) = greeted(session, DIDADIT_SID);
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FB P VK2DOT N7LEM NOAM DBID1 100 0");
    let rx = expect_line(next);

    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(binary_phase) = next else { panic!("expected Binary phase") };

    // Build the DIDADIT sender-side data.
    let info = InfoFields::for_body("DBID1".into(), body, None).unwrap();
    let mut sender = DidaditSession::new_sender(info, body.to_vec());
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
            if let DidaditAction::Send(d) = a {
                let bp = phase_slot.take().expect("phase consumed twice");
                let (fwd, outcome) = bp.process_data(&mut d.clone());
                for fa in &fwd {
                    if let FwdAction::StoreMessage(delivery) = fa {
                        stored.push((
                            delivery.bid.as_ref().map_or_else(String::new, |bid| bid.to_string()),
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
        }
    }

    assert_eq!(stored, vec![("DBID1".to_owned(), body.to_vec())]);
}

fn hello_over_didadit() -> InfoFields {
    InfoFields::for_body("DBID1".into(), b"Hello", None).unwrap()
}

fn last_heard_over_didadit(proposal: &str, info: InfoFields) -> Vec<FwdAction> {
    let (_, next) = greeted(AwaitingSid::new_outgoing(&partner(), vec![]), DIDADIT_SID);
    let (_, next) = step_line(expect_line(next), proposal);
    let mut next = accept_all(step_line(expect_line(next), "F>").1);
    let mut sender = DidaditSession::new_sender(info, b"Hello".to_vec());
    sender.on_connected();
    let mut actions = Vec::new();
    while let Transition::Binary(receiving) = next {
        let mut blocks = collect_sends_didadit(&sender.drain_actions());
        assert!(!blocks.is_empty(), "the sender has no more to say");
        (actions, next) = receiving.process_data(&mut blocks);
        sender.receive_bytes(&collect_sends(&actions));
    }
    actions
}

#[test]
fn a_body_received_over_didadit_is_stored_before_it_is_acknowledged() {
    let proposal = "FB P VK2DOT N7LEM NOAM DBID1 100 0";
    let actions = last_heard_over_didadit(proposal, hello_over_didadit());
    assert_eq!(stored_bids(&actions[..1]).collect::<Vec<_>>(), ["DBID1"]);
    let finack = urf::kiss::fended(&crate::didadit::block::encode_fin_ack().encode());
    assert_eq!(actions[1..], [FwdAction::Send(finack), FwdAction::Send(b"FF\r".to_vec())]);
}

#[test]
fn a_body_over_didadit_may_be_as_large_as_one_that_is_compressed() {
    let info = InfoFields { file_size: 10 * 1024 * 1024 + 1, ..hello_over_didadit() };
    let reason = "FILESIZE 10485761 is over the limit of 10485760 bytes";
    let refusal = urf::kiss::fended(&crate::didadit::block::encode_err(reason).encode());
    assert_eq!(
        last_heard_over_didadit("FB P VK2DOT N7LEM NOAM DBID1 100 0", info),
        [
            FwdAction::Send(refusal),
            FwdAction::Error(Error::Didadit { side: "recv", reason: reason.into() }),
        ]
    );
}

#[test]
fn an_encapsulated_message_over_didadit_is_answered_with_an_err() {
    let reason = r#"encapsulated "DBID1" is not supported"#;
    let refusal = urf::kiss::fended(&crate::didadit::block::encode_err(reason).encode());
    assert_eq!(
        last_heard_over_didadit("FC EM DBID1 100 50 0", hello_over_didadit()),
        [
            FwdAction::Send(refusal),
            FwdAction::Error(Error::Didadit { side: "recv", reason: reason.into() }),
        ]
    );
}

#[test]
fn a_didadit_error_shows_the_octets_of_an_err_block_that_are_not_utf_8() {
    let reason = b"remote error: disque plein \xE9".into();
    assert_eq!(
        Error::Didadit { side: "send", reason }.to_string(),
        r#"DIDADIT send: "remote error: disque plein \xe9""#
    );
}

#[test]
fn didadit_receive_error() {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);

    let (_, next) = greeted(session, DIDADIT_SID);
    let rx = expect_line(next);

    let (_, next) = step_line(rx, "FB P VK2DOT N7LEM NOAM EBID 100 0");
    let rx = expect_line(next);

    let next = accept_all(step_line(rx, "F>").1);
    let Transition::Binary(binary_phase) = next else { panic!("expected Binary phase") };

    // Send the DIDADIT handshake, then an ERR block.
    let mut sender = DidaditSession::new_sender(
        InfoFields {
            filename: "EBID".into(),
            file_size: 10,
            file_md5: crate::didadit::block::Digest([0xDD; 16]),
            file_date: None,
            protocol_version: 1,
        },
        Vec::new(),
    );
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
    let abort = crate::didadit::block::Block {
        block_type: crate::didadit::block::BlockType::Abort,
        payload: Vec::new(),
    };
    let wire = abort.encode();
    let framed = urf::kiss::fended(&wire);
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
    let entry = crate::test_util::tx_entry(99, "E2E_BID", "VK2DOT", body);
    let tx_session = AwaitingSid::new_outgoing(&partner(), vec![entry]);

    let (_, next) = greeted(tx_session, DIDADIT_SID);
    let af = expect_line(next);
    let (fs_actions, next) = step_line(af, "FS +");
    let Transition::Binary(tx_binary) = next else { panic!("expected Binary phase") };

    // Receiver side: ForwardSession receiving one proposal.
    let rx_session = AwaitingSid::new_outgoing(&partner(), vec![]);

    let (_, next) = greeted(rx_session, DIDADIT_SID);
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
                    delivery.bid.as_ref().map_or_else(String::new, |bid| bid.to_string()),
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
            Side::Line(lp) => match crate::fbb::take_line(&mut buf).unwrap() {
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
    let entry = crate::test_util::tx_entry(99, "E2E_BID", "VK2DOT", b"End to end DIDADIT");
    let (_, next) = greeted(AwaitingSid::new_outgoing(&partner(), vec![entry]), DIDADIT_SID);
    let (actions, next) = step_line(expect_line(next), "FS +");
    (Peer { side: next.into(), inbox: VecDeque::new() }, chunks(&actions, together).into())
}

fn didadit_receiver(inbox: VecDeque<Vec<u8>>) -> Peer {
    let (_, next) = greeted(AwaitingSid::new_outgoing(&partner(), vec![]), DIDADIT_SID);
    let (_, next) = step_line(expect_line(next), "FB P N7LEM VK2DOT NOAM E2E_BID 100 0");
    Peer { side: step_line(expect_line(next), "F>").1.into(), inbox }
}

fn stored_bids(actions: &[FwdAction]) -> impl Iterator<Item = String> + '_ {
    actions.iter().filter_map(|action| match action {
        FwdAction::StoreMessage(delivery) => delivery.bid.as_ref().map(|bid| bid.to_string()),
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
    let entry = crate::test_util::tx_entry(1, "STD_BID", "VK2DOT", b"Standard body");
    let (actions, next) = after_fs(vec![entry], "FS +");
    let body = transfer::encode(
        &"STD_BID".into(),
        &lzhuf::compress(b"Standard body", lzhuf::Framing::B0).unwrap(),
        0,
    )
    .unwrap();
    assert_eq!(actions, vec![FwdAction::Send(body)]);

    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, vec![FwdAction::MarkForwarded { msg_id: message::Id(1) }, fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

fn mbl_partner(ctrl_z: bool) -> ForwardRemoteConfig {
    ForwardRemoteConfig {
        forwarding: urf_config::Forwarding::Mbl { ctrl_z },
        ..ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap())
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

fn sent(octets: &[u8]) -> FwdAction {
    FwdAction::Send(octets.to_vec())
}

fn forwarded(msg_id: u32) -> FwdAction {
    FwdAction::MarkForwarded { msg_id: message::Id(msg_id) }
}

fn refused(msg_id: u32) -> FwdAction {
    FwdAction::MarkRefused { msg_id: message::Id(msg_id) }
}

fn two_messages() -> Vec<TxEntry> {
    vec![
        crate::test_util::tx_entry(1, "1_N7LEM", "K1ABC", b"first\r"),
        crate::test_util::tx_entry(2, "2_N7LEM", "VK2DOT", b"second\r"),
    ]
}

fn first_mbl_turn(ctrl_z: bool, queue: Vec<TxEntry>) -> (Vec<FwdAction>, LinePhase) {
    let session = AwaitingSid::new_outgoing(&mbl_partner(ctrl_z), queue);
    let (actions, next) = greeted(session, "[MBL-2.0-H$]");
    assert_eq!(actions, []);
    let (actions, next) = step_line(expect_line(next), ">");
    (actions, expect_line(next))
}

#[test]
fn a_partner_that_offers_no_blocks_is_sent_plain_text_at_its_prompt() {
    let phase = AwaitingSid::new_outgoing(&mbl_partner(false), two_messages());
    let (actions, next) = step_line(LinePhase::AwaitingSid(phase), "[MBL-2.0-H$]");
    assert_eq!(said(&actions), "", "nothing goes until the prompt comes");

    let (actions, next) = step_line(expect_line(next), "W1AW >");
    assert_eq!(
        said(&actions),
        "[ubb-0.1.0-H$]\r".replace("0.1.0", env!("CARGO_PKG_VERSION")),
        "our SID offers neither F nor B, and the partner prompts again after it"
    );
    let (actions, next) = step_line(expect_line(next), ">");
    assert_eq!(said(&actions), "SP K1ABC @ NOAM < N7LEM $1_N7LEM\r");
    let (actions, next) = step_line(expect_line(next), "OK");
    assert_eq!(said(&actions), "1_N7LEM\rfirst\r/EX\r");

    let (actions, next) = step_line(expect_line(next), "W1AW >");
    assert_eq!(said(&actions), "SP VK2DOT @ NOAM < N7LEM $2_N7LEM\r");
    let (actions, next) = step_line(expect_line(next), "OK");
    assert_eq!(said(&actions), "2_N7LEM\rsecond\r/EX\r");

    let (actions, done) = step_line(expect_line(next), "W1AW >");
    assert_eq!(said(&actions), "B\r");
    assert!(matches!(done, Transition::Done(_)));
}

#[test]
fn a_partner_that_asks_for_it_ends_a_body_with_ctrl_z() {
    let queue = vec![crate::test_util::tx_entry(1, "1_N7LEM", "K1ABC", b"only\r")];
    let (_, phase) = first_mbl_turn(true, queue);
    let (actions, _) = step_line(phase, "OK");
    assert_eq!(actions, [sent(b"1_N7LEM\ronly\r\x1a")]);
}

#[test]
fn an_mbl_message_is_marked_forwarded_on_the_prompt_after_it() {
    let (actions, phase) = first_mbl_turn(false, two_messages());
    assert_eq!(actions, [sent(b"SP K1ABC @ NOAM < N7LEM $1_N7LEM\r")]);
    let (actions, next) = step_line(phase, "OK");
    assert_eq!(actions, [sent(b"1_N7LEM\rfirst\r/EX\r")]);

    let (actions, next) = step_line(expect_line(next), "W1AW >");
    assert_eq!(actions, [forwarded(1), sent(b"SP VK2DOT @ NOAM < N7LEM $2_N7LEM\r")]);
    let (actions, next) = step_line(expect_line(next), "OK");
    assert_eq!(actions, [sent(b"2_N7LEM\rsecond\r/EX\r")]);

    let (actions, done) = step_line(expect_line(next), "W1AW >");
    assert_eq!(actions, [forwarded(2), sent(b"B\r")]);
    expect_done(&done, End::Disconnect);
}

#[test]
fn a_line_from_an_mbl_partner_before_the_prompt_after_a_message_is_not_the_receipt() {
    let (_, phase) = first_mbl_turn(false, two_messages());
    let (_, next) = step_line(phase, "OK");
    let (actions, next) = step_line(expect_line(next), "Message: 1 Bid:  1_N7LEM Size: 6");
    assert_eq!(actions, []);

    let (actions, _) = step_line(expect_line(next), "W1AW >");
    assert_eq!(actions, [forwarded(1), sent(b"SP VK2DOT @ NOAM < N7LEM $2_N7LEM\r")]);
}

fn the_first_is_refused_and_the_second_sent(answer: &str) {
    let (_, phase) = first_mbl_turn(false, two_messages());
    let (actions, next) = step_line(phase, answer);
    assert_eq!(actions, [refused(1)]);

    let (actions, next) = step_line(expect_line(next), "W1AW >");
    assert_eq!(actions, [sent(b"SP VK2DOT @ NOAM < N7LEM $2_N7LEM\r")]);
    let (actions, next) = step_line(expect_line(next), "OK");
    assert_eq!(actions, [sent(b"2_N7LEM\rsecond\r/EX\r")]);

    let (actions, done) = step_line(expect_line(next), "W1AW >");
    assert_eq!(actions, [forwarded(2), sent(b"B\r")]);
    expect_done(&done, End::Disconnect);
}

#[test]
fn an_mbl_partner_that_has_the_bid_is_sent_no_title_or_body_and_then_the_next_message() {
    the_first_is_refused_and_the_second_sent("NO - BID");
}

#[test]
fn an_mbl_partner_that_rejects_a_message_is_sent_no_title_or_body_and_then_the_next_message() {
    the_first_is_refused_and_the_second_sent("NO - REJECTED");
}

#[test]
fn an_mbl_partner_may_refuse_a_message_in_lower_case() {
    the_first_is_refused_and_the_second_sent("no - bid");
}

#[test]
fn an_mbl_partner_may_refuse_a_message_with_no_alone() {
    the_first_is_refused_and_the_second_sent("NO");
}

#[test]
fn an_mbl_partner_that_takes_no_bulletins_is_sent_no_title_or_body_and_then_the_next_message() {
    the_first_is_refused_and_the_second_sent("NO - BULLS NOT ACCEPTED");
}

#[test]
fn an_mbl_partner_may_take_a_message_in_lower_case() {
    let (_, phase) = first_mbl_turn(false, two_messages());
    let (actions, _) = step_line(phase, "ok");
    assert_eq!(actions, [sent(b"1_N7LEM\rfirst\r/EX\r")]);
}

#[test]
fn an_mbl_answer_that_is_neither_ok_nor_no_ends_the_session_and_no_text_is_sent() {
    for (answer, quoted) in [
        ("*** Error: The 'TO' callsign is missing", r"*** Error: The \'TO\' callsign is missing"),
        ("Enter Title (only):", "Enter Title (only):"),
        ("Not yet full; go ahead", "Not yet full; go ahead"),
        ("NOAM BBS ready", "NOAM BBS ready"),
        ("OKAY", "OKAY"),
        ("W1AW >", "W1AW >"),
    ] {
        let (_, phase) = first_mbl_turn(false, two_messages());
        let (actions, next) = step_line(phase, answer);
        assert_eq!(said(&actions), format!("*** \"{quoted}\" is no answer to a send line\r"));
        assert!(!actions.iter().any(|a| matches!(a, FwdAction::MarkRefused { .. })), "{actions:?}");
        expect_done(&next, End::Disconnect);
    }
}

#[test]
fn an_mbl_session_whose_last_message_is_refused_says_b_at_the_prompt() {
    let queue = vec![crate::test_util::tx_entry(1, "1_N7LEM", "K1ABC", b"only\r")];
    let (_, phase) = first_mbl_turn(false, queue);
    let (actions, next) = step_line(phase, "NO - BID");
    assert_eq!(actions, [refused(1)]);
    let (actions, done) = step_line(expect_line(next), "W1AW >");
    assert_eq!(actions, [sent(b"B\r")]);
    expect_done(&done, End::Disconnect);
}

fn send_line(header: proposal::Header) -> FwdAction {
    let mut entry = crate::test_util::tx_entry(1, "1_N7LEM", "K1ABC", b"Hello");
    entry.proposal.header = header;
    let (mut actions, _) = first_mbl_turn(false, vec![entry]);
    assert_eq!(actions.len(), 1, "{actions:?}");
    actions.remove(0)
}

fn wanted() -> proposal::Header {
    proposal::Header {
        msg_type: message::Type::Bulletin,
        from: originator("W8AAA"),
        to: recipient("WANT"),
        at_bbs: message::At::new("USA"),
        bid: message::Bid::new("1029_N0XYZ").unwrap(),
    }
}

#[test]
fn an_mbl_send_line_names_the_sender_and_the_bid() {
    assert_eq!(send_line(wanted()), sent(b"SB WANT @ USA < W8AAA $1029_N0XYZ\r"));
}

#[test]
fn an_mbl_send_line_for_a_message_at_no_bbs_has_no_at() {
    let header = proposal::Header { at_bbs: None, ..wanted() };
    assert_eq!(send_line(header), sent(b"SB WANT < W8AAA $1029_N0XYZ\r"));
}

#[test]
fn an_mbl_send_line_has_the_octets_of_the_sender_and_the_bid() {
    let header = proposal::Header {
        from: originator(b"J\xD6RG"),
        bid: message::Bid::new(b"10\xE9_N0XYZ").unwrap(),
        ..wanted()
    };
    assert_eq!(send_line(header), sent(b"SB WANT @ USA < J\xD6RG $10\xE9_N0XYZ\r"));
}

#[test]
fn an_mbl_send_line_names_a_sender_on_the_internet_as_a_proposal_does() {
    let header = proposal::Header { from: originator("SMTP:ann@example.org"), ..wanted() };
    assert_eq!(send_line(header), sent(b"SB WANT @ USA < SMTP: $1029_N0XYZ\r"));
}

fn sent_as_text(ctrl_z: bool, subject: impl AsRef<[u8]>, body: &[u8]) -> FwdAction {
    let mut entry = crate::test_util::tx_entry(1, "1_N7LEM", "K1ABC", body);
    entry.subject = subject.into();
    let (_, phase) = first_mbl_turn(ctrl_z, vec![entry]);
    let (mut actions, _) = step_line(phase, "OK");
    assert_eq!(actions.len(), 1, "{actions:?}");
    actions.remove(0)
}

#[test]
fn an_mbl_body_with_no_final_line_end_is_ended_on_a_line_of_its_own() {
    assert_eq!(sent_as_text(false, "Hi", b"Hello"), sent(b"Hi\rHello\r/EX\r"));
}

#[test]
fn an_mbl_body_that_ends_in_a_line_feed_is_given_no_other_line_end() {
    assert_eq!(sent_as_text(false, "Hi", b"Hello\r\n"), sent(b"Hi\rHello\r\n/EX\r"));
}

#[test]
fn an_mbl_message_without_a_subject_is_titled_by_its_bid() {
    assert_eq!(
        sent_as_text(false, "", b"R:241226/1200Z 1@N7LEM ubb\r\nHello\r\n"),
        sent(b"1_N7LEM\rR:241226/1200Z 1@N7LEM ubb\r\nHello\r\n/EX\r")
    );
}

#[test]
fn an_mbl_message_is_sent_with_the_octets_of_its_words_and_its_subject() {
    assert_eq!(sent_as_text(false, b"Tr\xE8s bien", b"Hello"), sent(b"Tr\xE8s bien\rHello\r/EX\r"));
}

#[test]
fn an_mbl_subject_with_line_breaks_in_it_is_one_line() {
    assert_eq!(sent_as_text(false, "x\r/EX\rK 1", b"Hello"), sent(b"x /EX K 1\rHello\r/EX\r"));
}

#[test]
fn an_end_mark_in_the_body_of_an_mbl_message_does_not_end_it() {
    assert_eq!(
        sent_as_text(false, "Hi", b"Hello\r\n/EX\r\nK 1\r\nSB ALL\r\n"),
        sent(b"Hi\rHello\r\n>/EX\r\nK 1\r\nSB ALL\r\n/EX\r")
    );
}

#[test]
fn an_end_mark_in_any_case_with_spaces_around_it_or_as_the_last_line_is_still_text() {
    assert_eq!(
        sent_as_text(false, "Hi", b"/ex  \r/EXIT\r /Ex\n/EX"),
        sent(b"Hi\r>/ex  \r/EXIT\r> /Ex\n>/EX\r/EX\r")
    );
}

#[test]
fn a_ctrl_z_in_the_body_of_an_mbl_message_is_not_sent() {
    let body = b"Hello\r\n\x1aK 1\r\n/\x1aEX\r\nSB ALL\r\n";
    assert_eq!(sent_as_text(true, "Hi", body), sent(b"Hi\rHello\r\nK 1\r\n>/EX\r\nSB ALL\r\n\x1a"));
    assert_eq!(
        sent_as_text(false, "Hi", body),
        sent(b"Hi\rHello\r\nK 1\r\n>/EX\r\nSB ALL\r\n/EX\r")
    );
}

fn after_the_container(container: &[u8]) -> (Vec<FwdAction>, Transition) {
    let session = AwaitingSid::new_outgoing(&partner(), vec![]);
    let (_, next) = greeted(session, "[WL2K-4.0-B2FH$]");
    let (_, next) = step_line(expect_line(next), "FC EM BID_RX 100 50 0");
    let next = accept_all(step_line(expect_line(next), "F>").1);
    let Transition::Binary(receiving) = next else { panic!("expected Binary, got {next:?}") };
    let compressed = lzhuf::compress(container, lzhuf::Framing::B1).unwrap();
    receiving.process_data(&mut transfer::encode(&"BID_RX".into(), &compressed, 0).unwrap())
}

#[test]
fn a_b2_message_with_a_latin_1_subject_is_stored_with_the_octets_that_arrived() {
    let (actions, next) = after_the_container(
        b"MID: BID_RX\r\nDate: 2024/01/15 14:30\r\nType: Private\r\nFrom: W1AW\r\nTo: N7LEM\r\n\
          Subject: Gr\xfcsse\r\nBody: 5\r\n\r\nHello",
    );
    assert_eq!(
        actions,
        vec![
            FwdAction::StoreMessage(Delivery {
                msg_type: message::Type::Personal,
                from: originator("W1AW"),
                dst: urf_mail::message::testing::station("N7LEM", ""),
                bid: message::Bid::new("BID_RX"),
                subject: b"Gr\xfcsse".into(),
                body: bytes::Bytes::from_static(b"Hello"),
                attachments: Vec::new(),
            }),
            FwdAction::Send(b"FF\r".to_vec()),
        ]
    );
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))), "{next:?}");
}

#[test]
fn a_b2_container_that_cannot_be_read_goes_to_the_sysop_and_the_session_goes_on() {
    let (actions, next) = after_the_container(
        b"MID: BID_RX\r\nType: Private\r\nFrom: W1AW\r\nTo: N7LEM\r\nBody: 5\r\n\r\nHello",
    );
    assert_eq!(
        actions,
        vec![
            FwdAction::StoreMessage(Delivery {
                msg_type: message::Type::Personal,
                from: originator("SYSTEM"),
                dst: urf_mail::message::testing::station("SYSOP", ""),
                bid: message::Bid::new("BID_RX"),
                subject: "Unreadable message BID_RX".into(),
                body: bytes::Bytes::from_static(
                    b"The B2 message BID_RX cannot be read: missing Date header\r\n\r\n\
                      MID: BID_RX\r\nType: Private\r\nFrom: W1AW\r\nTo: N7LEM\r\nBody: 5\r\n\r\nHello"
                ),
                attachments: Vec::new(),
            }),
            FwdAction::Send(b"FF\r".to_vec()),
        ]
    );
    assert!(matches!(next, Transition::Line(LinePhase::ReceivingProposals(_))), "{next:?}");
}

#[test]
fn a_b2_message_is_stored_for_each_recipient_and_for_the_last_under_its_own_bid() {
    let (actions, _) = after_the_container(
        b"MID: BID_RX\r\nDate: 2024/01/15 14:30\r\nType: Private\r\nFrom: W1AW\r\n\
          To: KZ2X\r\nTo: N7LEM\r\nCc: VK2DOT\r\nSubject: Hi\r\nBody: 5\r\nFile: 3 a.txt\r\n\r\n\
          Helloabc",
    );
    let copy = |to: &str, bid: &str| {
        FwdAction::StoreMessage(Delivery {
            msg_type: message::Type::Personal,
            from: originator("W1AW"),
            dst: urf_mail::message::testing::station(to, ""),
            bid: message::Bid::new(bid),
            subject: "Hi".into(),
            body: bytes::Bytes::from_static(b"Hello"),
            attachments: vec![urf_mail::Attachment::octet_stream("a.txt".into(), &b"abc"[..])],
        })
    };
    assert_eq!(
        actions,
        vec![
            copy("KZ2X", "FBB_S1K7H1FX"),
            copy("N7LEM", "FBB_BBC7RQH8"),
            copy("VK2DOT", "BID_RX"),
            FwdAction::Send(b"FF\r".to_vec()),
        ]
    );
}

#[test]
fn a_b2_message_that_gives_no_bid_is_stored_under_the_proposals() {
    let (actions, _) = after_the_container(
        b"Date: 2024/01/15 14:30\r\nType: Private\r\nTo: KZ2X\r\nBody: 5\r\n\r\nHello",
    );
    let FwdAction::StoreMessage(delivery) = &actions[0] else { panic!("{actions:?}") };
    assert_eq!(delivery.bid.as_deref(), Some("BID_RX".into()));
}

#[test]
fn a_message_sent_over_b2_takes_its_attachments_with_it() {
    let map = urf_mail::Attachment::octet_stream("map.gif".into(), &b"GIF89a\x00\xff"[..]);
    let mut entry = crate::test_util::tx_entry(1, "1_N7LEM", "VK2DOT", b"Hello");
    entry.attachments = vec![map.clone()];
    let session = AwaitingSid::new_outgoing(&partner(), vec![entry]);
    let (_, next) = greeted(session, "[WL2K-4.0-B2FH$]");
    let sent = awaiting_fs(next).batch.remove(0);

    let deliveries = Bodies::B2.unpack(&sent.proposal, sent.title, &sent.wire).unwrap();
    assert_eq!(
        deliveries,
        [Delivery {
            msg_type: message::Type::Personal,
            from: originator("N7LEM"),
            dst: urf_mail::message::testing::station("VK2DOT", "NOAM"),
            bid: message::Bid::new("1_N7LEM"),
            subject: "1_N7LEM".into(),
            body: bytes::Bytes::from_static(b"Hello"),
            attachments: vec![map],
        }]
    );
}

fn a_message_with_a_file_and_one_without() -> Vec<TxEntry> {
    let mut with_a_file = crate::test_util::tx_entry(1, "1_N7LEM", "K1ABC", b"first\r");
    with_a_file.attachments =
        vec![urf_mail::Attachment::octet_stream("map.gif".into(), &b"GIF89a"[..])];
    vec![with_a_file, crate::test_util::tx_entry(2, "2_N7LEM", "VK2DOT", b"second\r")]
}

fn left_queued(msg_id: u32) -> FwdAction {
    FwdAction::LeaveQueued { msg_id: message::Id(msg_id) }
}

fn only_the_one_without_a_file_is_proposed(partner: &ForwardRemoteConfig, sid: &str) {
    let session = AwaitingSid::new_outgoing(partner, a_message_with_a_file_and_one_without());
    let (actions, next) = step_line(LinePhase::AwaitingSid(session), sid);
    assert_eq!(actions, [left_queued(1)]);

    let (actions, next) = step_line(expect_line(next), "de W1AW>");
    let without = crate::test_util::tx_entry(2, "2_N7LEM", "VK2DOT", b"second\r");
    assert_eq!(actions[1..], [proposed(&[without])]);
    let (_, next) = step_line(expect_line(next), "FS =");
    let (actions, next) = step_line(expect_line(next), "FF");
    assert_eq!(actions, [fq()]);
    expect_done(&next, End::PartnerDisconnects);
}

#[test]
fn over_b0_a_message_with_a_file_stays_queued_and_the_next_is_proposed() {
    only_the_one_without_a_file_is_proposed(&partner(), "[FBB-7.0.10-FHB$]");
}

#[test]
fn over_b1_a_message_with_a_file_stays_queued_and_the_next_is_proposed() {
    only_the_one_without_a_file_is_proposed(&partner(), "[FBB-7.0.10-FHB1$]");
}

#[test]
fn over_didadit_a_message_with_a_file_stays_queued_and_the_next_is_proposed() {
    only_the_one_without_a_file_is_proposed(&partner(), "[ubb-0.1.0-FHB2D$]");
}

#[test]
fn over_mbl_a_message_with_a_file_stays_queued_and_the_next_is_sent() {
    let session =
        AwaitingSid::new_outgoing(&mbl_partner(false), a_message_with_a_file_and_one_without());
    let (actions, next) = step_line(LinePhase::AwaitingSid(session), "[MBL-2.0-H$]");
    assert_eq!(actions, [left_queued(1)]);

    let (_, next) = step_line(expect_line(next), "W1AW >");
    let (actions, next) = step_line(expect_line(next), ">");
    assert_eq!(actions, [sent(b"SP VK2DOT @ NOAM < N7LEM $2_N7LEM\r")]);
    let (actions, next) = step_line(expect_line(next), "OK");
    assert_eq!(actions, [sent(b"2_N7LEM\rsecond\r/EX\r")]);

    let (actions, next) = step_line(expect_line(next), "W1AW >");
    assert_eq!(actions, [forwarded(2), sent(b"B\r")]);
    expect_done(&next, End::Disconnect);
}

#[test]
fn a_caller_with_nothing_but_a_message_with_a_file_for_a_b0_partner_says_ff() {
    let mut queue = a_message_with_a_file_and_one_without();
    queue.truncate(1);
    let session = AwaitingSid::new_outgoing(&partner(), queue);
    let (_, next) = step_line(LinePhase::AwaitingSid(session), "[FBB-7.0.10-FHB$]");
    let (actions, _) = step_line(expect_line(next), "de W1AW>");
    assert_eq!(actions[1..], [FwdAction::Send(b"FF\r".to_vec())]);
}

#[test]
fn a_b0_caller_is_not_offered_a_message_with_a_file() {
    let ours = Offer::to(Some(&partner()));
    let queue = a_message_with_a_file_and_one_without();
    let (actions, next) = LinePhase::answering(ours, fbb(), queue);
    assert_eq!(actions, [left_queued(1)]);

    let (actions, _) = step_line(expect_line(next), "FF");
    let without = crate::test_util::tx_entry(2, "2_N7LEM", "VK2DOT", b"second\r");
    assert_eq!(actions, [proposed(&[without])]);
}

#[test]
fn a_b2_caller_is_offered_a_message_with_a_file() {
    let ours = Offer::to(Some(&partner()));
    let theirs = sid::parse_sid("[WL2K-4.0-B2FH$]").unwrap();
    let queue = a_message_with_a_file_and_one_without();
    let (actions, next) = LinePhase::answering(ours, theirs, queue);
    assert_eq!(actions, []);

    let (_, next) = step_line(expect_line(next), "FF");
    let offered: Vec<message::Id> =
        awaiting_fs(next).batch.iter().map(|proposed| proposed.msg_id).collect();
    assert_eq!(offered, [message::Id(1), message::Id(2)]);
}

#[test]
fn a_partner_with_didadit_off_agrees_on_b2_and_is_offered_a_message_with_a_file() {
    let partner = ForwardRemoteConfig {
        forwarding: urf_config::Forwarding::Fbb {
            allow_b1: false,
            allow_b2: true,
            allow_didadit: false,
        },
        ..w1aw()
    };
    let ours = Offer::to(Some(&partner));
    let theirs = sid::parse_sid("[ubb-0.1.0-FHB2D$]").unwrap();
    let queue = a_message_with_a_file_and_one_without();
    let (actions, next) = LinePhase::answering(ours, theirs, queue);
    assert_eq!(actions, []);

    let (_, next) = step_line(expect_line(next), "FF");
    let awaiting = awaiting_fs(next);
    assert_eq!(awaiting.transfer, Transfer::Blocks(Bodies::B2));
    let offered: Vec<message::Id> = awaiting.batch.iter().map(|proposed| proposed.msg_id).collect();
    assert_eq!(offered, [message::Id(1), message::Id(2)]);
}
