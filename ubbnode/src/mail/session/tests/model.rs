// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;

#[derive(Debug, Clone)]
struct Mail {
    body: Vec<u8>,
    subject: String,
    decision: Disposition,
}

fn mail() -> impl Strategy<Value = Mail> {
    (
        proptest::collection::vec(any::<u8>(), 0..400),
        "[A-Za-z0-9 ]{0,20}",
        prop_oneof![
            4 => Just(Disposition::Accept),
            1 => Just(Disposition::Reject),
            1 => Just(Disposition::Defer),
        ],
    )
        .prop_map(|(body, subject, decision)| Mail { body, subject, decision })
}

#[derive(Debug, Clone, Copy)]
struct Offers {
    b1: bool,
    b2: bool,
    didadit: bool,
}

fn offers() -> impl Strategy<Value = Offers> {
    (any::<bool>(), any::<bool>(), any::<bool>()).prop_map(|(b1, b2, didadit)| Offers {
        b1,
        b2,
        didadit,
    })
}

fn bid(side: char, i: usize) -> message::Bid {
    message::Bid::new(&format!("{side}{i}_MODEL")).unwrap()
}

fn queue(side: char, from: &str, to: &str, mails: &[Mail]) -> Vec<TxEntry> {
    mails
        .iter()
        .enumerate()
        .map(|(i, m)| TxEntry {
            proposal: proposal::Message {
                format: proposal::Kind::Binary,
                msg_type: message::Type::Personal,
                from: from.into(),
                to: to.into(),
                at_bbs: message::At::new("NOAM"),
                bid: bid(side, i),
                size: m.body.len(),
            },
            msg_id: message::Id(u32::try_from(i + 1).unwrap()),
            body: m.body.clone(),
            created: Timestamp::from_second(1_700_000_000).unwrap(),
            subject: m.subject.clone(),
        })
        .collect()
}

enum Phase {
    Line(LinePhase),
    Binary(BinaryPhase),
    Done(End),
}

struct Peer {
    phase: Phase,
    heard: Vec<u8>,
    inbox: Vec<u8>,
    decisions: BTreeMap<String, Disposition>,
    stored: Vec<Delivery>,
    forwarded: Vec<message::Id>,
    refused: Vec<message::Id>,
    errors: Vec<Error>,
}

impl Peer {
    fn new(phase: Phase, decisions: BTreeMap<String, Disposition>) -> Self {
        Self {
            phase,
            heard: Vec::new(),
            inbox: Vec::new(),
            decisions,
            stored: Vec::new(),
            forwarded: Vec::new(),
            refused: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn take(&mut self, actions: Vec<FwdAction>, out: &mut Vec<u8>) {
        for action in actions {
            match action {
                FwdAction::Send(bytes) => out.extend(bytes),
                FwdAction::StoreMessage(delivery) => self.stored.push(delivery),
                FwdAction::MarkForwarded { msg_id } => self.forwarded.push(msg_id),
                FwdAction::MarkRefused { msg_id } => self.refused.push(msg_id),
                FwdAction::Error(e) => self.errors.push(e),
            }
        }
    }

    fn settle(&mut self, transition: Transition, out: &mut Vec<u8>) -> Phase {
        match transition {
            Transition::Line(lp) => Phase::Line(lp),
            Transition::Binary(bp) => Phase::Binary(bp),
            Transition::Done(end) => Phase::Done(end),
            Transition::Decide(deciding) => {
                let dispositions = deciding
                    .proposals()
                    .iter()
                    .map(|p| self.decisions[&p.bid().to_string()].clone())
                    .collect();
                let (actions, next) = deciding.decide(dispositions);
                self.take(actions, out);
                self.settle(next, out)
            }
        }
    }

    fn hear(&mut self, chunk: usize, out: &mut Vec<u8>) {
        let n = chunk.min(self.inbox.len());
        self.heard.extend(self.inbox.drain(..n));
        loop {
            let phase = std::mem::replace(&mut self.phase, Phase::Done(End::Disconnect));
            let (actions, next) = match phase {
                Phase::Done(end) => {
                    self.phase = Phase::Done(end);
                    return;
                }
                Phase::Line(lp) => match crate::mail::fbb::take_line(&mut self.heard) {
                    Some(line) => lp.process_line(&line),
                    None => {
                        self.phase = Phase::Line(lp);
                        return;
                    }
                },
                Phase::Binary(bp) if self.heard.is_empty() => {
                    self.phase = Phase::Binary(bp);
                    return;
                }
                Phase::Binary(bp) => {
                    let before = self.heard.len();
                    let (actions, next) = bp.process_data(&mut self.heard);
                    if matches!(next, Transition::Binary(_)) && self.heard.len() == before {
                        self.take(actions, out);
                        self.phase = self.settle(next, out);
                        return;
                    }
                    (actions, next)
                }
            };
            self.take(actions, out);
            self.phase = self.settle(next, out);
        }
    }

    fn end(&self) -> Option<End> {
        match self.phase {
            Phase::Done(end) => Some(end),
            Phase::Line(_) | Phase::Binary(_) => None,
        }
    }
}

fn partner(offers: Offers) -> ForwardRemoteConfig {
    ForwardRemoteConfig { allow_b1: offers.b1, allow_b2: offers.b2, ..w1aw() }
}

fn decisions(side: char, mails: &[Mail]) -> BTreeMap<String, Disposition> {
    mails.iter().enumerate().map(|(i, m)| (bid(side, i).to_string(), m.decision.clone())).collect()
}

struct Exchange {
    caller: Peer,
    answerer: Peer,
    rounds: usize,
}

fn exchange(
    caller_offers: Offers,
    answer_offers: Offers,
    outgoing: &[Mail],
    incoming: &[Mail],
    chunks: &[usize],
) -> Exchange {
    let caller_partner = partner(caller_offers);
    let answer_partner = partner(answer_offers);
    let calling =
        AwaitingSid::new_outgoing(&caller_partner, queue('A', "N7LEM", "VK2DOT", outgoing));
    let mut answer_sid = SidFlags::offered_to(Some(&answer_partner));
    answer_sid.didadit = answer_offers.didadit;
    let mut to_answerer = Vec::new();
    let mut caller =
        Peer::new(Phase::Line(LinePhase::AwaitingSid(calling)), decisions('B', incoming));
    let opening = match &caller.phase {
        Phase::Line(LinePhase::AwaitingSid(s)) => s.on_connected(),
        _ => unreachable!(),
    };
    caller.take(opening, &mut to_answerer);
    caller.inbox.extend(format!("{}\r", answer_sid.line()).into_bytes());
    let mut sid_line = to_answerer.clone();
    let theirs = sid::parse_sid(&crate::mail::fbb::take_line(&mut sid_line).unwrap()).unwrap();
    let answering = LinePhase::answering(
        answer_sid,
        theirs,
        queue('B', "VK2DOT", "N7LEM", incoming),
        Some(&answer_partner),
    );
    let mut answerer = Peer::new(
        Phase::Line(answering.expect("both offer compressed bodies")),
        decisions('A', outgoing),
    );
    let mut rounds = 0;
    while rounds < 20_000 {
        rounds += 1;
        let chunk = chunks[rounds % chunks.len()];
        let mut said = Vec::new();
        if !caller.inbox.is_empty() {
            caller.hear(chunk, &mut said);
            answerer.inbox.extend(said);
        } else if !answerer.inbox.is_empty() {
            answerer.hear(chunk, &mut said);
            caller.inbox.extend(said);
        } else {
            break;
        }
    }
    Exchange { caller, answerer, rounds }
}

fn expect(peer: &Peer, from: &Peer, side: char, sent: &[Mail], dst: &str, origin: &str) {
    let accepted: Vec<usize> =
        (0..sent.len()).filter(|&i| matches!(sent[i].decision, Disposition::Accept)).collect();
    let refused: Vec<message::Id> = (0..sent.len())
        .filter(|&i| matches!(sent[i].decision, Disposition::Reject))
        .map(|i| message::Id(u32::try_from(i + 1).unwrap()))
        .collect();
    let stored: Vec<(String, String, message::Destination, Vec<u8>)> = peer
        .stored
        .iter()
        .map(|d| {
            (
                d.bid.as_ref().map(ToString::to_string).unwrap_or_default(),
                d.from.to_string(),
                d.dst.clone(),
                d.body.to_vec(),
            )
        })
        .collect();
    let expected: Vec<(String, String, message::Destination, Vec<u8>)> = accepted
        .iter()
        .map(|&i| {
            (
                bid(side, i).to_string(),
                origin.to_owned(),
                message::Destination::Station { to: dst.into(), at: message::At::new("NOAM") },
                sent[i].body.clone(),
            )
        })
        .collect();
    assert!(stored == expected, "stored {stored:?}\nexpected {expected:?}");
    let mut forwarded = from.forwarded.clone();
    forwarded.sort();
    let mut refused_seen = from.refused.clone();
    refused_seen.sort();
    assert_eq!(
        forwarded,
        accepted.iter().map(|&i| message::Id(u32::try_from(i + 1).unwrap())).collect::<Vec<_>>()
    );
    assert_eq!(refused_seen, refused);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn two_forward_sessions_exchange_what_each_accepted_and_settle_the_rest(
        caller_offers in offers(),
        answer_offers in offers(),
        outgoing in proptest::collection::vec(mail(), 0..8),
        incoming in proptest::collection::vec(mail(), 0..8),
        chunks in proptest::collection::vec(1usize..600, 1..6),
    ) {
        let x = exchange(caller_offers, answer_offers, &outgoing, &incoming, &chunks);
        prop_assert!(x.rounds < 20_000, "the exchange never settled");
        let answerer = &x.answerer;
        prop_assert_eq!(&x.caller.errors, &Vec::new());
        prop_assert_eq!(&answerer.errors, &Vec::new());
        prop_assert!(x.caller.end().is_some(), "the caller never finished");
        prop_assert!(answerer.end().is_some(), "the answerer never finished");
        prop_assert!(x.caller.inbox.is_empty() && x.caller.heard.is_empty());
        prop_assert!(answerer.inbox.is_empty() && answerer.heard.is_empty());
        expect(answerer, &x.caller, 'A', &outgoing, "VK2DOT", "N7LEM");
        expect(&x.caller, answerer, 'B', &incoming, "N7LEM", "VK2DOT");
    }
}
